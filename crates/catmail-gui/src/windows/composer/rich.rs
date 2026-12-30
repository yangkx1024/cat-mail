//! Rich-text message editor wrapper around nsh's `RichEditor`.
//!
//! - Loads draft HTML (or converts plain text into paragraphs) and exports both HTML and
//!   plain text on save.
//! - Renders inline draft images from local attachment files via [`ImageView`] without
//!   fetching remote URLs.
//! - Strips unsendable pasted images via [`PastedImages`].
//! - Keeps reply and forward quotes outside the editor unless moved inline via
//!   [`Rich::answer_in`].

use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex};

use catmail_core::{DraftBody, Quote};
use catmail_frontend::composer::rich_text::{Images, doc_to_text, quote_to_html, text_to_html};
use nsh_base::rich_editor::commands::CommandRegistry;
use nsh_base::rich_editor::extensions::extension::ExtensionManager;
use nsh_base::rich_editor::extensions::kit::starter_kit;
use nsh_base::rich_editor::extensions::link::{LinkOptions, is_allowed_uri, link};
use nsh_base::rich_editor::formats::{DomParser, ParseOptions, doc_to_html};
use nsh_base::rich_editor::model::{Node, Schema, Slice, Whitespace};
use nsh_base::rich_editor::state::{EditorState, EditorStateConfig, PluginSpec};
use nsh_base::rich_editor::view::{
    EditorSession, NodeView, NodeViewCx, NodeViews, RichEditorClasses,
};
use nsh_core::prelude::*;
use serde_json::{Value, json};

use crate::shell::lock;

/// Tailwind utility classes applied to editor nodes and marks.
///
/// The editor schema has no built-in styling; these classes approximate the sent HTML
/// appearance and leave left padding on lists for editor markers.
const NODE_CLASSES: &[(&str, &str)] = &[
    ("heading[level=1]", "text-2xl font-bold"),
    ("heading[level=2]", "text-xl font-bold"),
    ("heading[level=3]", "text-lg font-bold"),
    ("heading", "font-bold"),
    (
        "blockquote",
        "border-l-2 border-border pl-3 text-muted-foreground",
    ),
    ("bulletList", "pl-6"),
    ("orderedList", "pl-6"),
    ("codeBlock", "font-mono bg-muted rounded-md px-3 py-2"),
    ("horizontalRule", "h-px bg-border my-2"),
];

const MARK_CLASSES: &[(&str, &str)] = &[
    ("bold", "font-bold"),
    ("italic", "italic"),
    ("underline", "underline"),
    ("strike", "line-through"),
    ("code", "font-mono bg-muted rounded px-1"),
    ("link", "text-primary underline"),
    ("highlight", "bg-yellow-200 text-black"),
];

pub fn classes() -> RichEditorClasses {
    let map = |pairs: &[(&str, &str)]| {
        Some(
            pairs
                .iter()
                .map(|(part, classes)| (part.to_string(), classes.to_string()))
                .collect(),
        )
    };
    let mut classes = RichEditorClasses::default();
    // Match the horizontal padding of header field labels and leave space below the last line.
    classes.content = Some("px-5 pt-2.5 pb-10".into());
    classes.nodes = map(NODE_CLASSES);
    classes.marks = map(MARK_CLASSES);
    classes
}

/// Rich-text editor controller for a composer window.
///
/// Shared behind `Rc` with interior mutability because editor commands synchronously invoke
/// view change callbacks while running.
pub struct Rich {
    session: EditorSession,
    schema: Schema,
    commands: Arc<CommandRegistry>,
    /// Shared with the editor's [`ImageView`] and [`PastedImages`].
    images: Arc<Mutex<Images>>,
    /// Whether the user has edited the body; untouched plain drafts stay plain text on close.
    touched: Cell<bool>,
    /// Cached `(revision, DraftBody)` from [`Self::written`] to skip re-serializing on header edits.
    written: RefCell<Option<(u64, DraftBody)>>,
}

impl Rich {
    /// Creates a rich-text editor initialized from `body` and inline attachment `images`.
    pub fn new(body: &DraftBody, images: Images) -> Self {
        // Disable task-list checkboxes because email clients do not render them reliably. Keep
        // images in the text: as blocks they split the paragraph they are in and lose their link.
        let kit = starter_kit().configure(json!({
            "taskList": false,
            "taskItem": false,
            "image": { "inline": true },
        }));
        let manager = ExtensionManager::with_core(vec![kit]).expect("the starter kit is valid");
        let schema = manager.schema().clone();
        let html = match &body.html {
            Some(html) => html.clone(),
            None => text_to_html(&body.text),
        };
        let doc = parse(&schema, &html);
        // Add the link extension so typed or pasted URLs auto-link and Mod+click opens links.
        let mut plugins = manager.plugins();
        let mut options = LinkOptions::default();
        // Match the default scheme assumed by the link dialog (`link_href`).
        options.default_protocol = "https".into();
        plugins.extend(link(options));
        let images = Arc::new(Mutex::new(images));
        plugins.push(Arc::new(PastedImages(images.clone())));
        let views = NodeViews::new().with("image", Arc::new(ImageView(images.clone())));
        let config = EditorStateConfig::new(schema.clone())
            .doc(doc)
            .plugins(plugins);
        let state = EditorState::create(config).expect("a document of the schema");
        Rich {
            session: EditorSession::new(state, views),
            schema,
            commands: manager.commands().clone(),
            images,
            touched: Cell::new(false),
            written: RefCell::new(None),
        }
    }

    /// Appends `quote` to the document for inline replies without adding an undo step.
    pub fn answer_in(&self, quote: &Quote) {
        let state = self.session.state();
        let quoted = parse(&self.schema, &quote_to_html(quote));
        let mut tr = state.tr();
        let end = state.doc().content().size();
        if tr.insert(end, quoted.content().clone()).is_err() {
            tracing::warn!("the quote couldn't go into the text");
            return;
        }
        tr.set_add_to_history(false);
        if let Err(e) = self.session.dispatch(tr) {
            tracing::warn!("the quote couldn't go into the text: {e:?}");
        }
    }

    pub fn session(&self) -> EditorSession {
        self.session.clone()
    }

    pub fn focus(&self) {
        self.session.focus();
    }

    pub fn touch(&self) {
        self.touched.set(true);
    }

    /// Returns the edited body as plain text and HTML, or `None` if the user has not touched it.
    pub fn written(&self) -> Option<DraftBody> {
        if !self.touched.get() {
            return None;
        }
        let state = self.session.state();
        if let Some((revision, body)) = &*self.written.borrow()
            && *revision == state.revision()
        {
            return Some(body.clone());
        }
        let body = DraftBody {
            text: doc_to_text(&state.doc().to_json()),
            html: Some(doc_to_html(state.doc())),
        };
        *self.written.borrow_mut() = Some((state.revision(), body.clone()));
        Some(body)
    }

    /// Runs editor command `name` with `args` and refocuses; returns `false` if unavailable.
    pub fn run(&self, name: &str, args: Value) -> bool {
        let Ok(command) = self.commands.make(name, &args, &self.schema) else {
            return false;
        };
        let ran = self.session.run(&command);
        self.session.focus();
        ran
    }

    /// Returns `true` if the selection is inside node or mark `name`.
    pub fn is_active(&self, name: &str) -> bool {
        self.session.is_active(Some(name), None)
    }

    pub fn link(&self) -> Option<String> {
        if !self.is_active("link") {
            return None;
        }
        let attrs = self.session.get_attributes("link");
        attrs.get("href").and_then(Value::as_str).map(str::to_owned)
    }

    /// Applies, updates, or removes a link at the current selection.
    ///
    /// Inserts `href` as linked text when the selection is empty outside a link, removes the
    /// link when `href` is `None`, and returns `false` if the URI scheme is disallowed.
    pub fn set_link(&self, href: Option<&str>) -> bool {
        let empty = self.session.state().selection().empty();
        let in_link = self.is_active("link");
        if in_link && empty {
            self.run("extendMarkRange", json!({ "name": "link" }));
        }
        match href {
            None => self.run("unsetLink", Value::Null),
            Some(href) if empty && !in_link => {
                // Reject disallowed schemes (such as `javascript:`) before inserting link text.
                if !is_allowed_uri(href, &[]) {
                    return false;
                }
                self.insert(json!({
                    "type": "text",
                    "text": href,
                    "marks": [{ "type": "link", "attrs": { "href": href } }],
                }))
            }
            Some(href) => self.run("setLink", json!({ "href": href })),
        }
    }

    /// Inserts `content`, a node's JSON or HTML, over the selection.
    fn insert(&self, content: Value) -> bool {
        let state = self.session.state();
        let selection = state.selection();
        self.run(
            "insertContentAt",
            json!({
                "position": { "from": selection.from(), "to": selection.to() },
                "content": content,
            }),
        )
    }

    /// Inserts plain `text` over the selection. A single line goes into the sentence at the
    /// cursor; more lines become paragraphs of their own.
    pub fn insert_text(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut lines = text.lines();
        let content = match (lines.next(), lines.next()) {
            (Some(line), None) if !line.is_empty() => json!({ "type": "text", "text": line }),
            _ => json!(text_to_html(text)),
        };
        self.insert(content);
    }

    /// Registers `content_id` -> `path` and inserts a `cid:` image node at the selection.
    pub fn insert_image(&self, content_id: String, path: std::path::PathBuf, name: &str) {
        let src = format!("cid:{content_id}");
        lock(&self.images).insert(content_id, path);
        self.run("setImage", json!({ "src": src, "alt": name }));
    }
}

/// Custom image node view that prevents leaking tracking pixels in the composer.
///
/// Only renders local draft attachments and `data:` URIs via [`Images::shown`]. Remote
/// images render as empty sized placeholders while preserving their original `src` URL in
/// the document.
struct ImageView(Arc<Mutex<Images>>);

impl NodeView for ImageView {
    fn create(&self, _: &NodeViewCx, node: &Node) -> AnyElement {
        let attrs = node.attrs();
        let src = attrs.get("src").and_then(Value::as_str).unwrap_or_default();
        let number = |key: &str| {
            attrs.get(key).and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                    .map(|n| n as f32)
            })
        };
        let (width, height) = (number("width"), number("height"));
        let natural = signal(None::<(f32, f32)>);
        let size = move || image_box(width, height, natural.get());
        let Some(shown) = lock(&self.0).shown(src) else {
            return view()
                .w(move || px(size().0))
                .h(move || px(size().1))
                .into_element();
        };
        // Measure natural dimensions when either `width` or `height` attribute is missing.
        if width.is_none() || height.is_none() {
            let shown = shown.clone();
            spawn(async move {
                if let Ok(size) = image_size(shown).await {
                    natural.set(Some((size.width.0 as f32, size.height.0 as f32)));
                }
            });
        }
        let mut el = image(shown);
        if let Some(alt) = attrs.get("alt").and_then(Value::as_str) {
            el = el.label(alt.to_owned());
        }
        el.w(move || px(size().0))
            .h(move || px(size().1))
            .into_element()
    }
}

/// Computes display dimensions in points from explicit attributes and `natural` size.
///
/// Derives any omitted dimension from the natural aspect ratio, or returns `0.0` before the
/// image loads.
fn image_box(width: Option<f32>, height: Option<f32>, natural: Option<(f32, f32)>) -> (f32, f32) {
    let natural = natural.filter(|(w, h)| *w > 0.0 && *h > 0.0);
    let aspect = natural.map(|(w, h)| w / h);
    match (width, height) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, aspect.map_or(0.0, |a| w / a)),
        (None, Some(h)) => (aspect.map_or(0.0, |a| h * a), h),
        (None, None) => natural.unwrap_or_default(),
    }
}

/// Paste plugin that strips unsendable image sources via [`Images::drop_unsendable`].
///
/// Prevents clipboard HTML from inserting local file paths, reader-internal URLs, or
/// missing Content-IDs that recipients cannot load.
struct PastedImages(Arc<Mutex<Images>>);

impl PluginSpec for PastedImages {
    fn transform_pasted(&self, state: &EditorState, slice: Slice) -> Slice {
        let mut has_images = false;
        slice.content.descendants(&mut |node, _, _, _| {
            has_images |= node.ty().name() == "image";
            !has_images
        });
        if !has_images {
            return slice;
        }
        let mut json = slice.to_json();
        lock(&self.0).drop_unsendable(&mut json);
        Slice::from_json(state.schema(), &json).unwrap_or_else(|e| {
            // Drop the slice if re-parsing fails rather than allowing unsendable images.
            tracing::warn!("the pasted content couldn't be read back: {e:?}");
            Slice::empty()
        })
    }
}

fn parse(schema: &Schema, html: &str) -> Node {
    // Preserve indentation and repeated spaces from user content or `text_to_html`.
    let mut options = ParseOptions::default();
    options.preserve_whitespace = Some(Whitespace::Full);
    DomParser::from_schema(schema).parse(html, &options)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn formatted(html: &str) -> DraftBody {
        DraftBody {
            text: String::new(),
            html: Some(html.into()),
        }
    }

    /// Returns the editor's serialized `(text, html)` output.
    fn written(rich: &Rich) -> (String, String) {
        let body = rich.written().unwrap();
        (body.text, body.html.unwrap())
    }

    fn image_srcs(rich: &Rich) -> Vec<String> {
        let mut srcs = Vec::new();
        rich.session
            .state()
            .doc()
            .descendants(&mut |node, _, _, _| {
                if node.ty().name() == "image" {
                    srcs.push(node.attrs()["src"].as_str().unwrap_or_default().to_owned());
                }
                true
            });
        srcs
    }

    /// Resolves the local source each image node displays (`None` means placeholder only).
    fn shown(rich: &Rich) -> Vec<Option<String>> {
        assert!(rich.session.node_views().get("image").is_some());
        let images = lock(&rich.images);
        image_srcs(rich)
            .iter()
            .map(|src| images.shown(src))
            .collect()
    }

    #[test]
    fn a_plain_draft_is_kept_until_changed_then_saved_with_html() {
        let rich = Rich::new(&DraftBody::plain("Thanks\n\n> hi\n"), Images::default());
        assert_eq!(rich.written(), None);
        rich.touch();
        let (text, html) = written(&rich);
        assert_eq!(text, "Thanks\n\n> hi\n");
        // Keep literal `>` characters escaped instead of turning them into blockquotes.
        assert!(html.contains("<p>&gt; hi</p>"), "{html}");
    }

    #[test]
    fn a_quote_answered_in_is_at_the_end_and_not_undone() {
        let mut images = Images::default();
        images.insert("logo@catmail".into(), PathBuf::from("/blobs/logo"));
        let rich = Rich::new(&formatted("<p>Thanks</p>"), images);
        let quote = Quote {
            head: catmail_core::QuoteHead::Reply(catmail_core::Attribution {
                from: Some("A".into()),
                date: None,
            }),
            text: "Hi\n".into(),
            html: Some(
                r#"<style>p{color:red}</style><p><b>Hi</b> <img src="cid:logo@catmail"></p>"#
                    .into(),
            ),
        };
        rich.answer_in(&quote);
        assert_eq!(shown(&rich), [Some("/blobs/logo".into())]);
        rich.run("undo", Value::Null);
        rich.touch();
        let (text, html) = written(&rich);
        assert_eq!(text, "Thanks\n\nA wrote:\n> Hi \n");
        assert!(
            html.contains(r#"<blockquote><p><strong>Hi</strong> <img src="cid:logo@catmail""#),
            "{html}"
        );
        assert!(!html.contains("color"), "{html}");
    }

    #[test]
    fn remote_images_are_not_loaded_but_sent() {
        let pixel = r#"<img src="https://t.example/open.gif?u=1">"#;
        // Case 1: remote image inside an inline-answered quote.
        let rich = Rich::new(&formatted("<p>Thanks</p>"), Images::default());
        let quote = Quote {
            head: catmail_core::QuoteHead::Forward(vec![(
                catmail_core::ForwardField::From,
                "A".into(),
            )]),
            text: "Hi\n".into(),
            html: Some(format!("<p>Hi {pixel}</p>")),
        };
        rich.answer_in(&quote);
        assert_eq!(shown(&rich), [None]);
        rich.touch();
        assert!(written(&rich).1.contains(pixel), "{}", written(&rich).1);
        // Case 2: existing draft reopened with a remote image.
        let rich = Rich::new(&formatted(&format!("<p>{pixel}</p>")), Images::default());
        assert_eq!(shown(&rich), [None]);
        rich.touch();
        assert!(written(&rich).1.contains(pixel), "{}", written(&rich).1);
        // Case 3: Markdown image syntax typed directly into the editor.
        let rich = Rich::new(&formatted("<p></p>"), Images::default());
        rich.run(
            "insertContentAt",
            json!({ "position": 1, "content": { "type": "text", "text": "![x](https://t.example/p.gif" } }),
        );
        let state = rich.session.state();
        let end = state.selection().from();
        // Trigger the input rule on closing `)` so undo reverts only the image conversion.
        let mut typed = Vec::new();
        assert!(
            state
                .plugins()
                .iter()
                .any(|p| { p.handle_text_input(&state, end, end, ")", &mut |tr| typed.push(tr)) })
        );
        for tr in typed {
            rich.session.dispatch(tr).unwrap();
        }
        assert_eq!(image_srcs(&rich), ["https://t.example/p.gif"]);
        assert_eq!(shown(&rich), [None]);
    }

    /// Simulates pasting `html` through the DOM parser and plugin `transform_pasted` hooks.
    fn paste(rich: &Rich, html: &str) {
        let state = rich.session.state();
        let from = state.selection().resolved_from().clone();
        let slice = DomParser::from_schema(state.schema()).parse_with_context(html, &from);
        let slice = state
            .plugins()
            .iter()
            .fold(slice, |s, p| p.transform_pasted(&state, s));
        let mut tr = state.tr();
        tr.replace_selection(slice);
        rich.session.dispatch(tr).unwrap();
    }

    #[test]
    fn pasted_images_are_not_loaded_and_only_sendable_ones_are_sent() {
        let mut images = Images::default();
        images.insert("a@catmail".into(), PathBuf::from("/blobs/a"));
        let rich = Rich::new(&formatted("<p>Thanks</p>"), images);
        let pixel = r#"<img src="https://t.example/open.gif?u=1">"#;
        // Paste images from a web page, another client, the reader, and local file paths.
        paste(
            &rich,
            &format!(
                r#"<p>Hi {pixel}<img src="cid:a@catmail"><img src="cid:other@x"><img src="catmail-image://app/3/cid/a%40b"><img src="file:///Users/me/a.png"><img src="/Users/me/a.png"><img src="data:image/png;base64,aGk="></p>"#
            ),
        );
        let data = "data:image/png;base64,aGk=";
        assert_eq!(
            image_srcs(&rich),
            ["https://t.example/open.gif?u=1", "cid:a@catmail", data]
        );
        assert_eq!(
            shown(&rich),
            [None, Some("/blobs/a".into()), Some(data.into())]
        );
        rich.touch();
        let html = written(&rich).1;
        assert!(html.contains(pixel), "{html}");
        assert!(html.contains(r#"src="cid:a@catmail""#), "{html}");
        for gone in ["other@x", "catmail-image", "/Users/me"] {
            assert!(!html.contains(gone), "{gone}: {html}");
        }
        // Pasting HTML without images passes through unchanged.
        paste(&rich, "<p><b>bold</b></p>");
        rich.touch();
        assert!(written(&rich).1.contains("<strong>bold</strong>"));
    }

    #[test]
    fn inserted_text_joins_the_line_unless_it_has_several() {
        let insert = |from: usize, to: usize, text: &str| {
            let rich = Rich::new(&formatted("<p>Hello world</p>"), Images::default());
            rich.run(
                "setTextSelection",
                json!({ "position": { "from": from, "to": to } }),
            );
            rich.insert_text(text);
            rich.touch();
            written(&rich).1
        };
        assert_eq!(insert(6, 6, " <big>"), "<p>Hello &lt;big&gt; world</p>");
        assert_eq!(insert(7, 12, "you\n"), "<p>Hello you</p>");
        assert_eq!(
            insert(12, 12, "one\n\n  two"),
            "<p>Hello world</p><p>one</p><p></p><p>  two</p>"
        );
    }

    #[test]
    fn whitespace_stays_as_written() {
        let text = "    indented\nA  B\tC\n> |  x  |  y |\n";
        let rich = Rich::new(&DraftBody::plain(text), Images::default());
        rich.touch();
        let (plain, html) = written(&rich);
        assert_eq!(plain, text);
        // Round-trip the generated HTML through a new editor instance.
        let again = Rich::new(&formatted(&html), Images::default());
        again.touch();
        assert_eq!(written(&again).0, text);
    }

    #[test]
    fn the_formatting_classes_are_all_known() {
        // Load design tokens (`border`, `muted-foreground`) that views provide at runtime.
        let mut theme = nsh_core::tailwind::Theme::default();
        theme.set_tokens(&nsh_base::Theme::default().into_tokens());
        for (part, classes) in NODE_CLASSES.iter().chain(MARK_CLASSES) {
            let parsed = nsh_core::tailwind::parse(&theme, classes);
            assert!(
                parsed.unknown().is_empty(),
                "{part}: {:?}",
                parsed.unknown()
            );
        }
        // Verify every key maps to a node or mark type in the editor schema.
        let rich = Rich::new(&DraftBody::default(), Images::default());
        for (part, _) in NODE_CLASSES {
            let name = part.split('[').next().unwrap();
            assert!(rich.schema.node_type(name).is_some(), "{name}");
        }
        for (name, _) in MARK_CLASSES {
            assert!(rich.schema.mark_type(name).is_some(), "{name}");
        }
    }

    #[test]
    fn links_are_set_changed_written_and_taken_off() {
        let rich = Rich::new(&formatted("<p>Hello world</p>"), Images::default());
        let select = |from: usize, to: usize| {
            rich.run(
                "setTextSelection",
                json!({ "position": { "from": from, "to": to } }),
            )
        };
        let html = || {
            rich.touch();
            written(&rich).1
        };
        // Apply a link to the active text selection.
        select(1, 6);
        assert!(rich.set_link(Some("https://a.example/")));
        assert!(
            html().contains(r#"<a href="https://a.example/">Hello</a> world"#),
            "{}",
            html()
        );
        // Update the entire link when the caret sits inside it.
        select(3, 3);
        assert_eq!(rich.link().as_deref(), Some("https://a.example/"));
        assert!(rich.set_link(Some("https://b.example/")));
        assert!(
            html().contains(r#"<a href="https://b.example/">Hello</a>"#),
            "{}",
            html()
        );
        // Insert the URL as linked text when the caret is outside any link.
        select(12, 12);
        assert_eq!(rich.link(), None);
        assert!(rich.set_link(Some("mailto:a@example.com")));
        assert!(
            html().contains(r#"world<a href="mailto:a@example.com">mailto:a@example.com</a>"#),
            "{}",
            html()
        );
        // Reject disallowed `javascript:` URLs whether outside or inside a link.
        assert!(!rich.set_link(Some("javascript:alert(1)")));
        select(3, 3);
        assert!(!rich.set_link(Some("javascript:alert(1)")));
        // Remove the link mark when `None` is passed.
        select(3, 3);
        assert!(rich.set_link(None));
        assert!(html().starts_with("<p>Hello world<a"), "{}", html());
    }

    #[test]
    fn typed_urls_become_links() {
        let rich = Rich::new(&formatted("<p>See</p>"), Images::default());
        let end = rich.session.state().doc().content().size() - 1;
        rich.run("setTextSelection", json!({ "position": end }));
        rich.run(
            "insertContentAt",
            json!({ "position": end, "content": { "type": "text", "text": " example.com " } }),
        );
        rich.touch();
        let html = written(&rich).1;
        assert!(
            html.contains(r#"<a href="https://example.com">example.com</a>"#),
            "{html}"
        );
    }

    #[test]
    fn formats_the_selection() {
        let rich = Rich::new(&formatted("<p>Hello world</p>"), Images::default());
        assert!(rich.run(
            "setTextSelection",
            json!({ "position": { "from": 1, "to": 6 } })
        ));
        assert!(rich.run("toggleBold", Value::Null));
        assert!(rich.is_active("bold"));
        assert!(rich.run("toggleBulletList", Value::Null));
        rich.touch();
        let (text, html) = written(&rich);
        assert_eq!(text, "* Hello world\n");
        assert!(
            html.contains("<ul><li><p><strong>Hello</strong> world</p></li></ul>"),
            "{html}"
        );
    }

    #[test]
    fn an_image_in_a_sentence_stays_there_with_its_link() {
        let body = concat!(
            r#"<p>Hi <a href="https://example.com"><img src="cid:a@catmail" alt="Logo"></a>"#,
            " there</p>"
        );
        let rich = Rich::new(&formatted(body), Images::default());
        rich.touch();
        let (text, html) = written(&rich);
        assert_eq!(text.lines().count(), 1, "{text}");
        assert_eq!(html.matches("<p>").count(), 1, "{html}");
        let link = html
            .split_once(r#"<a href="https://example.com""#)
            .unwrap()
            .1;
        assert!(
            link.split_once("</a>").unwrap().0.contains("<img"),
            "{html}"
        );
    }

    #[test]
    fn images_show_from_their_files_and_are_saved_by_content_id() {
        let mut images = Images::default();
        images.insert("a@catmail".into(), PathBuf::from("/blobs/a"));
        let rich = Rich::new(
            &formatted(r#"<p>See <img src="cid:a@catmail"></p>"#),
            images,
        );
        assert_eq!(shown(&rich), [Some("/blobs/a".into())]);
        rich.insert_image("b@catmail".into(), PathBuf::from("/blobs/b"), "b.png");
        // The inserted image appears before the existing one at the initial cursor position.
        assert_eq!(
            shown(&rich),
            [Some("/blobs/b".into()), Some("/blobs/a".into())]
        );
        // Simulate the view's change callback marking the editor dirty.
        rich.touch();
        let (text, html) = written(&rich);
        assert_eq!(text, "See \n");
        assert!(html.contains(r#"src="cid:a@catmail""#), "{html}");
        assert!(
            html.contains(r#"src="cid:b@catmail" alt="b.png""#),
            "{html}"
        );
        assert!(!html.contains("/blobs/"), "{html}");
    }
}
