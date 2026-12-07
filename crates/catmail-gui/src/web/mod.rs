//! Embedded web view and image-serving pipeline for HTML message bodies.
//!
//! Used by both the reading pane (open message) and composer windows (quoted message).
//! Page generation and image pacing live in `catmail_frontend::html::BodyPages`; this
//! module renders the web view and fulfills image requests per window (`shell::local`).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use catmail_core::html::{DarkPalette, Image, RemoteImage};
use catmail_frontend::html::{
    self, Appearance, BodyPages, Colors, DarkAppearance, FromPage, RemoteImages, StaysOnPage,
    is_openable_link,
};
use futures_util::StreamExt as _;
use nsh_base::theme;
use nsh_core::element::{Spawned, WebView};
use nsh_core::prelude::*;

use nsh_core::web_resource::{WebResource, WebResourceRequest};

use crate::buttons::{Size, icon_button};
use crate::engine::client;
use crate::icons::Icon;
use crate::shell::Window;
use crate::shell::i18n;
use crate::toast::{Level, notify};

mod sideways;

pub use sideways::Sideways;

/// Minimum height of a web view before the page reports its rendered content height.
pub use catmail_frontend::html::MIN_HEIGHT;

/// Maximum in-flight image bytes paced to WebKitGTK, which reads responses in 8 KiB chunks
/// (see `catmail_frontend::html`'s pacer).
#[cfg(target_os = "linux")]
const IMAGES_IN_FLIGHT: Option<usize> = Some(1 << 20);

/// `WKURLSchemeHandler` consumes each image whole, so no byte pacing is needed.
#[cfg(not(target_os = "linux"))]
const IMAGES_IN_FLIGHT: Option<usize> = None;

/// Timeout before releasing stalled held-back images.
const UNSTICK_AFTER: Duration = Duration::from_secs(3);

/// Enables JavaScript execution in the web view.
///
/// Only catmail's injected scripts ([`html::BRIDGE`] and its event handlers) ever run; the
/// sanitizer strips message scripts and CSP blocks inline scripts. WebKit runs injected
/// scripts even with page JS disabled, whereas WebView2 (`IsScriptEnabled = false`) only
/// runs the initial pass and skips callbacks for height measurement and link interception.
const SCRIPTS: bool = cfg!(windows);

/// Disables Chromium native window occlusion tracking in WebView2, which can misclassify
/// windows as occluded in some VMs and remote desktop sessions and stop painting pages.
#[cfg(windows)]
const NOT_OCCLUDED: &str = "--disable-features=CalculateNativeWinOcclusion";

/// Sets `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` to [`NOT_OCCLUDED`] unless the user already
/// configured custom arguments (appending could clobber a user `--disable-features` flag).
/// Must be called on startup before spawning any threads.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn set_up_webview2() {
    const VAR: &str = "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS";
    if std::env::var_os(VAR).is_none() {
        // SAFETY: Called first in `main` before any worker threads access the environment.
        unsafe { std::env::set_var(VAR, NOT_OCCLUDED) };
    }
}

/// Non-reactive per-window container for active HTML pages and image pacing state.
struct Body {
    /// Page sequence numbers, cached inline/remote images, and pending image requests.
    pages: BodyPages<WebResourceRequest>,
    /// True while [`watch_images`] has an active stall-recovery loop running.
    watching: bool,
}

#[derive(Clone)]
struct Shared(Rc<RefCell<Body>>);

impl Default for Shared {
    fn default() -> Self {
        Shared(Rc::new(RefCell::new(Body {
            pages: BodyPages::new(IMAGES_IN_FLIGHT),
            watching: false,
        })))
    }
}

fn body(w: Window) -> Rc<RefCell<Body>> {
    w.local::<Shared>().with_untracked(|b| b.0.clone())
}

/// Gives `f` mutable access to the window's [`BodyPages`] state.
pub fn with_pages<T>(w: Window, f: impl FnOnce(&mut BodyPages<WebResourceRequest>) -> T) -> T {
    f(&mut body(w).borrow_mut().pages)
}

/// Reports whether `number` matches the currently displayed page, ignoring stale callbacks.
fn is_shown(w: Window, number: u64) -> bool {
    with_pages(w, |p| p.is_shown(number))
}

/// Renders the web view for reactive `page` HTML, reporting content `height`, initial
/// `painted` height, and horizontal scroll state via `sideways`.
///
/// Opens clicked links in the system browser and attaches `sideways.web` as the element ref
/// (do not overwrite `.element_ref(...)` afterward).
pub fn web_view(
    w: Window,
    page: impl Fn() -> Rc<str> + 'static,
    height: impl Fn(f32) + 'static,
    painted: impl Fn(f32) + 'static,
    sideways: Sideways,
) -> WebView {
    // Forward custom-scheme requests from the platform UI thread into the view's async loop.
    let (requests, mut requested) = futures_channel::mpsc::unbounded();
    spawn(async move {
        while let Some(request) = requested.next().await {
            serve_image(w, request);
        }
    });
    // Reload the current HTML if WebKit context menus or drops navigate away from the page.
    // Toggle a trailing newline so the web view sees a distinct HTML string and reloads it.
    let stays = Rc::new(RefCell::new(StaysOnPage::default()));
    let again = signal(false);
    let page = move || {
        let (page, again) = (page(), again.get());
        // Allocate exact capacity for the single copy passed to the web view.
        let mut html = String::with_capacity(page.len() + usize::from(again));
        html.push_str(&page);
        if again {
            html.push('\n');
        }
        html
    };
    let navigated = {
        let stays = stays.clone();
        move |navigation: &WebNavigation| {
            if stays.borrow_mut().navigated(&navigation.url) {
                tracing::warn!(url = %navigation.url, "the message's page was left: showing it again");
                again.update(|a| *a = !*a);
            }
        }
    };
    let web = web_view_html(page, None)
        .on_load_start(navigated.clone())
        .on_load(navigated);
    // Inject image-load observers only when pacing bytes in flight.
    let web = if IMAGES_IN_FLIGHT.is_some() {
        web.injected_java_script_before_content(html::WATCH_IMAGES.to_owned())
    } else {
        web
    };
    web.element_ref(&sideways.web)
        // Isolate untrusted message HTML in incognito mode so no site data hits disk.
        .incognito(true)
        .java_script_enabled(SCRIPTS)
        // Block in-view navigation; links open externally via `FromPage::Open`.
        .allow_navigation::<&str>([])
        .scrollable(false)
        .injected_java_script(html::BRIDGE.to_owned())
        // Requests dropped after the view closes fail cleanly on drop.
        .url_scheme(html::IMAGE_SCHEME, move |request| {
            let _ = requests.unbounded_send(request);
        })
        .on_message(move |message: &str| match FromPage::parse(message) {
            Some(FromPage::Loaded(url)) => image_loaded(w, url),
            Some(FromPage::Painted(number, at)) if is_shown(w, number) => {
                stays.borrow_mut().on_page();
                painted(at);
            }
            Some(FromPage::Height(number, h)) if is_shown(w, number) => {
                stays.borrow_mut().on_page();
                height(h);
            }
            Some(FromPage::Sideways(number, at)) if is_shown(w, number) => sideways.said(at),
            Some(FromPage::Open(url)) if is_openable_link(url) => {
                spawn(open_url(url.to_owned()));
            }
            _ => {}
        })
}

/// Registers an inline CID image for the active page and fulfills any waiting requests.
pub fn add_inline(w: Window, content_id: String, image: Image) {
    let answers = with_pages(w, |p| p.add_inline(content_id, image));
    answer(w, answers);
}

/// Registers newly arrived remote images (cached or fetched) for the active page.
fn add_remote(w: Window, images: Vec<(String, RemoteImage)>) {
    if images.is_empty() {
        return;
    }
    let answers = with_pages(w, |p| p.add_remote(images));
    answer(w, answers);
}

/// Per-URL fetch results passed to `RemoteImages::came`.
pub type Fetched = Vec<(String, Result<RemoteImage, String>)>;

/// Loads any `urls` already present in the engine's remote-image cache.
pub async fn cached_remote_images(urls: Vec<String>) -> Fetched {
    if urls.is_empty() {
        return Vec::new();
    }
    match client().cached_remote_images(urls).await {
        Ok(cached) => cached
            .into_iter()
            .map(|(url, image)| (url, Ok(image)))
            .collect(),
        Err(e) => {
            tracing::warn!(error = %e, "couldn't read the image cache");
            Vec::new()
        }
    }
}

/// Fetches remote image `urls` requested by the user, streaming ready batches to `add`.
/// Returns `false` if `add` cancels early, or `true` once all URLs finish ([`fetch_ended`]).
async fn fetch_remote_images(urls: Vec<String>, mut add: impl FnMut(Fetched) -> bool) -> bool {
    let mut stream = match client().fetch_remote_images(urls.clone()).await {
        Ok(stream) => stream,
        Err(e) => {
            let e = e.to_string();
            return add(urls.into_iter().map(|url| (url, Err(e.clone()))).collect());
        }
    };
    while let Some(first) = stream.next().await {
        let ready = std::iter::from_fn(|| stream.next_ready());
        let fetched = std::iter::once(first)
            .chain(ready)
            .map(|(url, image)| {
                let image = image.map_err(|e| {
                    tracing::debug!(%url, error = %e, "remote image not loaded");
                    e.to_string()
                });
                (url, image)
            })
            .collect();
        if !add(fetched) {
            return false;
        }
    }
    true
}

/// Reports a toast error if the user-requested image fetch failed completely.
fn fetch_ended(w: Window, result: Result<(), String>) {
    if let Err(error) = result {
        notify(
            w,
            Level::Error,
            i18n::key("error.load_remote_images").arg("error", error.to_string()),
        );
    }
}

/// Adapter giving shared remote-image helpers access to a view's [`RemoteImages`] state
/// (reader pane for the open message, or composer for its quote).
pub trait RemoteImagesAt: Copy + 'static {
    /// Returns the owning window.
    fn window(self) -> Window;
    /// Reports whether the target page is still displayed.
    fn wanted(self) -> bool;
    /// Mutates the view's [`RemoteImages`] state, returning `None` if no longer active.
    fn update<T>(self, f: impl FnOnce(&mut RemoteImages) -> T) -> Option<T>;
}

/// Starts fetching blocked remote images on the window scope so the task outlives the
/// triggering [`remote_images_button`], which disappears when loading completes.
/// Returns `None` if no URLs need fetching.
pub fn show_remote_images(at: impl RemoteImagesAt) -> Option<Spawned<()>> {
    let urls = at.update(RemoteImages::start).flatten()?;
    Some(at.window().spawn(async move {
        if fetch_remote_images(urls, |fetched| add_remote_images(at, fetched)).await
            && let Some(result) = at.update(RemoteImages::ended)
        {
            fetch_ended(at.window(), result);
        }
    }))
}

/// Feeds arriving cached or fetched remote images into `at`; returns `false` if the page
/// changed and no longer wants them.
pub fn add_remote_images(at: impl RemoteImagesAt, fetched: Fetched) -> bool {
    if !at.wanted() {
        return false;
    }
    if fetched.is_empty() {
        return true;
    }
    add_remote(
        at.window(),
        at.update(|r| r.came(fetched)).unwrap_or_default(),
    );
    true
}

/// Renders the "Show remote images" toolbar button when `offered` is `Some`; disabled while
/// loading (`Some(true)`).
pub fn remote_images_button(
    offered: impl Fn() -> Option<bool> + Copy + 'static,
    size: Size,
    press: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    when(
        move || offered().is_some(),
        move || {
            icon_button(
                || Icon::Photo,
                i18n::key("command.show_remote_images"),
                move || offered() == Some(false),
                size,
                press,
            )
        },
    )
}

/// Queues a `catmail-image:` request and responds immediately if data is ready and pacing
/// allows (`BodyPages::request`).
fn serve_image(w: Window, request: WebResourceRequest) {
    let url = request.url().to_owned();
    let answers = with_pages(w, |p| p.request(&url, request));
    answer(w, answers);
}

/// Marks `url` as finished in the page and dispatches the next paced image requests.
fn image_loaded(w: Window, url: &str) {
    let answers = with_pages(w, |p| p.loaded(url));
    answer(w, answers);
}

/// Sends ready image responses to the web view and starts stall monitoring if any wait.
fn answer(w: Window, answers: Vec<(WebResourceRequest, Image)>) {
    for (request, image) in answers {
        let resource = WebResource::new(image.mime_type().clone(), image.bytes().clone());
        request.respond(resource);
    }
    watch_images(w);
}

/// Polls every [`UNSTICK_AFTER`] while images are paced back and flushes stalled entries if
/// the page fails to report image loads (`BodyPages::unstick`). Runs at most one loop.
fn watch_images(w: Window) {
    {
        let body = body(w);
        let mut body = body.borrow_mut();
        if body.watching || !body.pages.holds_back() {
            return;
        }
        body.watching = true;
    }
    w.spawn(async move {
        loop {
            let progress = with_pages(w, |p| p.progress());
            timer(UNSTICK_AFTER).await;
            let answers = {
                let body = body(w);
                let mut body = body.borrow_mut();
                if !body.pages.holds_back() {
                    body.watching = false;
                    return;
                }
                body.pages.unstick(progress)
            };
            if !answers.is_empty() {
                tracing::warn!("the page didn't say its images came; sending the rest");
            }
            answer(w, answers);
        }
    });
}

/// Theme background shown behind the web view before the page paints (WebKit defaults to
/// white).
pub fn background(dark: bool) -> AdaptiveColor {
    let background = theme().background;
    let color = if dark {
        background.dark
    } else {
        background.light
    };
    AdaptiveColor {
        light: color,
        dark: color,
    }
}

/// Builds the page color configuration, adding dark-mode palette recoloring when `dark` is
/// true.
pub fn appearance(dark: bool) -> Appearance {
    Appearance {
        light: colors(false),
        dark: dark.then(|| DarkAppearance {
            palette: palette(),
            colors: colors(true),
        }),
    }
}

fn palette() -> DarkPalette {
    let rgb = |c: AdaptiveColor| {
        let c = c.dark.to_rgb();
        [c.r, c.g, c.b].map(|v| (v * 255.0).round() as u8)
    };
    DarkPalette {
        background: rgb(theme().background),
        foreground: rgb(theme().foreground),
    }
}

fn colors(dark: bool) -> Colors {
    let pick = |c: AdaptiveColor| if dark { c.dark } else { c.light }.to_hex();
    Colors {
        foreground: pick(theme().foreground),
        background: pick(theme().background),
        link: pick(crate::shell::theme::link()),
        selection: pick(crate::shell::theme::selection()),
    }
}
