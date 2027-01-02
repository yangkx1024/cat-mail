//! HTML sanitizer and dark-mode recoloring pass for email bodies.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};

use ammonia::{Builder, UrlRelative};
use html5ever::tokenizer::{TagKind, Token, TokenSink, TokenSinkResult};

use crate::dark::{DarkPalette, Role};
use crate::{css, tokens};

/// Presentational attributes needed by table-based email layouts.
const LAYOUT_ATTRIBUTES: &[&str] = &[
    "align",
    "bgcolor",
    "border",
    "cellpadding",
    "cellspacing",
    "class",
    "color",
    "dir",
    "face",
    "height",
    "size",
    "style",
    "valign",
    "width",
];

/// Callback that optionally rewrites an `<img>` `src` attribute.
pub(crate) type ImageHook = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

static SANITIZER: LazyLock<Builder<'static>> = LazyLock::new(|| sanitizer(None, None));

pub(crate) struct Recolor {
    palette: DarkPalette,
    /// Set when a `style` attribute uses a CSS variable (`var()`) in a color property.
    colors_from_variables: Arc<AtomicBool>,
}

/// Builds the shared ammonia sanitizer. `on_image` rewrites image sources during the same
/// pass, and `recolor` shifts attribute colors for dark mode.
pub(crate) fn sanitizer(on_image: Option<ImageHook>, recolor: Option<Recolor>) -> Builder<'static> {
    let palette = recolor.as_ref().map(|r| r.palette);
    let mut builder = Builder::default();
    builder
        .add_tags(["font"])
        // Strip `<title>` content completely so ammonia does not render it as leading body
        // text.
        .add_clean_content_tags(["title"])
        .add_generic_attributes(LAYOUT_ATTRIBUTES)
        // Strip `cite` attributes from quote/edit tags because ammonia does not check
        // their URL schemes (such as `javascript:`), while keeping `type="cite"`.
        .rm_tag_attributes("blockquote", &["cite"])
        .rm_tag_attributes("q", &["cite"])
        .rm_tag_attributes("del", &["cite"])
        .rm_tag_attributes("ins", &["cite"])
        .url_schemes(HashSet::from(["http", "https", "mailto", "cid", "data"]))
        // Relative URLs have no base URL in email.
        .url_relative(UrlRelative::Deny)
        .attribute_filter(move |element, attribute, value| {
            let url_attribute = matches!(attribute, "href" | "src");
            let image = element == "img" && attribute == "src";
            if url_attribute && is_data_url(value) && !image {
                // Allow `data:` URLs on `<img>` only; links with `data:` could embed
                // entire HTML documents.
                None
            } else if attribute == "style" {
                // Re-serialize inline `style` attributes so remote CSS backgrounds remain
                // blockable.
                let style = css::sanitize_style(value, palette);
                if style.colors_from_variables
                    && let Some(recolor) = &recolor
                {
                    recolor.colors_from_variables.store(true, Ordering::Relaxed);
                }
                (!style.css.is_empty()).then_some(Cow::Owned(style.css))
            } else if let Some(span) = bounded_span(attribute, value) {
                Some(Cow::Owned(span))
            } else if let Some(replaced) =
                on_image.as_ref().filter(|_| image).and_then(|f| f(value))
            {
                Some(Cow::Owned(replaced))
            } else if let Some(recolored) =
                palette.and_then(|palette| recolor_attribute(palette, attribute, value))
            {
                Some(Cow::Owned(recolored))
            } else {
                Some(Cow::Borrowed(value))
            }
        });
    builder
}

/// Clamps `colspan` (1000) and `rowspan` (65534) to HTML browser limits so `html2text`
/// ([`text`](crate::text())) does not overflow or panic on huge values.
fn bounded_span(attribute: &str, value: &str) -> Option<String> {
    let limit: u64 = match attribute {
        "colspan" => 1000,
        "rowspan" => 65534,
        _ => return None,
    };
    let span: u64 = value.trim().parse().ok()?;
    (span > limit).then(|| limit.to_string())
}

/// Recolors `bgcolor` and `color` attributes for dark mode; `style` attributes are
/// handled separately.
fn recolor_attribute(palette: DarkPalette, attribute: &str, value: &str) -> Option<String> {
    match attribute {
        "bgcolor" => palette.recolor_attribute(value, Role::Surface),
        "color" => palette.recolor_attribute(value, Role::Text),
        _ => None,
    }
}

/// Checks for `data:` using the same URL parser as ammonia (which strips tabs, newlines,
/// and leading control characters) so both agree on scheme checks.
fn is_data_url(value: &str) -> bool {
    url::Url::parse(value).is_ok_and(|u| u.scheme() == "data")
}

/// Sanitizes email HTML for safe display.
///
/// Strips scripts, forms, frames, and event handlers while keeping table layout
/// attributes, sanitized inline `style` attributes, and safe links (`http`, `https`,
/// `mailto`, `cid`). All stylesheets are sanitized rule by rule (`css.rs`) and emitted
/// inside a single attribute-free leading `<style>` element, which downstream passes
/// expect. Image URLs (`http`, `https`, `cid:`, `data:`) remain intact so the renderer
/// can decide whether to load or block them.
pub fn sanitize_html(html: &str) -> String {
    let sheet = css::sanitize(&style_sheets(html), None);
    with_sheet(&sheet.css, &SANITIZER, html)
}

/// Prepares HTML from [`sanitize_html`] for embedding inside `.class` in another
/// document (such as a reply quote). Returns the stylesheet scoped to `.class` and the
/// remaining HTML body without the leading `<style>` element. `class` must be a valid CSS
/// identifier.
pub fn nested<'a>(html: &'a str, class: &str) -> (String, &'a str) {
    let (sheet, rest) = sanitized_sheet(html);
    let scoped = sheet.map(|sheet| css::sanitize_scoped(&[sheet], class).css);
    (scoped.unwrap_or_default(), rest)
}

/// Strips the leading `<style>` element from [`sanitize_html`] output for environments
/// without stylesheet support (such as the composer editor).
pub fn without_sheet(html: &str) -> &str {
    sanitized_sheet(html).1
}

/// Re-runs the sanitizer on [`sanitize_html`] output with `on_image` and optional dark
/// recoloring, returning `(html, is_dark)`.
///
/// When `dark` is `Some`, shifts colors in stylesheets, `style` attributes, and legacy
/// `bgcolor`/`color` attributes (`dark.rs`). Messages with their own dark-mode styles
/// are still recolored so unstyled light regions do not stay dark-on-dark; within dark
/// blocks, lines stay uninverted while backgrounds and text still adjust (`css.rs`).
///
/// Recoloring is skipped if any color property uses CSS custom properties (`var()`),
/// because variable resolution depends on the cascade and cannot be recolored safely.
/// Such messages are returned unchanged for light-mode rendering.
///
/// `on_image` may be invoked twice when an inline `style` attribute triggers a fallback
/// pass without recoloring.
pub(crate) fn clean_for(
    html: &str,
    on_image: &dyn Fn() -> Option<ImageHook>,
    dark: Option<DarkPalette>,
) -> (String, bool) {
    // Recolor the stylesheet first because it is cheap and detects CSS variables early.
    let sheet = dark.map(|palette| {
        let sheet = css::sanitize(sanitized_sheet(html).0.as_slice(), Some(palette));
        (palette, sheet)
    });
    if let Some((palette, sheet)) = &sheet
        && !sheet.colors_from_variables
    {
        // Inline `style` attributes may still use `var()`; if so, re-run without
        // recoloring.
        let colors_from_variables = Arc::new(AtomicBool::new(false));
        let recolor = Recolor {
            palette: *palette,
            colors_from_variables: colors_from_variables.clone(),
        };
        let recolored = with_sheet(&sheet.css, &sanitizer(on_image(), Some(recolor)), html);
        if !colors_from_variables.load(Ordering::Relaxed) {
            return (recolored, true);
        }
    }
    let adapts_to_dark = sheet.is_some_and(|(_, sheet)| sheet.adapts_to_dark);
    (clean(&sanitizer(on_image(), None), html), adapts_to_dark)
}

/// Re-cleans [`sanitize_html`] output using a custom `builder` while preserving its
/// sanitized stylesheet.
pub(crate) fn clean(builder: &Builder<'_>, html: &str) -> String {
    let sheet = css::sanitize(sanitized_sheet(html).0.as_slice(), None);
    with_sheet(&sheet.css, builder, html)
}

/// Prepends `sheet` before `builder.clean(html)`, since ammonia strips `<style>` elements.
fn with_sheet(sheet: &str, builder: &Builder<'_>, html: &str) -> String {
    let mut out = Vec::new();
    if !sheet.is_empty() {
        out.extend_from_slice(b"<style>");
        out.extend_from_slice(sheet.as_bytes());
        out.extend_from_slice(b"</style>");
    }
    // Write directly into `out` after `<style>` to avoid allocating an intermediate
    // string.
    builder
        .clean(html)
        .write_to(&mut out)
        .expect("writing to a Vec doesn't fail");
    String::from_utf8(out).expect("html5ever writes UTF-8")
}

/// Splits the leading attribute-free `<style>` element produced by [`sanitize_html`] from
/// the rest of the HTML without re-tokenizing. Safe because sanitized CSS contains no `<`
/// characters and ammonia strips all other `<style>` tags.
fn sanitized_sheet(html: &str) -> (Option<css::Element>, &str) {
    let Some((css, rest)) = html
        .strip_prefix("<style>")
        .and_then(|html| html.split_once("</style>"))
    else {
        return (None, html);
    };
    let sheet = css::Element {
        media: None,
        css: css.to_owned(),
    };
    (Some(sheet), rest)
}

/// Extracts HTML `<style>` elements using raw-text tokenizer rules (ignoring `<style>`
/// inside `<script>`, `<textarea>`, `<svg>`, `<math>`, or non-CSS `type` attributes).
fn style_sheets(html: &str) -> Vec<css::Element> {
    struct Sink {
        sheets: RefCell<Vec<css::Element>>,
        /// Accumulated CSS bytes.
        len: Cell<usize>,
        /// Depth of open `<svg>` and `<math>` elements.
        foreign: Cell<usize>,
        in_style: Cell<bool>,
    }

    impl TokenSink for Sink {
        type Handle = ();

        fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
            match token {
                Token::TagToken(tag) if tag.kind == TagKind::StartTag => {
                    let name = &*tag.name;
                    if matches!(name, "svg" | "math") {
                        if !tag.self_closing {
                            self.foreign.set(self.foreign.get() + 1);
                        }
                    } else if self.foreign.get() == 0 {
                        let attribute = |name: &str| {
                            let attr = tag.attrs.iter().find(|a| &*a.name.local == name);
                            attr.map(|a| a.value.to_string())
                        };
                        let css = attribute("type")
                            .is_none_or(|t| t.is_empty() || t.eq_ignore_ascii_case("text/css"));
                        let sheet = name == "style" && css;
                        if sheet {
                            self.sheets.borrow_mut().push(css::Element {
                                media: attribute("media"),
                                css: String::new(),
                            });
                        }
                        self.in_style.set(sheet);
                        return tokens::after_start_tag(name);
                    }
                }
                Token::TagToken(tag) => {
                    if matches!(&*tag.name, "svg" | "math") {
                        self.foreign.set(self.foreign.get().saturating_sub(1));
                    }
                    self.in_style.set(false);
                }
                Token::CharacterTokens(text) if self.in_style.get() => {
                    // Cap extracted CSS before handing off to `css::sanitize`.
                    if self.len.get() < 4 * css::MAX_LEN
                        && let Some(sheet) = self.sheets.borrow_mut().last_mut()
                    {
                        sheet.css.push_str(&text);
                        self.len.set(self.len.get() + text.len());
                    }
                }
                _ => {}
            }
            TokenSinkResult::Continue
        }
    }

    let sink = Sink {
        sheets: RefCell::default(),
        len: Cell::new(0),
        foreign: Cell::new(0),
        in_style: Cell::new(false),
    };
    tokens::tokenize(html, sink).sheets.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::dark::TEST_PALETTE as PALETTE;

    /// Recolors `html` for dark mode, returning `None` if CSS variables forced light mode.
    fn recolor_html(html: &str) -> Option<String> {
        let (html, dark) = clean_for(html, &|| None, Some(PALETTE));
        dark.then_some(html)
    }

    #[test]
    fn a_nested_message_keeps_its_styles_to_itself() {
        let clean = sanitize_html("<style>body{margin:0}p{color:red}</style><p>x</p>");
        assert_eq!(
            nested(&clean, "q"),
            (".q{margin:0;}.q p{color:red;}".to_owned(), "<p>x</p>")
        );
        assert_eq!(nested("<p>x</p>", "q"), (String::new(), "<p>x</p>"));
        assert_eq!(without_sheet(&clean), "<p>x</p>");
        assert_eq!(without_sheet("<p>x</p>"), "<p>x</p>");
    }

    #[test]
    fn keeps_style_sheets_rewritten_in_front() {
        let dirty = r#"<html><head><style>.a{color:red;background:url(https://t.example/p.gif)}</style>
            <style>@import "https://t.example/s.css";@media (max-width:600px){.a{width:100%}}</style>
            </head><body><p class="a">x</p></body></html>"#;
        let clean = sanitize_html(dirty);
        assert!(
            clean.starts_with(
                "<style>.a{color:red;}@media (max-width:600px){.a{width:100%;}}</style>"
            ),
            "{clean}"
        );
        assert_eq!(clean.matches("<style").count(), 1, "{clean}");
        assert!(!clean.contains("t.example"), "{clean}");
        // Idempotent because downstream passes re-run the sanitizer on stored HTML.
        assert_eq!(sanitize_html(&clean), clean);
    }

    #[test]
    fn a_style_sheet_cannot_end_its_element() {
        for dirty in [
            r#"<style>.a::after{content:"</style><img src=x onerror=alert(1)>"}</style>"#,
            "<style>.a{color:red}</style><script>alert(1)</script>",
            "<svg><style>&lt;/style&gt;&lt;img src=x onerror=alert(1)&gt;</style></svg>",
            "<math><mtext><table><mglyph><style>&lt;/style&gt;&lt;img src=x onerror=alert(1)&gt;</style>",
            "<noscript><style></noscript><img src=x onerror=alert(1)></style>",
            "<style>.a{color:red}<!--</style><img src=x onerror=alert(1)>-->",
        ] {
            let clean = sanitize_html(dirty);
            for gone in ["onerror", "<script", "alert(1)<"] {
                assert!(!clean.contains(gone), "{gone} survived {dirty}: {clean}");
            }
            let (sheet, _) = sanitized_sheet(&clean);
            assert_eq!(sheet.as_slice(), style_sheets(&clean), "{dirty}: {clean}");
            assert!(
                sheet.is_none_or(|s| !s.css.contains('<')),
                "{dirty}: {clean}"
            );
        }
    }

    #[test]
    fn style_sheets_keep_their_media_and_type() {
        let clean = sanitize_html(
            r#"<style media="print">p{display:none}</style><style media="screen and (max-width:600px)">.a{width:100%}</style><p>Hello</p>"#,
        );
        assert!(
            clean.starts_with(
                "<style>@media print{p{display:none;}}@media screen and (max-width:600px){.a{width:100%;}}</style>"
            ),
            "{clean}"
        );
        assert_eq!(sanitize_html(&clean), clean);
        // Non-CSS types (such as templates) are ignored; `text/css` is case-insensitive.
        let clean = sanitize_html(
            r#"<style type="text/x-template">p{display:none}</style><style type="TEXT/CSS">.a{color:red}</style>"#,
        );
        assert!(
            clean.starts_with("<style>.a{color:red;}</style>"),
            "{clean}"
        );
        // `media` attributes determine whether a sheet targets dark mode, leaving its
        // colors unchanged.
        let adaptive = sanitize_html(
            r#"<style media="(prefers-color-scheme: dark)">.a{color:#eee}</style><p class=a style="color:#333">x</p>"#,
        );
        let dark = recolor_html(&adaptive).unwrap();
        assert!(
            dark.starts_with(
                "<style>@media (prefers-color-scheme: dark){.a{color:#eeeeee;}}</style>"
            ),
            "{dark}"
        );
        assert!(!dark.contains("#333"), "{dark}");
    }

    #[test]
    fn moves_colors_for_a_dark_page() {
        let clean = sanitize_html(
            r##"<style>.a{color:#000}</style><table bgcolor="#ffffff"><tr>
            <td style="background:white;padding:4px"><font color="black">x</font>
            <img src="cid:logo@x" width="10"></td></tr></table>"##,
        );
        let dark = recolor_html(&clean).unwrap();
        assert!(
            dark.starts_with("<style>.a{color:#e0e0e0;}</style>"),
            "{dark}"
        );
        for moved in [
            r##"bgcolor="#202020""##,
            r#"style="background:#202020;padding:4px;""#,
            r##"color="#e0e0e0""##,
            r#"src="cid:logo@x" width="10""#,
        ] {
            assert!(dark.contains(moved), "{moved}: {dark}");
        }
        // CSS variables in stylesheets or attributes disable dark-mode recoloring.
        for custom in [
            r#"<style>.a{--fg:#000}</style><p class=a style="color:var(--fg)">x</p>"#,
            r#"<style>.a{color:var(--fg)}</style><p class=a style="--fg:#000">x</p>"#,
            r#"<p style="background:var(--bg, #fff)">x</p><p style="margin:0">y</p>"#,
        ] {
            assert_eq!(recolor_html(&sanitize_html(custom)), None, "{custom}");
        }
        // Messages with no color properties remain unchanged.
        let plain = sanitize_html("<style>p{margin:0;}</style><p align=\"center\">x</p>");
        assert_eq!(recolor_html(&plain).as_deref(), Some(&*plain));
    }

    #[test]
    fn recolors_what_a_messages_own_dark_styles_leave() {
        // Real-world transactional emails (for example, sent through Resend) sometimes
        // include only a narrow dark rule (such as `li::marker`) while setting near-black
        // text colors for a light background in inline `style` attributes. Skipping
        // recoloring whenever a dark rule exists would leave that text unreadable on a
        // dark background.
        let clean = sanitize_html(
            r##"<style>@media (prefers-color-scheme: dark){li::marker{color:#c4c4c4}}</style>
            <div style="font-size:15px;line-height:1.6;color:#141414"><p>Hi,</p>
            <p>Top up on the <a href="https://x.example" style="color:#141414">Billing page</a>.</p>
            <hr style="border:0;border-top:1px solid #e6e6e6">
            <p style="font-size:12px;color:#6b6b6b">Footer</p></div>"##,
        );
        let dark = recolor_html(&clean).unwrap();
        // Keep dark-mode rules intact while moving light-mode colors.
        assert!(
            dark.starts_with(
                "<style>@media (prefers-color-scheme: dark){li::marker{color:#c4c4c4;}}</style>"
            ),
            "{dark}"
        );
        for written_for_white in ["#141414", "#6b6b6b", "#e6e6e6"] {
            assert!(
                !dark.contains(written_for_white),
                "{written_for_white}: {dark}"
            );
        }
        // Same when `:root { color-scheme: light dark }` leaves inline text unstyled.
        let scheme = sanitize_html(
            r#"<style>:root{color-scheme:light dark}</style><p style="color:#141414">x</p>"#,
        );
        let dark = recolor_html(&scheme).unwrap();
        assert!(dark.contains("color-scheme:light dark"), "{dark}");
        assert!(!dark.contains("#141414"), "{dark}");
        // Light backgrounds inside dark rules darken so recolored text on them stays
        // legible.
        let card = sanitize_html(
            r#"<style>@media (prefers-color-scheme: dark){.card{background:white}}</style><p class=card style="color:black">x</p>"#,
        );
        let dark = recolor_html(&card).unwrap();
        assert!(
            dark.starts_with(
                "<style>@media (prefers-color-scheme: dark){.card{background:#202020;}}</style>"
            ),
            "{dark}"
        );
        assert!(dark.contains(r#"style="color:#e0e0e0;""#), "{dark}");
        // When dark rules use CSS variables, fall back to original colors so text is not
        // lightened over a preserved white background.
        let custom = sanitize_html(
            r#"<style>:root{--bg:white}@media (prefers-color-scheme: dark){.a{background:var(--bg)}}</style><p class=a style="color:black">x</p>"#,
        );
        let (html, dark) = clean_for(&custom, &|| None, Some(PALETTE));
        assert!(dark);
        assert_eq!(html, custom);
    }

    #[test]
    fn the_sanitized_sheet_is_the_one_tokenizing_finds() {
        // Downstream passes slice the leading `<style>` directly without re-tokenizing,
        // which must match `style_sheets` on `sanitize_html` output (see also
        // `a_style_sheet_cannot_end_its_element`).
        for dirty in [
            "<p>no sheet</p>",
            "<style></style><p>empty</p>",
            "<style>.a{color:red}</style><style media=\"print\">p{display:none}</style>",
            "<p>late</p><style>.a{color:red}</style>",
            "<style>.a{\r\ncolor:red}\r.b{color:blue}</style>",
            "<style>.a::after{content:\"\0\u{0}x\"}</style>",
            "<svg><style>.a{color:red}</style></svg><textarea><style>.b{}</style></textarea>",
        ] {
            let clean = sanitize_html(dirty);
            let (sheet, _) = sanitized_sheet(&clean);
            assert_eq!(sheet.as_slice(), style_sheets(&clean), "{dirty}: {clean}");
        }
    }

    #[test]
    fn only_real_style_sheets_are_read() {
        // `<style>` inside `<svg>` is dropped, and inside `<textarea>` or `<script>` is
        // text.
        for not_a_sheet in [
            "<svg><style>.a{color:red}</style></svg>",
            "<textarea><style>.a{color:red}</style></textarea>",
            "<script>var s = '<style>.a{color:red}</style>';</script>",
        ] {
            assert!(
                !sanitize_html(not_a_sheet).contains("<style"),
                "{not_a_sheet}"
            );
        }
    }

    #[test]
    fn drops_background_images_of_table_cells() {
        // Only `<img>` elements load images; table background attributes are stripped.
        let clean = sanitize_html(
            r##"<table background="https://x.example/a.png"><tr>
            <td background="cid:bg@x" bgcolor="#fff">hi</td></tr></table>"##,
        );
        assert!(!clean.contains("background"), "{clean}");
        assert!(clean.contains(r##"bgcolor="#fff""##), "{clean}");
    }

    #[test]
    fn strips_active_content_and_keeps_layout() {
        let dirty = r##"<html><head><title>Template v2</title><style>p{}</style><script>alert(1)</script></head>
            <body onload="x()"><table width="600" bgcolor="#fff"><tr>
            <td style="padding:4px" onclick="y()"><font color="red">你好</font>
            <img src="https://tracker.example/p.gif"><img src="cid:logo@x">
            <img src="data:image/png;base64,AAAA"><a href="javascript:z()">j</a>
            <a href="data:text/html,<script>">d</a><a href="https://example.com">ok</a>
            <iframe src="https://example.com"></iframe><form><input></form>
            </td></tr></table></body></html>"##;
        let clean = sanitize_html(dirty);
        for gone in [
            "<script",
            "alert",
            "<style",
            "onload",
            "onclick",
            "javascript",
            "<iframe",
            "<form",
            "<input",
            "data:text",
            // `<title>` text is stripped, unlike text inside other removed tags.
            "Template",
        ] {
            assert!(!clean.contains(gone), "{gone} survived: {clean}");
        }
        for kept in [
            r##"<table width="600" bgcolor="#fff">"##,
            r#"style="padding:4px;""#,
            r#"<font color="red">你好</font>"#,
            r#"src="https://tracker.example/p.gif""#,
            r#"src="cid:logo@x""#,
            r#"src="data:image/png;base64,AAAA""#,
            r#"href="https://example.com""#,
        ] {
            assert!(clean.contains(kept), "{kept} lost: {clean}");
        }
    }

    #[test]
    fn obfuscated_data_links_and_css_fetches_are_removed() {
        for dirty in [
            "<a href=\"&#1;data:text/html,x\">a</a>",
            "<a href=\"da&#9;ta:text/html,x\">a</a>",
            "<a href=\"d&#10;ata:text/html,x\">a</a>",
            "<a href=\" DATA:text/html,x\">a</a>",
        ] {
            let clean = sanitize_html(dirty);
            assert!(
                clean.contains("<a") && !clean.contains("href"),
                "{dirty} → {clean}"
            );
        }
        for style in [
            "background:url(https://t.example/p.gif)",
            "background:URL( 'https://t.example' )",
            "background-image:image-set(\"https://t.example\" 1x)",
            "background:u\\72l(https://t.example)",
        ] {
            let clean = sanitize_html(&format!("<p style=\"{style}\">x</p>"));
            assert!(
                clean.contains("<p>x</p>") && !clean.contains("style"),
                "{style} → {clean}"
            );
        }
    }

    #[test]
    fn script_urls_are_removed_however_they_are_written() {
        for dirty in [
            "<a href=\"JavaScript:alert(1)\">a</a>",
            "<a href=\" javascript:alert(1)\">a</a>",
            "<a href=\"java\tscript:alert(1)\">a</a>",
            "<a href=\"java&#10;script:alert(1)\">a</a>",
            "<a href=\"&#106;avascript:alert(1)\">a</a>",
            "<a href=\"&#x6A;avascript&colon;alert(1)\">a</a>",
            "<a href=\"&#1;javascript:alert(1)\">a</a>",
            "<a href=\"vbscript:msgbox(1)\">a</a>",
            "<a href=\"file:///etc/passwd\">a</a>",
            "<a href=\"//t.example/\">a</a>",
            "<img src=\"javascript:alert(1)\">",
            "<img src=\"vbscript:msgbox(1)\">",
            "<table background=\"javascript:alert(1)\"><tr><td>a</td></tr></table>",
        ] {
            let clean = sanitize_html(dirty);
            for gone in ["href", "src", "background", "script", "alert", "t.example"] {
                assert!(!clean.contains(gone), "{gone} survived {dirty}: {clean}");
            }
        }
    }

    /// The tags are ammonia's to know, and a later `add_tags` or a new default of its
    /// could let one of these in: each loads something, runs something or redirects.
    #[test]
    fn elements_that_load_or_run_something_are_removed() {
        for dirty in [
            "<link rel=\"stylesheet\" href=\"https://t.example/a.css\">",
            "<base href=\"https://t.example/\">",
            "<meta http-equiv=\"refresh\" content=\"0;url=https://t.example/\">",
            "<object data=\"https://t.example/a.swf\"></object>",
            "<embed src=\"https://t.example/a.swf\">",
            "<video src=\"https://t.example/a.mp4\" poster=\"https://t.example/p.png\"></video>",
            "<audio src=\"https://t.example/a.mp3\" autoplay></audio>",
            "<picture><source srcset=\"https://t.example/a.png\"></picture>",
            "<img srcset=\"https://t.example/a.png 2x\">",
            "<svg><script>alert(1)</script></svg>",
            "<svg><a xlink:href=\"https://t.example/\">a</a></svg>",
            "<svg><use href=\"https://t.example/a.svg#x\"></use></svg>",
            "<svg><foreignObject><iframe src=\"https://t.example/\"></iframe></foreignObject></svg>",
            "<svg><image href=\"https://t.example/a.png\"></image></svg>",
            "<math><maction actiontype=\"statusline\" xlink:href=\"https://t.example/\">a</maction></math>",
            "<template><img src=\"https://t.example/a.png\"></template>",
            "<button formaction=\"https://t.example/\">a</button>",
            "<textarea autofocus onfocus=\"alert(1)\"></textarea>",
            "<a href=\"https://example.com\" ping=\"https://t.example/\">a</a>",
        ] {
            let clean = sanitize_html(dirty);
            for gone in ["t.example", "alert", "<svg", "<math", "onfocus"] {
                assert!(!clean.contains(gone), "{gone} survived {dirty}: {clean}");
            }
        }
    }

    #[test]
    fn a_quote_s_source_url_is_removed() {
        for dirty in [
            r#"<blockquote cite="javascript:alert(1)">a</blockquote>"#,
            r#"<q cite="https://t.example/">a</q>"#,
            r#"<del cite="javascript:alert(1)">a</del>"#,
            r#"<ins cite="data:text/html,x">a</ins>"#,
        ] {
            let clean = sanitize_html(dirty);
            assert!(
                clean.contains(">a</") && !clean.contains("cite"),
                "{dirty} → {clean}"
            );
        }
    }

    #[test]
    fn rewrites_style_attributes_as_declarations() {
        let style = |style: &str| {
            let clean = sanitize_html(&format!("<p style=\"{style}\">x</p>"));
            assert_eq!(sanitize_html(&clean), clean, "{style}");
            clean
        };
        // Preserve `!important`, vendor prefixes, and Outlook `mso-*` properties.
        assert_eq!(
            style(
                " padding : 4px 8px ; color:red !important;-webkit-text-size-adjust:100%;mso-line-height-rule:exactly "
            ),
            "<p style=\"padding:4px 8px;color:red !important;-webkit-text-size-adjust:100%;mso-line-height-rule:exactly;\">x</p>"
        );
        // Drop individual declarations that fetch, execute script, or fail to parse.
        assert_eq!(
            style("color:red;background:url(https://t.example/p.gif);margin:0"),
            "<p style=\"color:red;margin:0;\">x</p>"
        );
        assert_eq!(
            style("width:expression(alert(1));}color:blue;height:1px"),
            "<p style=\"height:1px;\">x</p>"
        );
        // `url (...)` with whitespace is not a CSS function, so nothing loads.
        assert_eq!(
            style("background:url (p.gif)"),
            "<p style=\"background:url (p.gif);\">x</p>"
        );
        // Re-serialized style attributes remain properly escaped, including in dark mode.
        let dirty = r#"<p style="color:#000;font-family:'&quot;><script>alert(1)</script>'">x</p>"#;
        let clean = sanitize_html(dirty);
        for html in [recolor_html(&clean).unwrap(), clean] {
            assert!(html.starts_with("<p style=\"color:#"), "{html}");
            assert!(html.ends_with("\">x</p>"), "{html}");
            assert_eq!(html.matches('"').count(), 2, "{html}");
        }
    }
}
