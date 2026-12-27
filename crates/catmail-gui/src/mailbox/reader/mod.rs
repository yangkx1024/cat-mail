//! Reading pane controller for loading and displaying a selected message.
//!
//! - View rendering and toolbar live in `view.rs`.
//! - Renders message bodies into a single persistent WebView (`crate::web`) via
//!   `catmail_frontend::html::BodyPages::page`, because WebKit starts a separate ~100 MB
//!   sandboxed web process per WebView.
//! - Serves inline and cached or user-requested remote images asynchronously through `crate::web`
//!   so the page displays them as they arrive without reloading.

mod view;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use catmail_core::html::Image;
use catmail_core::{Attachment, AttachmentId, MessageId, safe_filename};
use catmail_frontend::html::{RemoteImages, browser_page};
use catmail_frontend::mailbox::attachments::{self, DragState};
use catmail_frontend::mailbox::reader::{self, Header};
use nsh_core::element::{ElementRef, Spawned, file_dialog, open_path};
use nsh_core::prelude::*;

use crate::engine::client;
use crate::mailbox::opened;
use crate::shell::i18n;
use crate::shell::tasks::off_thread;
use crate::shell::{self, Window};
use crate::toast::{Level, notify, report};
use crate::web;

pub use view::reader;

#[derive(Clone, Default, PartialEq)]
enum State {
    #[default]
    Empty,
    Loading,
    Failed(String),
    Open,
}

#[derive(Clone, Default)]
struct Reading {
    id: Option<MessageId>,
    state: State,
    header: Header,
    /// Hides the header while loading when no summary metadata was available from the list.
    header_hidden: bool,
    attachments: Vec<Attachment>,
    /// Sanitized message HTML retained for "Open in browser".
    html: Option<Rc<str>>,
    page: Rc<str>,
    /// Hides the WebView and attachments behind a loading spinner once loading exceeds [`STAYS_SHOWN`] or when opening from empty state.
    hidden: bool,
    /// Whether the rendered HTML uses dark-theme styling (matched by the WebView background before first paint).
    page_dark: bool,
    /// Remote image URLs referenced by the HTML; cached images load automatically while others wait for user consent.
    remote: RemoteImages,
    /// Whether "Reply All" targets more recipients than "Reply".
    can_reply_all: bool,
}

/// Grace period before replacing the previous message with a loading spinner.
const STAYS_SHOWN: Duration = Duration::from_millis(250);

/// Fallback timeout after which a hidden WebView is revealed even if no paint callback arrived.
const SHOWN_ANYWAY: Duration = Duration::from_secs(1);

/// Reported HTML document height in points.
#[derive(Clone, Default)]
struct BodyHeight(f32);

/// Counter incremented by "Try again" to re-trigger loading.
#[derive(Clone, Default)]
struct Retry(u64);

/// Non-reactive state for the scroll container, last rendered message ID, and active remote-image fetch ([`web`]).
#[derive(Default)]
struct Page {
    /// Scroll view reset to top when switching to a different message.
    scroll: Option<ElementRef>,
    /// ID of the message most recently rendered into the WebView.
    shown: Option<MessageId>,
    /// In-flight remote image download task, cancelled when switching messages.
    fetch: Option<Spawned<()>>,
}

#[derive(Clone, Default)]
struct PageState(Rc<RefCell<Page>>);

fn page_state(w: Window) -> Rc<RefCell<Page>> {
    w.local::<PageState>().with_untracked(|p| p.0.clone())
}

/// Tracks the open message (the selected one, or another of its conversation opened from
/// the reader) and loads it into the reader, clearing to blank when no message is selected.
/// Runs inside an effect so opening another message cancels the previous load.
pub fn follow_open(w: Window) {
    // Subscribe to theme and language changes so the page re-renders its appearance and
    // quote labels.
    let dark = dark();
    let labels = (i18n::t("reader.quotes.show"), i18n::t("reader.quotes.hide"));
    w.local::<Retry>().with(|r| r.0);
    let open = opened::id(w);
    // What follows loads the page for what was read above, as a resource does: a step of
    // its own, not a value that follows the open message.
    untracked(|| {
        let id = w.local::<Reading>().with(|r| r.id);
        if id != open {
            opened::read(w);
            web::with_pages(w, |p| p.forget_message());
            if let Some(fetch) = page_state(w).borrow_mut().fetch.take() {
                fetch.cancel();
            }
        }
        match open {
            Some(id) => {
                spawn(open_message(w, id, dark, labels));
            }
            // Load a blank page to keep the WebView and its web process warm for the next message.
            None => w.local::<Reading>().set(Reading {
                page: web::with_pages(w, |p| p.blank(&web::appearance(dark))).into(),
                page_dark: dark,
                ..Reading::default()
            }),
        }
    });
}

/// `labels`: what the fold of a reply's quote says while closed, and while open.
async fn open_message(w: Window, id: MessageId, dark: bool, labels: (String, String)) {
    let reading = w.local::<Reading>();
    // Re-rendering the already-open message (e.g., on theme change) preserves its ongoing remote-image fetch.
    let again = reading.with_untracked(|r| r.id == Some(id));
    if !again {
        // Keep the previous message and painted page visible until the new one loads (or
        // `STAYS_SHOWN` elapses) to avoid flashing an empty background.
        reading.update(|r| {
            r.id = Some(id);
            let was = std::mem::replace(&mut r.state, State::Loading);
            r.html = None;
            // Show the spinner immediately when opening from an empty pane.
            if was == State::Empty {
                r.page_dark = dark;
                show_loading(w, r, id);
            }
        });
        w.spawn(async move {
            timer(STAYS_SHOWN).await;
            let reading = w.local::<Reading>();
            if reading.with_untracked(|r| r.id == Some(id) && r.state == State::Loading) {
                tracing::debug!(message = %id, "still loading; showing that it is");
                reading.update(|r| show_loading(w, r, id));
            }
        });
    }
    let began = Instant::now();
    let message = match client().download_message(id).await {
        Ok(message) => message,
        Err(e) => {
            tracing::warn!(message = %id, error = %e, took = ?began.elapsed(),
                "couldn't open the message");
            reading.update(|r| r.state = State::Failed(e.to_string()));
            return;
        }
    };
    let took = began.elapsed();
    if took >= STAYS_SHOWN {
        tracing::info!(message = %id, ?took, "opened a message that took a while");
    }
    // Default to offering Reply All on error; the user can remove extra recipients in the composer.
    let can_reply_all = client().can_reply_all(id).await.unwrap_or_else(|e| {
        tracing::warn!(message = %id, error = %e, "couldn't tell who replying to all writes to");
        true
    });
    let body = message.body.as_ref();
    // Override message HTML from `CATMAIL_GUI_HTML` when testing page rendering.
    // korsai-ignore[blocking-in-async]: read only then, never for a user
    let probe = std::env::var_os("CATMAIL_GUI_HTML").and_then(|f| std::fs::read_to_string(f).ok());
    let html = probe.as_deref().or(body.and_then(|b| b.html.as_deref()));
    // Only a reply ends with what it answers: a newsletter that closes on a quotation is
    // shown whole.
    let quotes = (!message.references.is_empty()).then_some(catmail_core::html::QuoteLabels {
        show: &labels.0,
        hide: &labels.1,
    });
    let (made, page_dark, remote) = {
        let text = body.and_then(|b| b.text.as_deref());
        let appearance = web::appearance(dark);
        let made = web::with_pages(w, |p| p.page(html, text, &appearance, quotes));
        let page = page_state(w);
        let mut page = page.borrow_mut();
        // Scroll back to the top only when switching to a different message, not on theme re-renders.
        if page.shown.replace(id) != Some(id)
            && let Some(scroll) = page.scroll
        {
            scroll.scroll_to(Point::new(px(0.0), px(0.0)), false);
        }
        (made.html, made.dark, made.remote_urls)
    };
    let mut blocked = RemoteImages::default();
    if again {
        blocked = reading.with_untracked(|r| r.remote.clone());
    }
    blocked.again(remote.clone());
    // If hidden (initial load or slow fetch), keep the overlay up until WebKit reports painting the full height.
    let hidden = reading.with_untracked(|r| r.hidden);
    if hidden {
        w.spawn(async move {
            timer(SHOWN_ANYWAY).await;
            show_page(w, id, "the page didn't say it painted; shown anyway");
        });
    }
    reading.set(Reading {
        id: Some(id),
        state: State::Open,
        header: Header::of(&message),
        header_hidden: false,
        attachments: reader::attachments(&message),
        html: html.map(Rc::from),
        page: made.into(),
        hidden,
        page_dark,
        remote: blocked,
        can_reply_all,
    });
    web::add_remote_images(Open(w, id), web::cached_remote_images(remote).await);
    // Fetch inline CID parts sequentially for HTML bodies; cancelled if the user selects another message.
    let Some(body) = body.filter(|b| b.html.is_some()) else {
        return;
    };
    for part in body.inline_parts() {
        let Some(content_id) = &part.content_id else {
            continue;
        };
        if web::with_pages(w, |p| p.has_inline(content_id)) {
            continue;
        }
        match client().attachment_content(part.id).await {
            Ok(bytes) => {
                let image = Image::new(&part.mime_type, bytes);
                web::add_inline(w, content_id.clone(), image);
            }
            Err(e) => tracing::warn!(attachment = %part.id, error = %e,
                "failed to load inline image"),
        }
    }
}

/// Hides the WebView/attachments behind a spinner and populates the header from summary data (the list's, or the conversation's) while `id` loads.
fn show_loading(w: Window, r: &mut Reading, id: MessageId) {
    r.hidden = true;
    match untracked(|| opened::message(w)).filter(|m| m.id == id) {
        Some(summary) => {
            r.header = Header::of_summary(&summary);
            r.header_hidden = false;
        }
        None => r.header_hidden = true,
    }
}

/// Starts fetching blocked remote images for the open message after user confirmation (`web`).
fn show_remote_images(w: Window) {
    let Some(id) = w.local::<Reading>().with_untracked(|r| r.id) else {
        return;
    };
    let Some(fetch) = web::show_remote_images(Open(w, id)) else {
        return;
    };
    if let Some(old) = page_state(w).borrow_mut().fetch.replace(fetch) {
        old.cancel();
    }
}

/// Scoped [`web::RemoteImagesAt`] handle bound to message `id` while it remains open.
#[derive(Clone, Copy)]
struct Open(Window, MessageId);

impl web::RemoteImagesAt for Open {
    fn window(self) -> Window {
        self.0
    }

    fn wanted(self) -> bool {
        self.0
            .local::<Reading>()
            .with_untracked(|r| r.id == Some(self.1))
    }

    fn update<T>(self, f: impl FnOnce(&mut RemoteImages) -> T) -> Option<T> {
        let mut f = Some(f);
        let mut out = None;
        self.0
            .local::<Reading>()
            .update(|r| out = f.take().map(|f| f(&mut r.remote)));
        out
    }
}

/// Reveals a hidden WebView once WebKit paints up to the reported `BodyHeight`, preventing blank flashes as the view grows.
fn page_painted(w: Window, height: f32) {
    let page_height = w.local::<BodyHeight>().with_untracked(|h| h.0);
    if !catmail_frontend::html::tall_enough(height, page_height) {
        return;
    }
    let shown = page_state(w).borrow().shown;
    if let Some(id) = shown {
        show_page(w, id, "page painted; shown");
    }
}

/// Unhides the page for `id` if it is still the active open message and logs `why`.
fn show_page(w: Window, id: MessageId, why: &'static str) {
    let reading = w.local::<Reading>();
    if reading.with_untracked(|r| r.hidden && r.state == State::Open && r.id == Some(id)) {
        tracing::info!(message = %id, "{why}");
        reading.update(|r| r.hidden = false);
    }
}

/// Prompts for a save location, fetches `attachment` bytes if needed, and writes the file off-thread.
fn save_attachment(w: Window, attachment: Attachment) {
    let name = safe_filename(attachment.filename.as_deref(), "attachment");
    let path = file_dialog()
        .file_name(name.clone())
        .directory(reader::download_dir())
        .save_file();
    w.spawn(async move {
        let saved = async {
            let Some(path) = path.await? else {
                return Ok(None);
            };
            let bytes = client()
                .attachment_content(attachment.id)
                .await
                .map_err(|e| e.to_string())?;
            let to = path.clone();
            off_thread(move || std::fs::write(to, bytes))
                .await
                .unwrap_or_else(|| Err(std::io::Error::other("the writer went away")))
                .map_err(|e| {
                    let p = path.display().to_string();
                    i18n::tf_now("error.write_file", &[("path", &p), ("error", &e)])
                })?;
            Ok::<_, String>(Some(path))
        }
        .await;
        match saved {
            Ok(Some(path)) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                notify(
                    w,
                    Level::Info,
                    i18n::key("reader.saved_attachment").arg("name", name.to_string()),
                );
            }
            Ok(None) => {}
            Err(e) => report(w, i18n::key("error.save_attachment").arg("name", &name), e),
        }
    });
}

/// Exports the sanitized HTML and loaded inline images as a standalone page (with remote images still blocked) and opens it in the system browser.
fn open_in_browser(w: Window) {
    let Some((title, html)) = w.local::<Reading>().with_untracked(|r| {
        let html = r.html.clone()?;
        Some((i18n::text_now(&r.header.subject()), html))
    }) else {
        return;
    };
    let inline = web::with_pages(w, |p| p.inline().clone());
    w.spawn(async move {
        let page = browser_page(&title, &html, inline);
        match client().hand_off("html", page.into_bytes()).await {
            Ok(path) => {
                if let Err(e) = open_path(path).await {
                    notify(
                        w,
                        Level::Error,
                        i18n::key("error.open_in_browser").arg("error", e.to_string()),
                    );
                }
            }
            Err(e) => {
                let detail = format!("{e:#}");
                notify(
                    w,
                    Level::Error,
                    i18n::key("error.open_in_browser").arg("error", detail),
                );
            }
        }
    });
}

/// Window-local attachment drag gesture and already prepared handoff files.
#[derive(Clone, Default)]
pub(super) struct AttachmentDrag {
    state: DragState,
    ready: HashMap<AttachmentId, PathBuf>,
}

/// Returns whether a click after a drag should be suppressed, clearing the flag.
pub(super) fn take_suppressed_click(w: Window) -> bool {
    let mut flag = false;
    w.local::<AttachmentDrag>()
        .update(|s| flag = s.state.take_suppressed_click());
    flag
}

/// Returns the last prepared handoff path for `id`, if any.
fn cached_path(w: Window, id: AttachmentId) -> Option<PathBuf> {
    w.local::<AttachmentDrag>()
        .with_untracked(|s| s.ready.get(&id).cloned())
}

/// Returns the prepared handoff path for `id` if it still exists on disk.
fn ready_path(w: Window, id: AttachmentId) -> Option<PathBuf> {
    cached_path(w, id).filter(|path| path.is_file())
}

/// Like [`ready_path`], checking existence off the async task's thread.
async fn existing_path(w: Window, id: AttachmentId) -> Option<PathBuf> {
    let path = cached_path(w, id)?;
    let check = path.clone();
    off_thread(move || check.is_file())
        .await
        .unwrap_or(false)
        .then_some(path)
}

/// Prepares (or reuses) the named handoff file once for preview or drag-out.
async fn prepare_handoff(w: Window, attachment: Attachment) -> catmail_core::Result<PathBuf> {
    if let Some(path) = existing_path(w, attachment.id).await {
        return Ok(path);
    }
    let name = safe_filename(attachment.filename.as_deref(), "attachment");
    let bytes = client().attachment_content(attachment.id).await?;
    let path = client().hand_off_as(&name, bytes).await?;
    w.local::<AttachmentDrag>().update(|s| {
        s.ready.insert(attachment.id, path.clone());
    });
    Ok(path)
}

/// Opens `path` in the OS previewer (Quick Look on macOS, default app elsewhere).
async fn show_preview(w: Window, path: PathBuf) {
    #[cfg(all(target_os = "macos", not(test)))]
    {
        use std::process::{Command, Stdio};
        match Command::new("qlmanage")
            .arg("-p")
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                // Reap the preview process when the panel closes instead of leaving a zombie.
                let _ = std::thread::Builder::new()
                    .name("catmail-qlmanage".into())
                    .spawn(move || {
                        let _ = child.wait();
                    });
                return;
            }
            Err(e) => tracing::warn!(error = %e, "qlmanage didn't start; opening the attachment"),
        }
    }
    if let Err(e) = open_path(path).await {
        notify(
            w,
            Level::Error,
            i18n::key("error.preview_attachment").arg("error", e),
        );
    }
}

/// Opens an attachment in the OS preview when its type is safe; other types go to Save.
pub(super) fn preview_attachment(w: Window, attachment: Attachment) {
    if take_suppressed_click(w) {
        return;
    }
    if !attachments::can_preview(&attachment.mime_type) {
        save_attachment(w, attachment);
        return;
    }
    w.spawn(async move {
        let path = match prepare_handoff(w, attachment).await {
            Ok(path) => path,
            Err(e) => {
                notify(
                    w,
                    Level::Error,
                    i18n::key("error.preview_attachment").arg("error", e.to_string()),
                );
                return;
            }
        };
        show_preview(w, path).await;
    });
}

/// Prompts for a destination folder and saves all file attachments there.
pub(super) fn save_all_attachments(w: Window) {
    let attachments = w
        .local::<Reading>()
        .with_untracked(|r| r.attachments.clone());
    if attachments.is_empty() {
        return;
    }
    let picked = file_dialog()
        .directory(reader::download_dir())
        .button_label(i18n::t_now("reader.save_all_choose"))
        .open_folder();
    w.spawn(async move {
        let folder = match picked.await {
            Ok(Some(path)) => path,
            Ok(None) => return,
            Err(e) => {
                report(w, i18n::key("error.save_attachments"), e);
                return;
            }
        };
        let mut saved = 0usize;
        for attachment in attachments {
            let name = safe_filename(attachment.filename.as_deref(), "attachment");
            let bytes = match client().attachment_content(attachment.id).await {
                Ok(bytes) => bytes,
                Err(e) => {
                    notify(
                        w,
                        Level::Error,
                        i18n::key("error.save_attachment").arg("name", name.to_string()),
                    );
                    tracing::warn!(attachment = %attachment.id, error = %e,
                        "couldn't read an attachment to save");
                    continue;
                }
            };
            let dest = attachments::unique_path(&folder, &name);
            let to = dest.clone();
            let written = off_thread(move || std::fs::write(&to, bytes))
                .await
                .unwrap_or_else(|| Err(std::io::Error::other("the writer went away")));
            match written {
                Ok(()) => saved += 1,
                Err(e) => {
                    tracing::warn!(path = %dest.display(), error = %e, "couldn't save an attachment");
                    crate::toast::notify(
                        w,
                        Level::Error,
                        i18n::key("error.write_file")
                            .arg("path", dest.display().to_string())
                            .arg("error", e.to_string()),
                    );
                }
            }
        }
        if saved > 0 {
            notify(
                w,
                Level::Info,
                i18n::key("reader.saved_attachments").arg("count", saved),
            );
        }
    });
}

/// Starts a native drag for a prepared gesture, clearing it if the button was released.
fn launch_drag(w: Window, id: AttachmentId, generation: u64, path: &Path) -> bool {
    if !w
        .local::<AttachmentDrag>()
        .with_untracked(|s| s.state.is_armed(id, generation))
    {
        return false;
    }
    let started = shell::drag_file(path);
    w.local::<AttachmentDrag>().update(|s| {
        if started {
            s.state.finish_drag();
        } else {
            s.state.release();
        }
    });
    started
}

/// Starts tracking a pointer press on an attachment for drag-out without downloading yet.
pub(super) fn drag_pressed(w: Window, attachment: Attachment, event: &PressEvent) {
    if !shell::supports_file_drag() {
        return;
    }
    let id = attachment.id;
    let (x, y) = (event.page_position.x.0, event.page_position.y.0);
    w.local::<AttachmentDrag>()
        .update(|s| s.state.press(id, x, y));
}

/// Tracks pointer motion while an attachment press is held; prepares the file once past
/// the drag threshold and starts the native drag when ready.
pub(super) fn drag_moved(w: Window, event: &MouseEvent) {
    if !shell::supports_file_drag() {
        return;
    }
    if event.pressed_button.is_none() {
        drag_released(w);
        return;
    }
    if event.pressed_button != Some(MouseButton::Left) {
        return;
    }
    let (x, y) = (event.page_position.x.0, event.page_position.y.0);
    let mut triggered = None;
    w.local::<AttachmentDrag>()
        .update(|s| triggered = s.state.moved(x, y));
    let Some((id, generation)) = triggered else {
        return;
    };
    if let Some(path) = ready_path(w, id) {
        launch_drag(w, id, generation, &path);
        return;
    }
    let Some(attachment) = w
        .local::<Reading>()
        .with_untracked(|r| r.attachments.iter().find(|a| a.id == id).cloned())
    else {
        w.local::<AttachmentDrag>().update(|s| s.state.release());
        return;
    };
    w.spawn(async move {
        let path = match prepare_handoff(w, attachment).await {
            Ok(path) => path,
            Err(e) => {
                tracing::warn!(attachment = %id, error = %e,
                    "couldn't prepare an attachment to drag");
                w.local::<AttachmentDrag>().update(|s| s.state.release());
                return;
            }
        };
        launch_drag(w, id, generation, &path);
    });
}

/// Clears pending attachment drag state when the pointer button is released.
pub(super) fn drag_released(w: Window) {
    w.local::<AttachmentDrag>().update(|s| s.state.release());
}
