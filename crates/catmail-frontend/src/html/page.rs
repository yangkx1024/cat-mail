//! Builds the HTML document, Content-Security-Policy, and JS bridge for the reader web
//! view.
//!
//! - `nsh` only checks top-level navigations, so the page enforces a strict CSP allowing
//!   only `data:` images, [`IMAGE_SCHEME`] reader images, and inline styles.
//! - Inline parts and remote images are rewritten to [`IMAGE_SCHEME`] URLs served by
//!   [`BodyPages`](super::BodyPages). Remote images are held until cached or requested,
//!   keeping them off the network.
//! - Message scripts are disabled (`java_script_enabled(false)`); [`BRIDGE`] and
//!   [`WATCH_IMAGES`] run as injected user scripts.

use catmail_core::html::{DarkPalette, Served, escape, serve_images};

use super::sideways::Sideways;

/// Restricts loads to `data:` images, reader-served images, and inline styles
/// (`form-action` and `base-uri` do not inherit `default-src`).
const CSP: &str = "default-src 'none'; img-src data: catmail-image:; \
                   style-src 'unsafe-inline'; font-src data:; form-action 'none'; \
                   base-uri 'none'";

/// Custom URL scheme for reader-served images: `catmail-image://app/<page>/<path>`, where
/// `<path>` is [`ServedImage::path`](catmail_core::html::ServedImage::path).
///
/// Includes an authority (`app`) so every web view preserves the URL verbatim (WebView2
/// otherwise parses the first segment as an authority).
pub const IMAGE_SCHEME: &str = "catmail-image";

/// Origin prefix before the page number in reader image URLs ([`IMAGE_SCHEME`]).
pub(super) const IMAGE_ORIGIN: &str = "catmail-image://app/";

fn image_base(number: u64) -> String {
    format!("{IMAGE_ORIGIN}{number}/")
}

/// Base styles placed before the message's own stylesheets. Removes default margins, adds
/// reader padding, and hides WebKit's native horizontal scrollbar.
const BASE_STYLE: &str = "html, body { margin: 0; } \
                          body { padding: 16px; overflow-wrap: break-word; \
                          font-family: sans-serif; } \
                          body::-webkit-scrollbar { display: none !important; }";

/// Inline style overrides for `<html>` and `<body>` so message stylesheets cannot
/// override sizing, even with `!important`.
///
/// Forces content height (`height: auto`) and normal flow (`position: static`) so
/// newsletters with `html, body { height: 100% }` or absolute positioning do not collapse
/// the root or trap vertical scrolling inside the body.
///
/// Disables page-level scrolling (including macOS WebKit rubber-band and fractional-pixel
/// scrollbars). Horizontal overflow stays on `<body>`, which hides its native scrollbar
/// and reports scroll metrics ([`FromPage::Sideways`]) so the reader renders a fixed bar
/// at the bottom of the pane via [`Sideways`](crate::html::Sideways).
const SIZE: &str = "height: auto !important; min-height: 0 !important; \
                    max-height: none !important; position: static !important;";

/// User script injected into reader pages to report state and intercept navigation via
/// `window.nsh.postMessage`.
///
/// Every page carries its sequence number (`<meta name="catmail-page">`) so late events
/// from a replaced page can be ignored. Messages sent:
/// - `h:<page>:<px>`: Root border-box height (plus vertical margins, rounded up) whenever
///   layout changes. Avoids `scrollHeight`, which is rounded and clamped to viewport
///   height (preventing shrinking).
/// - `p:<page>:<px>`: Current `window.innerHeight` two animation frames after load and
///   resize, confirming WebKit painted at the new size.
/// - `x:<page>:<offset>:<clientWidth>:<scrollWidth>`: Horizontal scroll metrics
///   (normalized from the left edge even in RTL layouts; see [`scroll_sideways`]).
/// - `o:<url>`: Clicked link target, opened in the system browser instead of the web view.
///
/// Also blocks link context menus (preventing "Open Link" and "Download Linked File" while
/// keeping selection/Copy menus) and blocks drag-and-drop onto the view. Image load
/// events are handled separately by [`WATCH_IMAGES`].
pub const BRIDGE: &str = r#"(function () {
  var number = document.querySelector('meta[name="catmail-page"]');
  var page = number ? number.content : "0";
  var last = -1;
  var root = document.documentElement;
  function report() {
    var style = getComputedStyle(root);
    var height = Math.ceil(root.getBoundingClientRect().height +
      parseFloat(style.marginTop) + parseFloat(style.marginBottom));
    if (height !== last) {
      last = height;
      window.nsh.postMessage("h:" + page + ":" + height);
    }
  }
  new ResizeObserver(report).observe(root, { box: "border-box" });
  window.addEventListener("load", report);
  report();
  var body = document.body;
  var across = "";
  function sideways() {
    // A right-to-left body (the message's sheet may say so) starts at the right edge,
    // its scrollLeft 0 there and negative leftwards.
    var offset = body.scrollLeft;
    if (getComputedStyle(body).direction === "rtl") {
      offset += body.scrollWidth - body.clientWidth;
    }
    var now = offset + ":" + body.clientWidth + ":" + body.scrollWidth;
    if (now !== across) {
      across = now;
      window.nsh.postMessage("x:" + page + ":" + now);
    }
  }
  // Once a frame, as many images may come in one: reading the widths lays the page out.
  var queued = false;
  function soon() {
    if (!queued) {
      queued = true;
      requestAnimationFrame(function () {
        queued = false;
        sideways();
      });
    }
  }
  body.addEventListener("scroll", sideways, { passive: true });
  // What is in the body grows wider without the body changing: its children resized,
  // an image come.
  var widths = new ResizeObserver(soon);
  widths.observe(body);
  for (var child = body.firstElementChild; child; child = child.nextElementSibling) {
    widths.observe(child);
  }
  document.addEventListener("load", soon, true);
  window.addEventListener("load", soon);
  sideways();
  function link(e) {
    return e.target.closest ? e.target.closest("a[href]") : null;
  }
  document.addEventListener("click", function (e) {
    var a = link(e);
    if (a) {
      e.preventDefault();
      window.nsh.postMessage("o:" + a.href);
    }
  }, true);
  document.addEventListener("contextmenu", function (e) {
    if (link(e)) {
      e.preventDefault();
    }
  }, true);
  function refuse(e) {
    e.preventDefault();
  }
  document.addEventListener("dragover", refuse, true);
  document.addEventListener("drop", refuse, true);
  function painted() {
    requestAnimationFrame(function () {
      requestAnimationFrame(function () {
        window.nsh.postMessage("p:" + page + ":" + window.innerHeight);
      });
    });
  }
  window.addEventListener("resize", painted);
  painted();
})();"#;

/// User script injected before page content to report when each [`IMAGE_SCHEME`] image
/// finishes loading or fails (`l:<url>`), driving [`BodyPages`](super::BodyPages) pacing.
///
/// Ignores `data:` and blocked URLs. Uses capturing listeners because `load` and `error`
/// events on `<img>` elements do not bubble.
pub const WATCH_IMAGES: &str = r#"(function () {
  function loaded(e) {
    var src = e.target.tagName === "IMG" ? e.target.src : "";
    if (src.lastIndexOf("catmail-image:", 0) === 0) window.nsh.postMessage("l:" + src);
  }
  document.addEventListener("load", loaded, true);
  document.addEventListener("error", loaded, true);
})();"#;

/// Parsed message sent from [`BRIDGE`] or [`WATCH_IMAGES`] to the reader.
#[derive(Debug, PartialEq)]
pub enum FromPage<'a> {
    Height(u64, f32),
    /// Web view viewport height at the time of paint, in points.
    Painted(u64, f32),
    /// Image load or error event for a reader-served image URL.
    Loaded(&'a str),
    Open(&'a str),
    Sideways(u64, Sideways),
}

impl<'a> FromPage<'a> {
    pub fn parse(message: &'a str) -> Option<Self> {
        if let Some(url) = message.strip_prefix("o:") {
            return Some(FromPage::Open(url));
        }
        if let Some(url) = message.strip_prefix("l:") {
            return Some(FromPage::Loaded(url));
        }
        let (kind, rest) = message.split_once(':')?;
        let (page, rest) = rest.split_once(':')?;
        let page = page.parse().ok()?;
        let numbers = rest
            .split(':')
            .map(|n| n.parse().ok().filter(|n: &f32| n.is_finite()))
            .collect::<Option<Vec<f32>>>()?;
        match (kind, numbers.as_slice()) {
            ("h", &[height]) => Some(FromPage::Height(page, height)),
            ("p", &[height]) => Some(FromPage::Painted(page, height)),
            ("x", &[offset, view, content]) => Some(FromPage::Sideways(
                page,
                Sideways {
                    offset,
                    view,
                    content,
                },
            )),
            _ => None,
        }
    }
}

/// Initial web view height before the page reports its layout height, in points.
pub const MIN_HEIGHT: f32 = 40.0;

/// Returns a standalone JS snippet that scrolls `document.body` to `offset` points from
/// the left edge, handling RTL layouts.
pub fn scroll_sideways(offset: f32) -> String {
    format!(
        "(function (b) {{ b.scrollLeft = getComputedStyle(b).direction === \"rtl\" \
         ? {offset} - (b.scrollWidth - b.clientWidth) : {offset}; }})(document.body);"
    )
}

/// Returns `true` when the web view viewport `height` covers `page_height` (at least
/// [`MIN_HEIGHT`]) within 1 point, comparing [`FromPage::Painted`] against
/// [`FromPage::Height`].
pub fn tall_enough(height: f32, page_height: f32) -> bool {
    height + 1.0 >= page_height.max(MIN_HEIGHT)
}

/// Builds the HTML document for a message body (sanitized HTML or escaped plain text) and
/// returns its [`Served`] metadata.
///
/// Rewrites image URLs to [`IMAGE_SCHEME`] with `number`. In dark mode, uses dark chrome
/// when HTML colors were successfully shifted (or for plain text); HTML using CSS
/// variables falls back to a light page.
pub(super) fn body_page(
    number: u64,
    html: Option<&str>,
    text: Option<&str>,
    appearance: &Appearance,
) -> Served {
    let palette = appearance.dark.as_ref().map(|dark| dark.palette);
    let served = match html {
        Some(html) => serve_images(html, &image_base(number), palette),
        None => Served {
            html: format!(
                "<pre style=\"white-space: pre-wrap; font-family: inherit; margin: 0\">{}</pre>",
                escape(text.unwrap_or_default())
            ),
            remote_urls: Vec::new(),
            dark: palette.is_some(),
        },
    };
    let colors = match &appearance.dark {
        Some(dark) if served.dark => &dark.colors,
        _ => &appearance.light,
    };
    let html = format!(
        "<!DOCTYPE html>\n<html style=\"{SIZE} overflow: hidden !important\"><head><meta charset=\"utf-8\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{CSP}\">\
         <meta name=\"referrer\" content=\"no-referrer\">\
         <meta name=\"catmail-page\" content=\"{number}\">\
         <style>{BASE_STYLE} html {{ color: {}; background: {}; }} a[href] {{ color: {}; }} \
         ::selection {{ background: {}; }}</style>\
         </head>\n<body style=\"{SIZE} overflow-x: auto !important; \
         overflow-y: hidden !important; scrollbar-width: none !important\">\n{}\n</body></html>\n",
        colors.foreground, colors.background, colors.link, colors.selection, served.html,
    );
    Served { html, ..served }
}

/// Builds an empty HTML page using the reader theme colors so the web process warms up
/// before a message opens.
pub(super) fn blank_page(number: u64, appearance: &Appearance) -> String {
    body_page(number, None, None, appearance).html
}

pub struct Appearance {
    pub light: Colors,
    /// Dark mode settings, when active.
    pub dark: Option<DarkAppearance>,
}

pub struct DarkAppearance {
    /// Target palette for shifting message HTML colors.
    pub palette: DarkPalette,
    pub colors: Colors,
}

/// Reader theme CSS colors placed beneath message styles.
pub struct Colors {
    pub foreground: String,
    pub background: String,
    pub link: String,
    /// Text selection highlight matching the app theme (overrides WebKit's default).
    pub selection: String,
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::html) fn colors() -> Colors {
        Colors {
            foreground: "#111".into(),
            background: "#fff".into(),
            link: "#06c".into(),
            selection: "#264F784D".into(),
        }
    }

    pub(in crate::html) fn light() -> Appearance {
        Appearance {
            light: colors(),
            dark: None,
        }
    }

    #[test]
    fn the_policy_comes_before_the_message() {
        let page = body_page(
            1,
            Some("<p>hi <img src=\"https://tracker.example/p.gif\"></p>"),
            None,
            &light(),
        )
        .html;
        let policy = page.find("Content-Security-Policy").unwrap();
        let body = page.find("<body").unwrap();
        assert!(policy < body);
        assert!(page.contains("default-src 'none'"));
        assert!(page.contains(&format!("img-src data: {}:;", super::super::IMAGE_SCHEME)));
        assert!(!page.contains("src=\"https:"), "{page}");
    }

    #[test]
    fn the_page_itself_never_scrolls() {
        // Style attributes override `!important` stylesheet rules like
        // `html, body { height: 100% !important }` so newsletters cannot trap vertical
        // scrolling.
        let page = blank_page(1, &light());
        assert!(
            page.contains(&format!(
                "<html style=\"{SIZE} overflow: hidden !important\">"
            )),
            "{page}"
        );
        assert!(
            page.contains(&format!(
                "<body style=\"{SIZE} overflow-x: auto !important; overflow-y: hidden !important; scrollbar-width: none !important\">"
            )),
            "{page}"
        );
        for tag in ["<html style=\"", "<body style=\""] {
            let style = &page[page.find(tag).unwrap() + tag.len()..];
            let style = &style[..style.find('"').unwrap()];
            // Keep body in normal flow so it contributes height to the root element.
            assert!(style.contains("position: static !important"), "{style}");
        }
        assert!(!BRIDGE.contains("scrollHeight"));
    }

    #[test]
    fn the_body_shows_no_sideways_scroller_and_says_how_it_is_scrolled() {
        // Hide the body's own horizontal scrollbar so the reader can show a fixed bar at
        // the bottom of the pane.
        let page = blank_page(1, &light());
        assert!(
            page.contains("body::-webkit-scrollbar { display: none !important; }"),
            "{page}"
        );
        assert!(BRIDGE.contains(r#""x:" + page + ":" + now"#), "{BRIDGE}");
        assert!(
            BRIDGE.contains("offset + \":\" + body.clientWidth + \":\" + body.scrollWidth"),
            "{BRIDGE}"
        );
        assert!(BRIDGE.contains(r#"body.addEventListener("scroll", sideways"#));
    }

    #[test]
    fn a_right_to_left_body_is_scrolled_from_its_left_edge_too() {
        // RTL `scrollLeft` starts at 0 on the right and goes negative leftwards;
        // normalize both reporting and scrolling to the left edge.
        assert!(
            BRIDGE.contains("offset += body.scrollWidth - body.clientWidth"),
            "{BRIDGE}"
        );
        assert_eq!(
            scroll_sideways(300.0),
            "(function (b) { b.scrollLeft = getComputedStyle(b).direction === \"rtl\" \
             ? 300 - (b.scrollWidth - b.clientWidth) : 300; })(document.body);"
        );
    }

    #[test]
    fn a_selection_on_the_page_is_highlighted_as_in_the_app() {
        // Overrides WebKit's default blue selection color.
        let page = blank_page(1, &light());
        assert!(
            page.contains("::selection { background: #264F784D; }"),
            "{page}"
        );
    }

    #[test]
    fn the_page_says_each_image_that_came_or_failed() {
        // Captures load/error for reader images so the pacer does not stall waiting on them.
        for event in ["load", "error"] {
            let listens = format!("document.addEventListener(\"{event}\", loaded, true)");
            assert!(WATCH_IMAGES.contains(&listens), "{event}");
        }
        assert!(WATCH_IMAGES.contains(r#""l:" + src"#));
        let only_ours = format!(
            "src.lastIndexOf(\"{}:\", 0) === 0",
            super::super::IMAGE_SCHEME
        );
        assert!(WATCH_IMAGES.contains(&only_ours), "{WATCH_IMAGES}");
    }

    #[test]
    fn nothing_but_a_click_leads_the_page_to_a_link() {
        // Block link context menus and drops so external pages cannot open inside the
        // CSP-restricted view.
        for event in ["contextmenu", "dragover", "drop"] {
            assert!(BRIDGE.contains(&format!("\"{event}\"")), "{event}");
        }
    }

    #[test]
    fn plain_text_is_escaped() {
        let page = body_page(1, None, Some("<b>&"), &light());
        assert!(page.html.contains("&lt;b&gt;&amp;"));
        assert!(page.remote_urls.is_empty());
    }

    #[test]
    fn a_dark_page_unless_the_messages_colors_cant_be_moved() {
        let appearance = Appearance {
            light: colors(),
            dark: Some(DarkAppearance {
                palette: DarkPalette {
                    background: [0x20; 3],
                    foreground: [0xe0; 3],
                },
                colors: Colors {
                    foreground: "#eee".into(),
                    background: "#222".into(),
                    link: "#6af".into(),
                    selection: "#264F784D".into(),
                },
            }),
        };
        let shown_in = |page: &Served| {
            let dark = page
                .html
                .contains("html { color: #eee; background: #222; }");
            let light = page
                .html
                .contains("html { color: #111; background: #fff; }");
            assert_ne!(dark, light, "{}", page.html);
            assert_eq!(page.dark, dark, "{}", page.html);
            dark
        };
        let html = "<p bgcolor=\"white\">x</p>";
        let page = body_page(1, Some(html), None, &appearance);
        assert!(shown_in(&page), "recolored HTML");
        assert!(page.html.contains("bgcolor=\"#202020\""), "{}", page.html);
        let custom = "<p style=\"color:var(--fg)\">x</p>";
        let page = body_page(1, Some(custom), None, &appearance);
        assert!(!shown_in(&page), "HTML that couldn't be recolored");
        assert!(
            shown_in(&body_page(1, None, Some("x"), &appearance)),
            "plain text"
        );
        assert!(
            !shown_in(&body_page(1, Some(html), None, &light())),
            "light"
        );
    }

    #[test]
    fn reads_what_the_page_says() {
        assert_eq!(FromPage::parse("h:3:640"), Some(FromPage::Height(3, 640.0)));
        assert_eq!(
            FromPage::parse("o:https://example.com/"),
            Some(FromPage::Open("https://example.com/"))
        );
        assert_eq!(
            FromPage::parse("p:3:480"),
            Some(FromPage::Painted(3, 480.0))
        );
        assert_eq!(
            FromPage::parse("l:catmail-image://app/3/cid/a%40b"),
            Some(FromPage::Loaded("catmail-image://app/3/cid/a%40b"))
        );
        assert_eq!(
            FromPage::parse("x:3:120.5:400:1600"),
            Some(FromPage::Sideways(
                3,
                Sideways {
                    offset: 120.5,
                    view: 400.0,
                    content: 1600.0
                }
            ))
        );
        for unknown in [
            "h:3:tall",
            "h:640",
            "h:3:640:1",
            "h:3:NaN",
            "r:3",
            "d:3",
            "p:3",
            "x:3:1",
            "x:3:1:400",
            "x:3:1:400:1600:2",
            "x:3:1:wide:1600",
            "x",
        ] {
            assert_eq!(FromPage::parse(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn the_page_says_its_number() {
        let page = blank_page(7, &light());
        assert!(
            page.contains("<meta name=\"catmail-page\" content=\"7\">"),
            "{page}"
        );
    }

    #[test]
    fn a_page_shows_once_the_web_view_has_grown_to_it() {
        assert!(!tall_enough(MIN_HEIGHT, 620.0), "not grown yet");
        assert!(tall_enough(620.0, 620.0));
        assert!(tall_enough(700.0, 620.0), "taller than the page");
        // Allow 1-point tolerance for fractional CSS rounding.
        assert!(tall_enough(619.5, 620.2), "rounded");
        assert!(tall_enough(619.0, 620.0), "a point short");
        assert!(!tall_enough(618.9, 620.0), "more than a point short");
        // Pages shorter than MIN_HEIGHT still pass once the view reaches MIN_HEIGHT.
        assert!(
            tall_enough(MIN_HEIGHT, 12.0),
            "shorter than the least height"
        );
        assert!(tall_enough(MIN_HEIGHT - 1.0, 12.0));
        assert!(
            !tall_enough(MIN_HEIGHT - 2.0, 12.0),
            "not yet at the least height"
        );
    }
}
