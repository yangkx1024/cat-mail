//! Folds the quoted history at the end of a reply into a native `<details>`.
//!
//! The reader asks for this on replies only, after sanitizing. What is folded runs from a
//! point in the page, the attribution line as a rule, to the end of the outermost quote the
//! message ends with. Nothing is folded when the message shows no text before that point
//! (a forward), shows text after the quote (replies written between the quoted lines), or
//! when the line before the quote can't be told from the reply itself: a fold that is
//! missed makes a page longer, a wrong one hides what was written.

use std::borrow::Cow;
use std::cell::RefCell;

use html5ever::LocalName;
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{Tag, TagKind, Token, TokenSink, TokenSinkResult};

use crate::sanitize::without_sheet;
use crate::text::{escape, has_visible, text, visible};
use crate::tokens;

/// Labels shown in the fold summary; `show` while closed and `hide` while expanded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuoteLabels<'a> {
    pub show: &'a str,
    pub hide: &'a str,
}

/// Longest attribution line, in characters. Gmail's, with a long name and address, stays
/// well under it; a paragraph of the reply doesn't.
const MAX_ATTRIBUTION: usize = 200;

/// Classes mail clients put on the attribution line itself (Gmail, Thunderbird), which is
/// then taken as one whatever language it is in.
const ATTRIBUTION_CLASSES: [&str; 2] = ["gmail_attr", "moz-cite-prefix"];

/// Elements nested deeper than this are not looked at, so that walking the outline can't
/// run out of stack on a message made to.
const MAX_DEPTH: usize = 256;

/// Elements the serializer writes no end tag for.
const VOID: [&str; 18] = [
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input",
    "keygen", "link", "meta", "param", "source", "track", "wbr",
];

/// Elements whose text the serializer writes as it is.
const RAW_TEXT: [&str; 8] = [
    "style",
    "script",
    "xmp",
    "iframe",
    "noembed",
    "noframes",
    "noscript",
    "plaintext",
];

/// Elements that start a line of their own.
const BLOCKS: [&str; 30] = [
    "address",
    "article",
    "aside",
    "blockquote",
    "center",
    "dd",
    "div",
    "dl",
    "dt",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "li",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "tbody",
    "td",
    "th",
    "thead",
    "tr",
    "ul",
];

enum Kind {
    /// `marked`: a class of the element says it is an attribution line.
    Element {
        name: LocalName,
        marked: bool,
    },
    Text(StrTendril),
}

/// An element or a run of text, and the bytes of the page it was read from.
struct Node {
    start: usize,
    end: usize,
    kind: Kind,
    children: Vec<usize>,
}

/// The elements and text of sanitized HTML, each with its place in the string.
///
/// The tokenizer reports no positions, so every token is written back the way the
/// sanitizer's serializer writes it and matched against the string where the last one
/// ended. HTML that doesn't read back as itself (not from the sanitizer, or a serializer
/// that changed) gives no outline, and so no fold, rather than a fold in the wrong place.
struct Outline {
    /// Node 0 stands for the page and holds the top-level nodes.
    nodes: Vec<Node>,
    /// The elements still open, outermost first, starting with node 0.
    open: Vec<usize>,
    at: usize,
    lost: bool,
}

impl Outline {
    fn read(html: &str) -> Option<Self> {
        let page = Node {
            start: 0,
            end: html.len(),
            kind: Kind::Element {
                name: LocalName::from(""),
                marked: false,
            },
            children: Vec::new(),
        };
        let reader = Reader {
            html,
            outline: RefCell::new(Outline {
                nodes: vec![page],
                open: vec![0],
                at: 0,
                lost: false,
            }),
        };
        let outline = tokens::tokenize(html, reader).outline.into_inner();
        (!outline.lost && outline.open.len() == 1 && outline.at == html.len()).then_some(outline)
    }

    fn innermost(&self) -> usize {
        self.open.last().copied().unwrap_or_default()
    }

    /// The element's name; text has none.
    fn name(&self, id: usize) -> Option<&str> {
        match &self.nodes[id].kind {
            Kind::Element { name, .. } => Some(&**name),
            Kind::Text(_) => None,
        }
    }

    /// Moves past the pieces of `written` if the page continues with them, one after the
    /// other, returning where they are.
    fn take(&mut self, html: &str, written: &[&str]) -> Option<(usize, usize)> {
        let start = self.at;
        for piece in written {
            if self.lost || !html[self.at..].starts_with(piece) {
                self.lost = true;
                return None;
            }
            self.at += piece.len();
        }
        Some((start, self.at))
    }

    fn add(&mut self, kind: Kind, (start, end): (usize, usize)) -> usize {
        let id = self.nodes.len();
        self.nodes.push(Node {
            start,
            end,
            kind,
            children: Vec::new(),
        });
        let parent = self.innermost();
        self.nodes[parent].children.push(id);
        id
    }

    fn start_tag(&mut self, html: &str, tag: &Tag) {
        let name = &*tag.name;
        // Inside `<svg>` and `<math>` the tokenizer and the serializer follow other rules.
        if matches!(name, "svg" | "math") || tag.self_closing || self.open.len() > MAX_DEPTH {
            self.lost = true;
        }
        let start = self.at;
        let mut marked = false;
        self.take(html, &["<", name]);
        for attribute in &tag.attrs {
            let (local, value) = (&*attribute.name.local, &*attribute.value);
            if local == "class" {
                marked = value
                    .split_whitespace()
                    .any(|class| ATTRIBUTION_CLASSES.contains(&class));
            }
            self.take(html, &[" ", local, "=\"", &serialized(value, true), "\""]);
        }
        let Some((_, end)) = self.take(html, &[">"]) else {
            return;
        };
        let kind = Kind::Element {
            name: tag.name.clone(),
            marked,
        };
        let id = self.add(kind, (start, end));
        if !VOID.contains(&name) {
            self.open.push(id);
        }
    }

    fn end_tag(&mut self, html: &str, name: &str) {
        let id = self.innermost();
        if id == 0 || self.name(id) != Some(name) {
            self.lost = true;
        }
        if let Some((_, end)) = self.take(html, &["</", name, ">"]) {
            self.nodes[id].end = end;
            self.open.pop();
        }
    }

    fn text(&mut self, html: &str, text: StrTendril) {
        let parent = self.innermost();
        let raw = self
            .name(parent)
            .is_some_and(|name| RAW_TEXT.contains(&name));
        let written = if raw {
            Cow::Borrowed(&*text)
        } else {
            serialized(&text, false)
        };
        let Some((start, end)) = self.take(html, &[&written]) else {
            return;
        };
        // The tokenizer hands over one run of text in pieces.
        if let Some(&last) = self.nodes[parent].children.last() {
            let node = &mut self.nodes[last];
            if node.end == start
                && let Kind::Text(run) = &mut node.kind
            {
                run.push_tendril(&text);
                node.end = end;
                return;
            }
        }
        self.add(Kind::Text(text), (start, end));
    }

    /// Whether the node has text a reader would see. Images don't count: a tracking pixel
    /// after the quote is not a reply written below it.
    fn shows(&self, id: usize) -> bool {
        match &self.nodes[id].kind {
            Kind::Text(text) => has_visible(text),
            Kind::Element { name, .. } => {
                !matches!(&**name, "style" | "title")
                    && self.nodes[id]
                        .children
                        .iter()
                        .any(|&child| self.shows(child))
            }
        }
    }

    /// The outermost quote the message ends with, as the elements it is in (outermost
    /// first, none when it is in the page itself) and its place among the children of the
    /// innermost: nothing shown follows it, at any level.
    fn trailing_quote(&self) -> Option<(Vec<usize>, usize)> {
        let mut within = Vec::new();
        loop {
            let at = within.last().copied().unwrap_or(0);
            let children = &self.nodes[at].children;
            let last = children.iter().rposition(|&id| self.shows(id))?;
            match self.name(children[last]) {
                Some("blockquote") => return Some((within, last)),
                // A click inside a link opens the link; the fold could never be opened.
                Some("a") | None => return None,
                Some(_) => within.push(children[last]),
            }
        }
    }

    /// The start and end tags of an element that has children, as they are in `html`.
    fn tags<'a>(&self, html: &'a str, id: usize) -> (&'a str, &'a str) {
        let node = &self.nodes[id];
        match (node.children.first(), node.children.last()) {
            (Some(&first), Some(&last)) => (
                &html[node.start..self.nodes[first].start],
                &html[self.nodes[last].end..node.end],
            ),
            _ => ("", ""),
        }
    }

    /// The node's text as a reader sees it laid out: a `<br>` and the edges of a block
    /// start a new line. So does a line break in the text itself: it shows wherever
    /// `white-space` keeps it (`<pre>`, a style attribute, a style sheet), which can't all
    /// be told from here.
    fn lines(&self, id: usize, out: &mut String) {
        match &self.nodes[id].kind {
            Kind::Text(text) => out.extend(text.chars().map(|c| match c {
                '\n' => '\n',
                c if c.is_whitespace() => ' ',
                c => c,
            })),
            Kind::Element { name, .. } => {
                let name = &**name;
                if matches!(name, "style" | "title") {
                    return;
                }
                let block = BLOCKS.contains(&name);
                if block || name == "br" {
                    out.push('\n');
                }
                for &child in &self.nodes[id].children {
                    self.lines(child, out);
                }
                if block {
                    out.push('\n');
                }
            }
        }
    }

    /// The text of nodes that follow one another, laid out as `lines` does.
    fn line(&self, ids: &[usize]) -> String {
        let mut out = String::new();
        for &id in ids {
            self.lines(id, &mut out);
        }
        out
    }

    /// Whether the node is laid out on lines of its own (the page is).
    fn is_block(&self, id: usize) -> bool {
        id == 0 || self.name(id).is_some_and(|name| BLOCKS.contains(&name))
    }

    /// The line right above the quote, the child of `parent` at `quote`, among the nodes
    /// beside it: the node it starts at, its text, and whether the client that wrote it
    /// marked it as the attribution.
    ///
    /// A block is a line by itself. Text and inline elements are one from the last line
    /// break on, and only when one is there: what follows the reply on its own line
    /// ("my decision is <b>not yet:</b>") is part of the reply.
    fn line_above(&self, parent: usize, quote: usize) -> Option<(usize, String, bool)> {
        let before = &self.nodes[parent].children[..quote];
        let last = before.iter().rposition(|&id| self.shows(id))?;
        let (first, marked) = if self.is_block(before[last]) {
            let kind = &self.nodes[before[last]].kind;
            (last, matches!(kind, Kind::Element { marked: true, .. }))
        } else {
            let breaks = |&id: &usize| self.is_block(id) || self.name(id) == Some("br");
            let first = before[..last]
                .iter()
                .rposition(breaks)
                .map_or(0, |at| at + 1);
            if first == 0 && !self.is_block(parent) {
                return None;
            }
            (first, false)
        };
        Some((before[first], self.line(&before[first..=last]), marked))
    }

    /// The bytes to fold, if the message ends with a quote that is safe to: from the line
    /// that introduces the quote ("On … wrote:") to the quote's end.
    fn fold(&self) -> Option<(usize, usize)> {
        self.fold_within().map(|(_, from, to)| (from, to))
    }

    /// What [`fold`](Self::fold) gives, and the elements those bytes are in, outermost
    /// first.
    fn fold_within(&self) -> Option<(Vec<usize>, usize, usize)> {
        let (within, index) = self.trailing_quote()?;
        let parent = within.last().copied().unwrap_or(0);
        let quote = self.nodes[parent].children[index];
        let first = match self.line_above(parent, index) {
            Some((first, line, marked)) if is_attribution(&line, marked) => first,
            // Apple Mail writes the line inside the quote.
            _ => {
                let inside = &self.nodes[quote].children;
                let line = inside.iter().copied().find(|&id| self.shows(id))?;
                is_attribution(&self.line(&[line]), false).then_some(quote)?
            }
        };
        Some((within, self.nodes[first].start, self.nodes[quote].end))
    }
}

struct Reader<'a> {
    html: &'a str,
    outline: RefCell<Outline>,
}

impl TokenSink for Reader<'_> {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut outline = self.outline.borrow_mut();
        match token {
            Token::TagToken(tag) if tag.kind == TagKind::StartTag => {
                outline.start_tag(self.html, &tag);
                return tokens::after_start_tag(&tag.name);
            }
            Token::TagToken(tag) => outline.end_tag(self.html, &tag.name),
            Token::CharacterTokens(text) => outline.text(self.html, text),
            Token::ParseError(_) | Token::EOFToken => {}
            // The sanitizer writes no comments, doctypes or NULs.
            _ => outline.lost = true,
        }
        TokenSinkResult::Continue
    }
}

/// Writes text, or an attribute's value, as the sanitizer's serializer does.
fn serialized(text: &str, attribute: bool) -> Cow<'_, str> {
    if !text.contains(['&', '<', '>', '"', '\u{a0}']) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '"' if attribute => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// Whether `text` is the line that introduces a quote ("On … wrote:"): one short line
/// that ends in a colon and names when or who, by a digit (a date) or an `@` (an
/// address). Attribution lines do in every language mail clients write them in; a
/// sentence of the reply that leads into the quote ("my decision is not yet:") has the
/// colon but neither of those. `marked`: the client said the line is one, which is enough.
fn is_attribution(text: &str, marked: bool) -> bool {
    let line = visible(text);
    let line = line.trim();
    let names = || line.contains(|c: char| c.is_numeric() || c == '@');
    !line.is_empty()
        && !line.contains('\n')
        && line.chars().count() <= MAX_ATTRIBUTION
        && (marked || (line.ends_with([':', '：']) && names()))
}

/// Style sheet rules for a page that shows a fold: the fold stays a block whatever the
/// message's own rules say, and its summary shows the one label that fits its state.
pub const QUOTE_FOLD_STYLE: &str = "details.catmail-quote-fold { display: block !important; } \
     details.catmail-quote-fold > summary .catmail-quote-hide { display: none !important; } \
     details.catmail-quote-fold[open] > summary .catmail-quote-show { display: none !important; } \
     details.catmail-quote-fold[open] > summary .catmail-quote-hide { display: inline !important; }";

/// The start of a fold; a page that shows it needs [`QUOTE_FOLD_STYLE`].
fn opening(labels: QuoteLabels<'_>) -> String {
    format!(
        "<details class=\"catmail-quote-fold\"><summary>\
         <span class=\"catmail-quote-show\">{}</span>\
         <span class=\"catmail-quote-hide\">{}</span></summary>",
        escape(labels.show),
        escape(labels.hide)
    )
}

/// Wraps the quote a reply ends with, from its attribution line on, in a closed
/// `<details>` with `labels` in its summary.
///
/// `html` is sanitized HTML. `None` when it doesn't end with a quote, or when folding
/// might hide part of the reply (see the module's description). The quote preview in the
/// composer doesn't use this.
pub fn fold_trailing_quote(html: &str, labels: QuoteLabels<'_>) -> Option<String> {
    let (from, to) = Outline::read(html)
        .and_then(|outline| outline.fold())
        // Nothing shown before the quote is a forward, not a reply. `text` leaves out what
        // a style attribute or the style sheet hides, such as a preview line.
        .filter(|&(from, _)| has_visible(&text(&html[..from])))?;
    Some(format!(
        "{}{}{}</details>{}",
        &html[..from],
        opening(labels),
        &html[from..to],
        &html[to..]
    ))
}

/// Splits sanitized `html` into what was written and the quote it ends with, from the
/// quote's attribution line on: `(written, quote)`. Both are sanitized HTML and show what
/// they showed in `html`: each has the style sheet, whose rules may hide or lay out
/// either, and the quote is inside copies of the elements it was in (a client's wrapper
/// with its class, direction and colors).
///
/// `None` when `html` doesn't end with a quote that has an attribution line (see the
/// module's description), or when an image follows the quote: a fold leaves it where it
/// is, a split would move it above the quote. Unlike a fold, a quote with nothing written
/// above it is split off too: nothing is hidden by keeping it apart. What is written is
/// then empty, not the elements that held the quote.
pub fn split_trailing_quote(html: &str) -> Option<(String, String)> {
    let outline = Outline::read(html)?;
    let (within, from, to) = outline.fold_within()?;
    let sheet = &html[..html.len() - without_sheet(html).len()];
    if from < sheet.len() || html[to..].contains("<img") {
        return None;
    }
    let mut written = [&html[..from], &html[to..]].concat();
    // Text the sheet or a style attribute hides is still something written, and kept.
    let outside = |node: &Node| node.start >= sheet.len() && (node.end <= from || node.start >= to);
    let wrote = outline
        .nodes
        .iter()
        .any(|node| matches!(&node.kind, Kind::Text(text) if has_visible(text)) && outside(node));
    if !wrote && !written.contains("<img") {
        written.clear();
    }
    let tags: Vec<_> = within.iter().map(|&id| outline.tags(html, id)).collect();
    let mut quote = String::from(sheet);
    quote.extend(tags.iter().map(|(start, _)| *start));
    quote.push_str(&html[from..to]);
    quote.extend(tags.iter().rev().map(|(_, end)| *end));
    Some((written, quote))
}

/// Renders a plain-text body as preformatted HTML. With `labels`, the `>` lines it ends
/// with are folded like [`fold_trailing_quote`] folds a quote, from their attribution
/// line on.
pub fn plain_text_html(text: &str, labels: Option<QuoteLabels<'_>>) -> String {
    const PRE: &str = "<pre style=\"white-space: pre-wrap; font-family: inherit; margin: 0\">";
    match labels.and_then(|labels| Some((labels, plain_fold(text)?))) {
        Some((labels, from)) => format!(
            "{PRE}{}</pre>{}{PRE}{}</pre></details>",
            escape(text[..from].trim_end()),
            opening(labels),
            escape(&text[from..])
        ),
        None => format!("{PRE}{}</pre>", escape(text)),
    }
}

/// Where the attribution line of the quote that ends `text` starts.
///
/// The line has to stand apart from the reply, after a blank line: one that follows the
/// reply directly, or the second half of one that was wrapped, can't be told from the
/// reply's own last line.
fn plain_fold(text: &str) -> Option<usize> {
    let mut lines = Vec::new();
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        lines.push((at, line.trim()));
        at += line.len();
    }
    let quoted = |line: &str| line.starts_with('>');
    let above = lines
        .iter()
        .rposition(|(_, line)| !line.is_empty() && !quoted(line))?;
    let (from, line) = lines[above];
    let ends_quoted = lines[above + 1..].iter().any(|(_, line)| quoted(line));
    let apart = above > 0 && lines[above - 1].1.is_empty();
    let replies = lines[..above].iter().any(|(_, line)| has_visible(line));
    (ends_quoted && is_attribution(line, false) && apart && replies).then_some(from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sanitize_html;

    const LABELS: QuoteLabels<'static> = QuoteLabels {
        show: "Show quoted text",
        hide: "Hide quoted text",
    };

    /// What folding sanitized `raw` hides, and what the page ends with after it; `None`
    /// when nothing is folded.
    fn folded(raw: &str) -> Option<(String, String)> {
        let html = sanitize_html(raw);
        let out = fold_trailing_quote(&html, LABELS)?;
        let (before, rest) = out
            .split_once("<details class=\"catmail-quote-fold\">")
            .unwrap();
        let (_, rest) = rest.split_once("</summary>").unwrap();
        let (hidden, after) = rest.rsplit_once("</details>").unwrap();
        assert_eq!(
            format!("{before}{hidden}{after}"),
            html,
            "only tags are added"
        );
        Some((hidden.to_owned(), after.to_owned()))
    }

    fn hidden(raw: &str) -> Option<String> {
        folded(raw).map(|(hidden, _)| hidden)
    }

    #[test]
    fn folds_the_quote_of_our_own_reply_from_its_attribution() {
        let raw = r#"<style>p{color:red}</style><div class="catmail-text"><p>Thanks!</p></div><br>
            <div class="catmail-quote"><div>On 2026-11-02 09:30, A &lt;a@example.com&gt; wrote:</div><blockquote type="cite"><p>Old</p><blockquote><p>Older</p></blockquote></blockquote></div>"#;
        let html = sanitize_html(raw);
        let out = fold_trailing_quote(&html, LABELS).unwrap();
        assert_eq!(out.matches("<details").count(), 1, "{out}");
        assert!(
            out.contains(
                "<details class=\"catmail-quote-fold\"><summary>\
                 <span class=\"catmail-quote-show\">Show quoted text</span>\
                 <span class=\"catmail-quote-hide\">Hide quoted text</span></summary>\
                 <div>On 2026-11-02"
            ),
            "{out}"
        );
        assert!(
            out.ends_with("<p>Older</p></blockquote></blockquote></details></div>"),
            "{out}"
        );
    }

    #[test]
    fn a_quote_is_split_off_with_its_attribution_and_the_style_sheet() {
        let html = sanitize_html(
            r#"<style>td{color:red}</style><div>Reply</div><br><div class="gmail_quote"><div class="gmail_attr">On Mon, Nov 2, 2026 A wrote:<br></div><blockquote><table><tr><td>Old</td></tr></table></blockquote></div><br>"#,
        );
        let (written, quote) = split_trailing_quote(&html).unwrap();
        let sheet = &html[..html.find("<div>").unwrap()];
        assert!(sheet.starts_with("<style>") && sheet.ends_with("</style>"));
        assert_eq!(
            written,
            format!(r#"{sheet}<div>Reply</div><br><div class="gmail_quote"></div><br>"#)
        );
        // The quote keeps the element it was in, which the sheet or the client may style.
        assert_eq!(
            quote,
            format!(
                r#"{sheet}<div class="gmail_quote"><div class="gmail_attr">On Mon, Nov 2, 2026 A wrote:<br></div><blockquote><table><tbody><tr><td>Old</td></tr></tbody></table></blockquote></div>"#
            )
        );

        // Nothing written yet above it: still a quote.
        let unanswered =
            sanitize_html("<div>On 2026-11-02, A wrote:</div><blockquote>Old</blockquote>");
        let (written, quote) = split_trailing_quote(&unanswered).unwrap();
        assert_eq!(written, "");
        assert_eq!(quote, unanswered);
        // What held the quote, and shows nothing, isn't something written.
        let wrapped = sanitize_html(
            r#"<div dir="ltr"><br></div><div class="gmail_quote"><div class="gmail_attr">On Mon, Nov 2, 2026 A wrote:</div><blockquote>Old</blockquote></div>"#,
        );
        assert_eq!(split_trailing_quote(&wrapped).unwrap().0, "");
        // An image is.
        let image = sanitize_html(
            r#"<img src="cid:a"><div>On 2026-11-02, A wrote:</div><blockquote>Old</blockquote>"#,
        );
        assert_eq!(
            split_trailing_quote(&image).unwrap().0,
            r#"<img src="cid:a">"#
        );

        // What the sheet hides above the quote stays hidden.
        let hidden = sanitize_html(
            r#"<style>.h{display:none}</style><div class="h">Private</div><div>Reply</div><div>On 2026-11-02, A wrote:</div><blockquote>Old</blockquote>"#,
        );
        let (written, _) = split_trailing_quote(&hidden).unwrap();
        assert_eq!(text(&written).trim(), "Reply");
        // And is kept when it is all there is: it isn't an empty body.
        let only_hidden = sanitize_html(
            r#"<style>.h{display:none}</style><div class="h">Private</div><div>On 2026-11-02, A wrote:</div><blockquote>Old</blockquote>"#,
        );
        let (written, _) = split_trailing_quote(&only_hidden).unwrap();
        assert!(written.contains("Private"), "{written}");
        assert_eq!(text(&written).trim(), "");

        // An image below the quote would end up above it.
        let image_below = sanitize_html(
            r#"<p>Reply</p><div>On 2026-11-02, A wrote:</div><blockquote>Old</blockquote><img src="cid:diagram">"#,
        );
        assert_eq!(split_trailing_quote(&image_below), None);

        // No attribution line: what ends the message may be the writer's own quotation.
        let own = sanitize_html("<p>As they say</p><blockquote>Less is more</blockquote>");
        assert_eq!(split_trailing_quote(&own), None);
    }

    #[test]
    fn folds_what_mail_clients_write() {
        // Gmail, in English and in Chinese.
        let gmail = |attribution: &str| {
            format!(
                r#"<div dir="ltr">Reply</div><br><div class="gmail_quote gmail_quote_container"><div dir="ltr" class="gmail_attr">{attribution}<br></div><blockquote class="gmail_quote" style="margin:0 0 0 .8ex">Old</blockquote></div>"#
            )
        };
        for attribution in [
            r#"On Mon, Nov 2, 2026 at 9:30 AM A &lt;<a href="mailto:a@b.c">a@b.c</a>&gt; wrote:"#,
            "张三 &lt;a@b.c&gt; 于2026年11月2日周一 09:30写道：",
            // Marked as the attribution, so taken as one without the colon.
            "A &lt;a@b.c&gt; schrieb am Mo., 2. Nov. 2026 um 09:30 Uhr",
        ] {
            let part = hidden(&gmail(attribution)).unwrap();
            assert!(
                part.starts_with(r#"<div dir="ltr" class="gmail_attr">"#),
                "{part}"
            );
            assert!(part.ends_with("Old</blockquote>"), "{part}");
        }
        // Thunderbird.
        let part = hidden(
            r#"<p>Reply</p><div class="moz-cite-prefix">Am 02.11.26 um 09:30 schrieb A:<br></div><blockquote type="cite"><p>Old</p></blockquote>"#,
        )
        .unwrap();
        assert!(
            part.starts_with(r#"<div class="moz-cite-prefix">"#),
            "{part}"
        );
        // ProtonMail: the line is text beside the quote, not an element.
        let part = hidden(
            r#"<div>Reply</div><div class="protonmail_quote">On Monday, November 2nd, 2026 at 09:30, A &lt;a@b.c&gt; wrote:<br><blockquote class="protonmail_quote" type="cite">Old</blockquote></div>"#,
        )
        .unwrap();
        assert!(part.starts_with("On Monday,"), "{part}");
        // Apple Mail: the line is inside the quote, so the quote is folded whole.
        let part = hidden(
            r#"<div>Reply</div><div><br><blockquote type="cite"><div>On Nov 2, 2026, at 09:30, A &lt;a@b.c&gt; wrote:</div><br><div>Old</div></blockquote></div>"#,
        )
        .unwrap();
        assert!(part.starts_with("<blockquote"), "{part}");
    }

    #[test]
    fn what_shows_no_text_after_the_quote_stays_after_the_fold() {
        let (hidden, after) = folded(
            r#"<p>Reply</p><div>On 2026-11-02, A wrote:</div><blockquote>Old</blockquote><br><div><img src="https://x/pixel.gif"></div>"#,
        )
        .unwrap();
        assert!(hidden.ends_with("Old</blockquote>"), "{hidden}");
        assert!(after.starts_with("<br><div><img"), "{after}");
    }

    #[test]
    fn text_before_the_attribution_reads_back_as_it_was_written() {
        // Entities, a no-break space and quotes in an attribute all have to match the
        // serializer's spelling for the places to be right.
        let hidden = hidden(
            "<p title='a \"b\" <c>'>Tom &amp; Jerry&nbsp;&lt;3 \"x\" > y</p>\
             <pre>\n\ncode</pre><div>On 2026-11-02, A wrote:</div><blockquote>Old</blockquote>",
        );
        assert_eq!(
            hidden.as_deref(),
            Some("<div>On 2026-11-02, A wrote:</div><blockquote>Old</blockquote>")
        );
    }

    #[test]
    fn a_reply_in_the_same_element_as_the_attribution_is_not_folded() {
        assert_eq!(
            hidden(
                "<p>Intro</p><div>My long reply here.<br><br>On 2026-11-02, A wrote:<br></div>\
                 <blockquote><p>Old</p></blockquote>"
            ),
            None
        );
        assert_eq!(
            hidden(
                "<p>Intro</p><div><p>My long reply here.</p><p>On 2026-11-02, A wrote:</p></div>\
                 <blockquote><p>Old</p></blockquote>"
            ),
            None
        );
    }

    #[test]
    fn an_attribution_in_pieces_is_folded_from_where_it_starts() {
        // Links and all.
        let part = hidden(
            r#"<div>Reply</div><div>On Nov 2, <a href="mailto:a@b.c">A</a> wrote:<br><blockquote>Old</blockquote></div>"#,
        )
        .unwrap();
        assert!(part.starts_with("On Nov 2, <a"), "{part}");
        let part =
            hidden("<div>Reply<br>On Nov 2, <b>A</b> wrote:<br><blockquote>Old</blockquote></div>")
                .unwrap();
        assert!(part.starts_with("On Nov 2, <b>"), "{part}");
    }

    #[test]
    fn a_line_break_in_the_text_itself_ends_a_line() {
        assert_eq!(
            hidden(
                "<p>Intro</p><pre>Do not ship.\nOn Nov 2, A wrote:</pre><blockquote>Old</blockquote>"
            ),
            None
        );
        assert_eq!(
            hidden(
                "<p>Intro</p><div style=\"white-space:pre-wrap\">Do not ship.\nOn Nov 2, A wrote:</div>\
                 <blockquote>Old</blockquote>"
            ),
            None
        );
    }

    #[test]
    fn hidden_text_before_the_quote_is_not_a_reply() {
        assert_eq!(
            hidden(
                "<div style=\"display:none\">Preview</div><div>On 2026-11-02, A wrote:</div><blockquote>Old</blockquote>"
            ),
            None
        );
        assert_eq!(
            hidden(
                "<style>.pre{display:none}</style><div class=\"pre\">Preview</div>\
                 <div>On 2026-11-02, A wrote:</div><blockquote>Old</blockquote>"
            ),
            None
        );
    }

    #[test]
    fn a_sentence_of_the_reply_that_ends_in_a_colon_is_not_an_attribution() {
        // A line of its own, short, with a colon: but it names no date and no address.
        assert_eq!(
            hidden(
                "<p>收到。</p><div>我的决定是<strong>暂不批准：</strong><blockquote>旧邮件</blockquote></div>"
            ),
            None
        );
        assert_eq!(
            hidden("<p>Got it.</p><p>As you said:</p><blockquote>Old</blockquote>"),
            None
        );
        // An address is enough: we write no date when the original has none.
        let part = hidden(
            "<p>Got it.</p><div>张三 &lt;zhang@example.com&gt; wrote:</div><blockquote>Old</blockquote>",
        )
        .unwrap();
        assert!(part.starts_with("<div>张三"), "{part}");
    }

    #[test]
    fn a_forward_with_nothing_written_before_it_is_not_folded() {
        assert_eq!(
            hidden(
                "<style>p{color:red}</style>\
                 <div><div>On 2026-11-02 09:30, A wrote:</div><blockquote><p>Old</p></blockquote></div>"
            ),
            None
        );
    }

    #[test]
    fn replies_between_the_quoted_lines_are_not_folded() {
        assert_eq!(
            hidden(
                "<p>My reply</p><div><div>On 2026-11-02 09:30, A wrote:</div>\
                 <blockquote><p>Old</p></blockquote></div><p>More reply</p>"
            ),
            None
        );
        // The last quote follows an answer, not an attribution.
        assert_eq!(
            hidden(
                "<div>On 2026-11-02 09:30, A wrote:</div><blockquote>One</blockquote>\
                 <p>An answer</p><blockquote>Two</blockquote>"
            ),
            None
        );
    }

    #[test]
    fn a_quote_without_an_attribution_line_is_not_folded() {
        assert_eq!(
            hidden(
                "<p>My reply</p><p>Some earlier paragraph</p><blockquote><p>Old</p></blockquote>"
            ),
            None
        );
        let long = "word ".repeat(50);
        assert_eq!(
            hidden(&format!(
                "<p>My reply</p><p>On 2026-11-02, {long} wrote:</p><blockquote><p>Old</p></blockquote>"
            )),
            None
        );
        // Its summary could not be clicked inside a link.
        assert_eq!(
            hidden(
                "<p>My reply</p><a href=\"https://x/\"><div>On 2026-11-02, A wrote:</div><blockquote>Old</blockquote></a>"
            ),
            None
        );
    }

    #[test]
    fn html_that_is_not_the_sanitizers_is_left_alone() {
        for html in [
            "<p>Reply</p><DIV>On 2026-11-02, A wrote:</DIV><blockquote>Old</blockquote>",
            "<p>Reply</p><!-- x --><div>On 2026-11-02, A wrote:</div><blockquote>Old</blockquote>",
            "<p>Reply</p><div>On 2026-11-02, A wrote:</div><blockquote>Old",
            "<p>Reply</p><div>On 2026-11-02, A wrote:</div><blockquote>Old</blockquote></p>",
            "<p>Reply</p><br/><div>On 2026-11-02, A wrote:</div><blockquote>Old</blockquote>",
        ] {
            assert_eq!(fold_trailing_quote(html, LABELS), None);
        }
        let deep = format!(
            "<p>Reply</p>{}<div>On 2026-11-02, A wrote:</div><blockquote>Old</blockquote>{}",
            "<div>".repeat(100_000),
            "</div>".repeat(100_000)
        );
        assert_eq!(fold_trailing_quote(&deep, LABELS), None);
    }

    #[test]
    fn labels_are_escaped() {
        let html = sanitize_html(
            "<p>Body</p><div>On 2026-11-02, A wrote:</div><blockquote><p>Old</p></blockquote>",
        );
        let folded = fold_trailing_quote(
            &html,
            QuoteLabels {
                show: "<Show & \"quoted\">",
                hide: "Hide <now>",
            },
        )
        .unwrap();
        assert!(
            folded.contains("&lt;Show &amp; &quot;quoted&quot;&gt;"),
            "{folded}"
        );
        assert!(folded.contains("Hide &lt;now&gt;"), "{folded}");
    }

    #[test]
    fn plain_text_folds_the_quote_it_ends_with() {
        let pre = "<pre style=\"white-space: pre-wrap; font-family: inherit; margin: 0\">";
        let fold = |text| plain_text_html(text, Some(LABELS));
        let folded =
            fold("Thanks!\n\nOn 2026-11-02 09:30, A <a@b.c> wrote:\n> old\n>\n\n> older\n");
        assert!(
            folded.starts_with(&format!("{pre}Thanks!</pre><details")),
            "{folded}"
        );
        assert!(
            folded.ends_with(&format!(
                "</summary>{pre}On 2026-11-02 09:30, A &lt;a@b.c&gt; wrote:\n&gt; old\n&gt;\n\n&gt; older\n</pre></details>"
            )),
            "{folded}"
        );
        for unfolded in [
            // Nothing written before the quote.
            "On 2026-11-02 09:30, A wrote:\n> old",
            "\n\nOn 2026-11-02 09:30, A wrote:\n> old",
            // Text after the quote.
            "Hi\n\nOn 2026-11-02 09:30, A wrote:\n> old\nreply after",
            // An attribution wrapped onto two lines, or right below the reply: the line
            // above it may be either.
            "On Mon, Nov 2, 2026 at 9:30 AM Some Person <a@b.c>\nwrote:\n> old",
            "Hi\n\nOn Mon, Nov 2, 2026 at 9:30 AM Some Person <a@b.c>\nwrote:\n> old",
            "Hi Bob,\nthanks.\nOn 2026-11-02, A wrote:\n> old",
            // No attribution, and no quote.
            "Hi\n\nSee below\n> old",
            "Hi\n\nThe list:",
        ] {
            assert_eq!(fold(unfolded), format!("{pre}{}</pre>", escape(unfolded)));
        }
        assert_eq!(
            plain_text_html("Thanks!\n\nOn 2026-11-02, A wrote:\n> old", None),
            format!("{pre}Thanks!\n\nOn 2026-11-02, A wrote:\n&gt; old</pre>")
        );
    }
}
