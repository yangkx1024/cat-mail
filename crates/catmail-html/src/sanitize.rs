//! The sanitizer: what of a message's HTML is kept, and its colors for a dark page.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};

use ammonia::{Builder, UrlRelative};
use html5ever::tokenizer::{TagKind, Token, TokenSink, TokenSinkResult};

use crate::dark::{DarkPalette, Role};
use crate::{css, tokens};

/// Presentation attributes that table-based email layouts depend on.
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

/// Rewrites an `img src` value, or keeps it (`None`).
pub(crate) type ImageHook = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

static SANITIZER: LazyLock<Builder<'static>> = LazyLock::new(|| sanitizer(None, None));

pub(crate) struct Recolor {
    palette: DarkPalette,
    /// Set when a `style` attribute sets colors with custom properties (`var()`), which
    /// can't be moved.
    colors_from_variables: Arc<AtomicBool>,
}

/// The one sanitizer configuration; `on_image` lets a renderer see or replace image
/// sources during the same parse, instead of scanning the HTML text afterwards. With
/// `recolor`, colors in attributes are moved for a dark page.
pub(crate) fn sanitizer(on_image: Option<ImageHook>, recolor: Option<Recolor>) -> Builder<'static> {
    let palette = recolor.as_ref().map(|r| r.palette);
    let mut builder = Builder::default();
    builder
        .add_tags(["font"])
        // The document's title, which no mail client shows as part of the message; ammonia
        // would keep its text, as the body's first words.
        .add_clean_content_tags(["title"])
        .add_generic_attributes(LAYOUT_ATTRIBUTES)
        // A quote's source URL, which ammonia keeps without checking its scheme
        // (`javascript:` included). Browsers neither show nor follow it. (The
        // `type="cite"` that marks quotes in the mail catmail writes is another attribute.)
        .rm_tag_attributes("blockquote", &["cite"])
        .rm_tag_attributes("q", &["cite"])
        .rm_tag_attributes("del", &["cite"])
        .rm_tag_attributes("ins", &["cite"])
        .url_schemes(HashSet::from(["http", "https", "mailto", "cid", "data"]))
        // Relative URLs have no base in an email.
        .url_relative(UrlRelative::Deny)
        .attribute_filter(move |element, attribute, value| {
            let url_attribute = matches!(attribute, "href" | "src");
            let image = element == "img" && attribute == "src";
            if url_attribute && is_data_url(value) && !image {
                // Inline images may be data: URLs; a data: link could carry a whole page.
                None
            } else if attribute == "style" {
                // Written again from its tokens, as style sheets are: remote images must
                // stay blockable, also as CSS backgrounds.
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

/// A table cell's `colspan` or `rowspan` above the largest a browser uses (1000 and
/// 65534 in HTML), cut to that, so the reader lays it out the same; `None` for any other
/// attribute or value. html2text ([`text`](crate::text())) overflows on spans near
/// `usize::MAX` and panics.
fn bounded_span(attribute: &str, value: &str) -> Option<String> {
    let limit: u64 = match attribute {
        "colspan" => 1000,
        "rowspan" => 65534,
        _ => return None,
    };
    let span: u64 = value.trim().parse().ok()?;
    (span > limit).then(|| limit.to_string())
}

/// An attribute's value with its colors moved for a dark page, or `None` for one that
/// has no colors. `style` is recolored where the sanitizer rewrites it.
fn recolor_attribute(palette: DarkPalette, attribute: &str, value: &str) -> Option<String> {
    match attribute {
        "bgcolor" => palette.recolor_attribute(value, Role::Surface),
        "color" => palette.recolor_attribute(value, Role::Text),
        _ => None,
    }
}

/// Whether `value` is a `data:` URL, as judged by the parser ammonia checks schemes with
/// (which ignores tabs and line breaks anywhere and leading control characters, as in
/// `&#1;da&#9;ta:`), so the two can't disagree.
fn is_data_url(value: &str) -> bool {
    url::Url::parse(value).is_ok_and(|u| u.scheme() == "data")
}

/// Makes HTML from a message safe to render: no scripts, forms, frames or event
/// handlers, links only to web, mail and `cid:` targets. Inline `style` attributes and
/// table layout attributes stay, since most email is laid out with them.
/// Style sheets are rewritten rule by rule (`css.rs`) and put back as one `<style>` at the
/// start: what could fetch is dropped, and the sheet can't end its element. That
/// `<style>` is the output's only one and has no attributes, which the readers' passes
/// rely on: they take the sheet from there. `style` attributes are rewritten as a rule's
/// declarations.
/// Image sources (remote URLs, `cid:`, `data:`) are kept: whether remote images load
/// is the renderer's decision, and it should block them by default.
pub fn sanitize_html(html: &str) -> String {
    let sheet = css::sanitize(&style_sheets(html), None);
    with_sheet(&sheet.css, &SANITIZER, html)
}

/// HTML that [`sanitize_html`] produced, to be put inside an element of class `class` of
/// another document (a reply quoting the message): its style sheet with every rule
/// scoped to that element (`html`, `body` and `:root` are the element), and the rest of
/// it. Left in front of the rest, the sheet would apply to the whole document. The sheet
/// has no `<`, so it can't end the `<style>` it is put in; `class` must be an identifier.
pub fn nested<'a>(html: &'a str, class: &str) -> (String, &'a str) {
    let (sheet, rest) = sanitized_sheet(html);
    let scoped = sheet.map(|sheet| css::sanitize_scoped(&[sheet], class).css);
    (scoped.unwrap_or_default(), rest)
}

/// HTML that [`sanitize_html`] produced, without its style sheet: for a document with no
/// place for one (the composer's editor).
pub fn without_sheet(html: &str) -> &str {
    sanitized_sheet(html).1
}

/// HTML that [`sanitize_html`] produced, cleaned again through the sanitizer with the
/// image hook `on_image` makes, and with whether it is for a dark page. With `dark`, its
/// own colors are moved for a dark page with that palette's colors, as Gmail and Outlook
/// show mail written for white (`dark.rs`): in its style sheets, `style` attributes, and
/// `bgcolor` and `color` attributes. A message with dark styles of its own is recolored
/// all the same: where they don't reach (often all but a rule or two, or nothing beyond
/// `color-scheme`) its colors written for white would otherwise be left on a dark page.
/// Those styles' backgrounds and text are moved as any, which leaves the ones written for
/// a dark page as they are, but their lines aren't inverted (`css.rs`).
///
/// Not for a message that sets colors with custom properties (`var()`): what a variable
/// holds where it is used is up to the cascade, which only the engine knows, so no move
/// where it is set keeps every pair it ends up in readable. Such a message is cleaned
/// with its colors as written, to be shown on a light page. Mail clients rarely support
/// them, so mail rarely uses them.
///
/// `on_image` is called for each pass, and a hook it makes must start afresh: a pass is
/// made over when a `style` attribute turns out to use `var()`.
pub(crate) fn clean_for(
    html: &str,
    on_image: &dyn Fn() -> Option<ImageHook>,
    dark: Option<DarkPalette>,
) -> (String, bool) {
    // The sheet alone first, which is cheap: whether the whole is to be recolored.
    let sheet = dark.map(|palette| {
        let sheet = css::sanitize(sanitized_sheet(html).0.as_slice(), Some(palette));
        (palette, sheet)
    });
    if let Some((palette, sheet)) = &sheet
        && !sheet.colors_from_variables
    {
        // Known only once the attributes are rewritten; the rare message that uses them
        // is then cleaned again, as written.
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

/// HTML that [`sanitize_html`] produced, cleaned again through `builder` (the sanitizer
/// with a filter of its own).
pub(crate) fn clean(builder: &Builder<'_>, html: &str) -> String {
    let sheet = css::sanitize(sanitized_sheet(html).0.as_slice(), None);
    with_sheet(&sheet.css, builder, html)
}

/// The sanitizer's output with the style sheet in front. ammonia drops every `<style>`
/// with its content: it doesn't look inside, and writes raw text back as it is.
fn with_sheet(sheet: &str, builder: &Builder<'_>, html: &str) -> String {
    let mut out = Vec::new();
    if !sheet.is_empty() {
        out.extend_from_slice(b"<style>");
        out.extend_from_slice(sheet.as_bytes());
        out.extend_from_slice(b"</style>");
    }
    // Serialized after the sheet: the document's `Display` would build a string of its own
    // that is then copied here.
    builder
        .clean(html)
        .write_to(&mut out)
        .expect("writing to a Vec doesn't fail");
    String::from_utf8(out).expect("html5ever writes UTF-8")
}

/// The style sheet of HTML that [`sanitize_html`] produced, without tokenizing it again: the
/// one `<style>` it writes in front, with no attributes. Its text has no `<` (`css.rs`), so
/// the first `</style>` ends it; ammonia drops every other `<style>`. Bodies stored before
/// sheets were kept have none, and their HTML doesn't start with one either. Other HTML
/// loses its style sheets, which the sanitizer drops anyway. Returns the rest of the HTML
/// too.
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

/// Finds the style sheets of HTML by tokenizing it as the tree builder would switch to raw
/// text (so `<style>` inside `<script>` or `<textarea>` is no style sheet). Style sheets
/// in SVG or MathML are skipped: the sanitizer drops that content whole, and so are those
/// of a `type` other than CSS (templates), which a browser doesn't apply either.
fn style_sheets(html: &str) -> Vec<css::Element> {
    struct Sink {
        sheets: RefCell<Vec<css::Element>>,
        /// The text taken so far.
        len: Cell<usize>,
        /// `<svg>` and `<math>` elements open.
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
                    // The sanitizer would keep no more than this anyway.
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

    /// `html` with its colors moved for a dark page, or `None` for one it is to be shown
    /// light.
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
        // Sanitizing again gives the same: the reader's passes run it on stored HTML.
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
        // A template is no style sheet; `text/css` in any case is one.
        let clean = sanitize_html(
            r#"<style type="text/x-template">p{display:none}</style><style type="TEXT/CSS">.a{color:red}</style>"#,
        );
        assert!(
            clean.starts_with("<style>.a{color:red;}</style>"),
            "{clean}"
        );
        // A sheet's media decide whether it is a message's own dark styles, whose colors
        // aren't moved.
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
        // Colors set with custom properties, in a sheet or an attribute, can't be moved.
        for custom in [
            r#"<style>.a{--fg:#000}</style><p class=a style="color:var(--fg)">x</p>"#,
            r#"<style>.a{color:var(--fg)}</style><p class=a style="--fg:#000">x</p>"#,
            r#"<p style="background:var(--bg, #fff)">x</p><p style="margin:0">y</p>"#,
        ] {
            assert_eq!(recolor_html(&sanitize_html(custom)), None, "{custom}");
        }
        // A message without colors is left as it was.
        let plain = sanitize_html("<style>p{margin:0;}</style><p align=\"center\">x</p>");
        assert_eq!(recolor_html(&plain).as_deref(), Some(&*plain));
    }

    #[test]
    fn recolors_what_a_messages_own_dark_styles_leave() {
        // As box by Simular sent it (through Resend): a single dark rule, for list
        // markers, and the text's colors in `style` attributes, written for white. Its
        // dark styles once kept every color as written: near-black text on a dark page.
        let clean = sanitize_html(
            r##"<style>@media (prefers-color-scheme: dark){li::marker{color:#c4c4c4}}</style>
            <div style="font-size:15px;line-height:1.6;color:#141414"><p>Hi,</p>
            <p>Top up on the <a href="https://x.example" style="color:#141414">Billing page</a>.</p>
            <hr style="border:0;border-top:1px solid #e6e6e6">
            <p style="font-size:12px;color:#6b6b6b">Footer</p></div>"##,
        );
        let dark = recolor_html(&clean).unwrap();
        // Its dark styles kept as they are, everything else moved.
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
        // The same with only `color-scheme`, which leaves styled text as it is.
        let scheme = sanitize_html(
            r#"<style>:root{color-scheme:light dark}</style><p style="color:#141414">x</p>"#,
        );
        let dark = recolor_html(&scheme).unwrap();
        assert!(dark.contains("color-scheme:light dark"), "{dark}");
        assert!(!dark.contains("#141414"), "{dark}");
        // A light background in its dark styles is made dark too, the text on it moved
        // wherever it is set.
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
        // Its dark styles taking colors from variables, it is shown as written: moving
        // the text around them could leave it light on the white they keep.
        let custom = sanitize_html(
            r#"<style>:root{--bg:white}@media (prefers-color-scheme: dark){.a{background:var(--bg)}}</style><p class=a style="color:black">x</p>"#,
        );
        let (html, dark) = clean_for(&custom, &|| None, Some(PALETTE));
        assert!(dark);
        assert_eq!(html, custom);
    }

    #[test]
    fn the_sanitized_sheet_is_the_one_tokenizing_finds() {
        // The reader's passes take the sheet from the front rather than tokenizing the
        // message again, which is right only for what `sanitize_html` writes (see also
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
        // In SVG the sanitizer drops it all; in a textarea or a script it is text.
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
        // Only `<img>` gets its images: the reader's page fills in nothing else.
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
            // Not shown, unlike the text the sanitizer keeps of the tags it drops.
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
        // What mail uses stays: `!important`, vendor prefixes, Outlook's own properties.
        assert_eq!(
            style(
                " padding : 4px 8px ; color:red !important;-webkit-text-size-adjust:100%;mso-line-height-rule:exactly "
            ),
            "<p style=\"padding:4px 8px;color:red !important;-webkit-text-size-adjust:100%;mso-line-height-rule:exactly;\">x</p>"
        );
        // A declaration that fetches, runs script or doesn't parse goes alone.
        assert_eq!(
            style("color:red;background:url(https://t.example/p.gif);margin:0"),
            "<p style=\"color:red;margin:0;\">x</p>"
        );
        assert_eq!(
            style("width:expression(alert(1));}color:blue;height:1px"),
            "<p style=\"height:1px;\">x</p>"
        );
        // `url (…)` is no function: nothing loads.
        assert_eq!(
            style("background:url (p.gif)"),
            "<p style=\"background:url (p.gif);\">x</p>"
        );
        // The rewritten value is still only an attribute, also for a dark page.
        let dirty = r#"<p style="color:#000;font-family:'&quot;><script>alert(1)</script>'">x</p>"#;
        let clean = sanitize_html(dirty);
        for html in [recolor_html(&clean).unwrap(), clean] {
            assert!(html.starts_with("<p style=\"color:#"), "{html}");
            assert!(html.ends_with("\">x</p>"), "{html}");
            assert_eq!(html.matches('"').count(), 2, "{html}");
        }
    }
}
