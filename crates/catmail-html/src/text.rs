//! Extracts plain text and preheader text from sanitized HTML for storage, snippets,
//! search, and agents. Lays out paragraphs, table cells, and list items while omitting
//! CSS-hidden elements (`display: none`).

use std::rc::Rc;

use html2text::RcDom;
use html2text::config;
use html2text::render::{TaggedLine, TextDecorator};

/// Virtual line width wider than any email line so lines do not wrap (`usize::MAX`
/// overflows inside `html2text`).
const WIDTH: usize = 1 << 20;

/// Converts sanitized HTML into plain text with `* ` / `1. ` lists, `> ` quotes, and
/// `text <url>` links (omitting URLs that match the link text, heading/emphasis markers,
/// and images). Returns an empty string if empty or unparseable.
pub fn text(html: &str) -> String {
    parse(html).map_or_else(String::new, |dom| shown(&dom).0)
}

/// Extracts [`text`] and any hidden leading preheader text in a single parse.
pub fn text_and_preheader(html: &str) -> (String, Option<String>) {
    let Some(dom) = parse(html) else {
        return (String::new(), None);
    };
    let (shown, styled) = shown(&dom);
    // Without `display` or `overflow` CSS, `html2text` hides no elements.
    if !styled
        || !["display", "overflow"]
            .iter()
            .any(|p| contains_ignoring_case(html, p))
    {
        return (shown, None);
    }
    let preheader = render(&dom, false)
        .ok()
        .and_then(|all| preheader(&all, &shown));
    (shown, preheader)
}

/// Finds text hidden before the first visible line of `shown` (a marketing preheader).
/// Strips invisible filler characters ([`visible`]) and unfilled template placeholders
/// (`*|MC_PREVIEW_TEXT|*`), returning `None` if empty.
fn preheader(all: &str, shown: &str) -> Option<String> {
    let lead = match shown.lines().map(str::trim).find(|line| !line.is_empty()) {
        Some(first) => {
            let mut lines = all.split_inclusive('\n').scan(0, |end, line| {
                *end += line.len();
                Some((*end - line.len(), line.trim_end()))
            });
            // Match the first line equal to or ending with `first` (when preheader text
            // is hidden inline).
            let end = lines.find_map(|(start, line)| {
                line.strip_suffix(first).map(|lead| start + lead.len())
            })?;
            // Layout changed too much between `all` and `shown` to isolate leading hidden
            // text.
            &all[..end]
        }
        None => all,
    };
    let lead = visible(lead);
    let words: Vec<&str> = lead
        .split_whitespace()
        .filter(|word| !(word.starts_with("*|") && word.ends_with("|*") && word.len() > 3))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// Strips invisible spacer characters (zero-width spaces, soft hyphens, direction marks)
/// often repeated after preheaders. Keeps zero-width joiners between visible characters
/// and variation selectors after visible characters so emoji sequences remain intact.
pub fn visible(s: &str) -> String {
    let shown = |c: char| !c.is_whitespace() && c != JOINER && !is_selector(c);
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if is_invisible(c) {
            continue;
        }
        let after_shown = out
            .chars()
            .next_back()
            .is_some_and(|p| shown(p) || is_selector(p));
        let keep = if is_selector(c) {
            after_shown
        } else if c == JOINER {
            after_shown && chars.clone().find(|&n| !is_invisible(n)).is_some_and(shown)
        } else {
            true
        };
        if keep {
            out.push(c);
        }
    }
    out
}

const JOINER: char = '\u{200D}';

fn is_selector(c: char) -> bool {
    matches!(c, '\u{FE00}'..='\u{FE0F}')
}

/// Returns `true` for zero-width and formatting characters that do not join emoji
/// ([`visible`]).
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'
            | '\u{200C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FEFF}'
            | '\u{FFA0}'
    )
}

/// Splits a web or email URL after its scheme (`https://`, `http://`, or `mailto:`,
/// case-insensitive).
pub fn split_address(s: &str) -> Option<(&'static str, &str)> {
    ["https://", "http://", "mailto:"]
        .into_iter()
        .find_map(|scheme| {
            s.get(..scheme.len())
                .filter(|prefix| prefix.eq_ignore_ascii_case(scheme))
                .map(|_| (scheme, &s[scheme.len()..]))
        })
}

fn contains_ignoring_case(haystack: &str, needle: &str) -> bool {
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

fn parse(html: &str) -> Option<RcDom> {
    config::plain().parse_html(html.as_bytes()).ok()
}

/// Renders `dom` with document CSS enabled, falling back to unstyled rendering if
/// `html2text` rejects the CSS.
fn shown(dom: &RcDom) -> (String, bool) {
    match render(dom, true) {
        Ok(text) => (text, true),
        Err(_) => (render(dom, false).unwrap_or_default(), false),
    }
}

/// Renders `dom` to plain text, optionally applying document CSS.
fn render(dom: &RcDom, doc_css: bool) -> Result<String, html2text::Error> {
    // Render table cells sequentially without ASCII borders.
    let mut config = config::with_decorator(Plain).raw_mode(true);
    if doc_css {
        config = config.use_doc_css();
    }
    let tree = config.dom_to_render_tree(dom)?;
    Ok(write_lines(&config.render_to_lines(tree, WIDTH)?))
}

/// Identity-compared link URL attached to text runs by `html2text`. Compares by pointer
/// so adjacent links to the same URL stay separate.
#[derive(Clone, Debug, Default)]
struct Link(Option<Rc<str>>);

impl PartialEq for Link {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        }
    }
}

impl Eq for Link {}

/// Plain-text `TextDecorator` that collects link annotations for [`write_lines`] instead
/// of emitting Markdown markers.
#[derive(Clone, Copy, Debug)]
struct Plain;

impl TextDecorator for Plain {
    type Annotation = Link;

    fn decorate_link_start(&mut self, url: &str) -> (String, Link) {
        // Skip internal `cid:` and fragment links.
        let shown = url
            .split_once(':')
            .is_some_and(|(scheme, _)| !scheme.eq_ignore_ascii_case("cid"));
        (String::new(), Link(shown.then(|| url.into())))
    }

    fn decorate_link_end(&mut self) -> String {
        String::new()
    }

    fn decorate_em_start(&self) -> (String, Link) {
        (String::new(), Link::default())
    }

    fn decorate_em_end(&self) -> String {
        String::new()
    }

    fn decorate_strong_start(&self) -> (String, Link) {
        (String::new(), Link::default())
    }

    fn decorate_strong_end(&self) -> String {
        String::new()
    }

    fn decorate_strikeout_start(&self) -> (String, Link) {
        (String::new(), Link::default())
    }

    fn decorate_strikeout_end(&self) -> String {
        String::new()
    }

    fn decorate_code_start(&self) -> (String, Link) {
        (String::new(), Link::default())
    }

    fn decorate_code_end(&self) -> String {
        String::new()
    }

    fn decorate_preformat_first(&self) -> Link {
        Link::default()
    }

    fn decorate_preformat_cont(&self) -> Link {
        Link::default()
    }

    /// Omit `alt` text so images do not clutter plain text.
    fn decorate_image(&mut self, _src: &str, _title: &str) -> (String, Link) {
        (String::new(), Link::default())
    }

    fn header_prefix(&self, _level: usize) -> String {
        String::new()
    }

    fn quote_prefix(&self) -> String {
        "> ".into()
    }

    fn unordered_item_prefix(&self) -> String {
        "* ".into()
    }

    fn ordered_item_prefix(&self, i: i64) -> String {
        format!("{i}. ")
    }

    fn make_subblock_decorator(&self) -> Self {
        Plain
    }

    fn decorate_superscript_start(&self) -> (String, Link) {
        (String::new(), Link::default())
    }

    fn decorate_superscript_end(&self) -> String {
        String::new()
    }

    /// Omit the trailing reference link list because URLs appear inline.
    fn finalise(&mut self, _urls: Vec<String>) -> Vec<TaggedLine<Link>> {
        Vec::new()
    }
}

/// Joins rendered lines and appends `<url>` after link text unless the text is empty or
/// already matches the URL.
fn write_lines(lines: &[TaggedLine<Vec<Link>>]) -> String {
    /// Active link URL and its byte range in `out`.
    type Open = (Rc<str>, usize, usize);
    fn close(out: &mut String, link: Option<Open>) {
        let Some((url, start, end)) = link else {
            return;
        };
        let text = out[start..end].trim();
        if !text.is_empty() && !same_address(text, &url) {
            let end = start + out[start..end].trim_end().len();
            out.insert_str(end, &format!(" <{url}>"));
        }
    }
    let mut out = String::new();
    let mut open: Option<Open> = None;
    for line in lines {
        for piece in line.tagged_strings() {
            let link = piece.tag.iter().rev().find_map(|link| link.0.as_ref());
            let same =
                matches!((&open, link), (Some((url, ..)), Some(link)) if Rc::ptr_eq(url, link));
            if !same {
                close(&mut out, open.take());
                open = link.map(|link| (link.clone(), out.len(), out.len()));
            }
            out.push_str(&piece.s);
            if let Some((_, _, end)) = &mut open {
                *end = out.len();
            }
        }
        out.push('\n');
    }
    close(&mut out, open);
    out
}

/// Returns `true` if `text` displays the same destination as `url` (ignoring scheme,
/// trailing `/`, `mailto:` query parameters, and host case while keeping path and query
/// case-sensitive).
fn same_address(text: &str, url: &str) -> bool {
    /// Returns `(host_or_email, path_query_fragment)`.
    fn bare(address: &str) -> (&str, &str) {
        let address = address.trim();
        let address = match split_address(address) {
            Some(("mailto:", rest)) => return (rest.split('?').next().unwrap_or_default(), ""),
            Some((_, rest)) => rest,
            None => address,
        };
        let address = address.trim_end_matches('/');
        address.split_at(address.find(['/', '?', '#']).unwrap_or(address.len()))
    }
    let ((host, rest), (url_host, url_rest)) = (bare(text), bare(url));
    host.eq_ignore_ascii_case(url_host) && rest == url_rest
}

/// Escapes `&`, `<`, `>`, and `"` for HTML text and attribute values.
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Converts plain-text lines into HTML `<p>` paragraphs, nesting leading `>` quote markers
/// (RFC 3676 §4.5) in `<blockquote{cite}>` elements. Uses `empty` for blank lines.
pub fn quoted_text_html(text: &str, cite: &str, empty: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for line in text.trim_end().lines() {
        let (level, line) = quote_depth(line);
        for _ in depth..level {
            out.push_str("<blockquote");
            out.push_str(cite);
            out.push('>');
        }
        for _ in level..depth {
            out.push_str("</blockquote>");
        }
        depth = level;
        if line.is_empty() {
            out.push_str(empty);
        } else {
            out.push_str("<p>");
            out.push_str(&escape(line));
            out.push_str("</p>");
        }
    }
    for _ in 0..depth {
        out.push_str("</blockquote>");
    }
    out
}

/// Maximum nested `<blockquote>` depth to prevent pathological `>` runs from creating
/// thousands of elements.
const MAX_QUOTE_DEPTH: usize = 32;

/// Counts up to [`MAX_QUOTE_DEPTH`] leading `>` markers (with optional trailing space)
/// and returns `(depth, remainder)`.
fn quote_depth(mut line: &str) -> (usize, &str) {
    let mut depth = 0;
    while depth < MAX_QUOTE_DEPTH
        && let Some(rest) = line.strip_prefix('>')
    {
        depth += 1;
        line = rest.strip_prefix(' ').unwrap_or(rest);
    }
    (depth, line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sanitize_html;

    fn shown(html: &str) -> String {
        text(&sanitize_html(html))
    }

    #[test]
    fn quotes_nest_only_so_deep() {
        let html = quoted_text_html(&format!("{} a", ">".repeat(1000)), "", "");
        assert_eq!(html.matches("<blockquote>").count(), MAX_QUOTE_DEPTH);
        assert_eq!(html.matches("</blockquote>").count(), MAX_QUOTE_DEPTH);
        assert!(html.contains(&format!(
            "<p>{} a</p>",
            "&gt;".repeat(1000 - MAX_QUOTE_DEPTH)
        )));
    }

    #[test]
    fn quoted_lines_nest_as_deep_as_they_are_quoted() {
        let text = "Hi <you>\n\n> first\n>> older\n> > also older\n> last\nbye\n";
        assert_eq!(
            quoted_text_html(text, "", "<p></p>"),
            "<p>Hi &lt;you&gt;</p><p></p><blockquote><p>first</p><blockquote>\
             <p>older</p><p>also older</p></blockquote><p>last</p></blockquote><p>bye</p>"
        );
        assert_eq!(
            quoted_text_html(">> deep", r#" type="cite""#, ""),
            r#"<blockquote type="cite"><blockquote type="cite"><p>deep</p></blockquote></blockquote>"#
        );
    }

    #[test]
    fn leaves_out_what_style_sheets_and_attributes_hide() {
        let html = "<html><head><title>Receipt</title>\
            <style type=\"text/css\">.pre { display: none !important } p { color: red }</style>\
            </head><body>\
            <div style=\"display:none;max-height:0;overflow:hidden\">Inline &zwnj;&#847;</div>\
            <span class=\"pre\">*|MC_PREVIEW_TEXT|*</span>\
            <p>Your order</p>\
            <style media=\"print\">.screen { display: none }</style>\
            <p class=\"screen\">ships today</p></body></html>";
        assert_eq!(shown(html), "Your order\n\nships today\n");
    }

    #[test]
    fn lays_out_blocks_lists_tables_and_quotes() {
        let html = "<h1>Invoice</h1>\
            <table><tr><td>Item</td><td>$5</td></tr></table>\
            <ul><li>one</li><li>two</li></ul><ol><li>first</li></ol>\
            <div>a</div><div>b<br>c</div>\
            <p><img src=\"cid:logo\" alt=\"Logo\"><b>bold</b> <em>em</em> x<sup>2</sup></p>\
            <blockquote type=\"cite\">quoted<blockquote>again</blockquote></blockquote>";
        assert_eq!(
            shown(html),
            "Invoice\n\nItem\n$5\n* one\n* two\n1. first\na\nb\nc\n\nbold em x²\n\n\
             > quoted\n> \n> > again\n"
        );
    }

    #[test]
    fn writes_a_link_address_after_its_text() {
        let html = "<p>Read <a href=\"https://example.com/a?b=c\">the post</a>.</p>\
            <p><a href=\"https://example.com/x/\">example.com/x</a></p>\
            <p><a href=\"mailto:me@example.com?subject=Hi\">me@example.com</a></p>\
            <p><a href=\"https://example.com/img\"><img src=\"cid:i\" alt=\"Shop\"></a></p>\
            <p><a href=\"cid:part\">part</a></p>\
            <a href=\"https://example.com/b\"><div>Block</div><div>link</div></a>";
        assert_eq!(
            shown(html),
            "Read the post <https://example.com/a?b=c>.\n\nexample.com/x\n\nme@example.com\n\n\
             \npart\n\nBlock\nlink <https://example.com/b>\n"
        );
    }

    #[test]
    fn link_text_is_its_address_only_with_the_same_path_and_query() {
        assert!(same_address("Example.com/a", "https://example.com/a/"));
        assert!(same_address("Me@Example.com", "mailto:me@example.com"));
        assert!(!same_address(
            "https://example.com/reset?token=abc",
            "https://example.com/reset?token=ABC"
        ));
        assert!(!same_address("example.com/A", "https://example.com/a"));
    }

    #[test]
    fn lays_out_tables_with_any_span() {
        for span in ["18446744073709551615", "4294967295", "0", "x"] {
            let html = format!(
                "<table><tr><td colspan=\"{span}\">a</td><td>b</td></tr>\
                 <tr><td rowspan=\"{span}\">c</td></tr></table>"
            );
            assert_eq!(shown(&html), "a\nb\nc\n", "{span}");
        }
    }

    #[test]
    fn visible_keeps_what_joins_emoji() {
        assert_eq!(visible("plain"), "plain");
        assert_eq!(visible("a\u{200c}\u{34f}b\u{ad}c\u{feff}"), "abc");
        // Lone joiners and selectors act as filler and are stripped.
        assert_eq!(visible("x \u{200d} \u{200d}\u{fe0f} \u{200d}y"), "x   y");
        // Valid ZWJ and variation-selector emoji sequences stay intact.
        for emoji in [
            "\u{1f469}\u{200d}\u{1f4bb}",
            "\u{2764}\u{fe0f}",
            "\u{1f3f3}\u{fe0f}\u{200d}\u{1f308}",
        ] {
            assert_eq!(visible(&format!("{emoji}\u{200c}")), emoji);
        }
    }

    #[test]
    fn preheader_is_what_is_hidden_in_front() {
        let html = sanitize_html(
            "<style>.p{display:none}</style>\
             <div class=\"p\">Up to 50% off this week</div>\
             <div style=\"display:none\">&zwnj;&#847; &zwnj;&#847; &#8203;</div>\
             <p>Dear reader,</p><p>Our sale</p>",
        );
        let (text, preheader) = text_and_preheader(&html);
        assert_eq!(text, "Dear reader,\n\nOur sale\n");
        assert_eq!(preheader.as_deref(), Some("Up to 50% off this week"));

        // Preheader hidden inline on the same line as the first visible text.
        let html = sanitize_html(
            "<span style=\"display:none\">Preview text</span>Hello world\
             <p>Body</p><p>Hello world</p>",
        );
        let (text, preheader) = text_and_preheader(&html);
        assert_eq!(text, "Hello world\n\nBody\n\nHello world\n");
        assert_eq!(preheader.as_deref(), Some("Preview text"));

        // Unfilled template variables are ignored.
        let html =
            sanitize_html("<span style=\"display:none\">*|MC_PREVIEW_TEXT|*</span><p>Hi</p>");
        assert_eq!(text_and_preheader(&html).1, None);
    }

    #[test]
    fn no_preheader_without_hidden_text_in_front() {
        for html in [
            "<p>Hello</p><p>there</p>",
            // Hidden text later in the body is not a preheader.
            "<p>Hello</p><p style=\"display:none\">hidden</p><p>there</p>",
            // Invisible filler characters alone do not form a preheader.
            "<div style=\"display:none\">&zwnj;&#847;&shy;</div><p>Hello</p>",
        ] {
            let (text, preheader) = text_and_preheader(&sanitize_html(html));
            assert!(text.starts_with("Hello"), "{html}");
            assert_eq!(preheader, None, "{html}");
        }
        // When nothing is visible, the hidden text is the entire preheader.
        let (text, preheader) =
            text_and_preheader(&sanitize_html("<div style=\"display:none\">Preview</div>"));
        assert_eq!((text.as_str(), preheader.as_deref()), ("", Some("Preview")));
    }
}
