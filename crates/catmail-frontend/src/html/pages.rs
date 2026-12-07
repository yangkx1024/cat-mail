//! Manages sequential message pages and image requests for the reader web view.
//!
//! - Each page gets a unique sequence number so late events from replaced pages are
//!   ignored.
//! - Image URLs use [`IMAGE_SCHEME`](super::IMAGE_SCHEME) so the web view requests bytes
//!   directly without reloading the page or copying data into scripts or `data:` URLs.
//! - Responses are held until cached or requested, and throttled through `pacer` where
//!   needed.

use std::collections::HashMap;

use catmail_core::html::{Image, RemoteImage, Served, ServedImage};

use super::pacer::Pacer;
use super::page::{Appearance, IMAGE_ORIGIN, blank_page, body_page};

/// Extracts `(page_number, image)` from a [`IMAGE_SCHEME`](super::IMAGE_SCHEME) URL
/// (`catmail-image://app/<page>/<path>`), or `None` for other URLs.
fn image_of(url: &str) -> Option<(u64, ServedImage)> {
    let (page, path) = url.strip_prefix(IMAGE_ORIGIN)?.split_once('/')?;
    if !page.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((page.parse().ok()?, ServedImage::from_path(path)?))
}

/// Tracks numbered HTML pages and pending web-view image requests (`R`) for the active
/// message.
///
/// Page numbers let the reader discard late requests and messages from previous pages.
/// Requests are answered by returning `(R, Image)` pairs; discarded requests are dropped.
pub struct BodyPages<R> {
    /// Loaded inline parts keyed by Content-ID, shared between the reader page and browser
    /// export.
    inline: HashMap<String, Image>,
    /// Available remote images (fetched or cached) keyed by URL.
    remote: HashMap<String, Image>,
    /// Sequence number of the currently active page.
    shown: u64,
    /// Requests from the active page waiting for image data (e.g. blocked remote images).
    waiting: Vec<(ServedImage, R)>,
    /// Ready images awaiting dispatch to the web view.
    pacer: Pacer<ServedImage, R>,
    /// Unanswered requests from the previous page, kept alive until the new page issues
    /// its first image request so the old page does not show broken images before painting.
    replaced: Vec<R>,
}

impl<R> BodyPages<R> {
    /// Creates a page manager with an optional `in_flight` byte cap for pacing image
    /// responses.
    pub fn new(in_flight: Option<usize>) -> Self {
        Self {
            inline: HashMap::new(),
            remote: HashMap::new(),
            shown: 0,
            waiting: Vec::new(),
            pacer: Pacer::new(in_flight),
            replaced: Vec::new(),
        }
    }

    pub fn is_shown(&self, number: u64) -> bool {
        self.shown == number
    }

    /// Clears cached inline and remote images when switching messages. Pending requests
    /// from the old page stay unanswered until the next page replaces it on screen.
    pub fn forget_message(&mut self) {
        self.inline.clear();
        self.remote.clear();
    }

    /// Generates a numbered body page, returning [`Served`] with any remaining uncached
    /// remote image URLs.
    pub fn page(
        &mut self,
        html: Option<&str>,
        text: Option<&str>,
        appearance: &Appearance,
    ) -> Served {
        let number = self.next();
        let mut served = body_page(number, html, text, appearance);
        served
            .remote_urls
            .retain(|url| !self.remote.contains_key(url));
        served
    }

    /// Generates an empty numbered page to keep the web process warm while no message is
    /// open.
    pub fn blank(&mut self, appearance: &Appearance) -> String {
        let number = self.next();
        blank_page(number, appearance)
    }

    /// Advances the active page number and moves pending requests into `replaced`.
    fn next(&mut self) -> u64 {
        self.shown += 1;
        let waiting = std::mem::take(&mut self.waiting)
            .into_iter()
            .map(|(_, r)| r);
        self.replaced = waiting.chain(self.pacer.clear()).collect();
        self.shown
    }

    /// Resolves `url` if it belongs to the active page, returning `None` for stale or
    /// external URLs.
    fn shown_image(&self, url: &str) -> Option<ServedImage> {
        image_of(url)
            .filter(|(page, _)| *page == self.shown)
            .map(|(_, image)| image)
    }

    /// Registers a web view image request for `url` and returns any ready responses.
    /// Requests for stale or unrecognized URLs are dropped.
    #[must_use]
    pub fn request(&mut self, url: &str, request: R) -> Vec<(R, Image)> {
        let Some(image) = self.shown_image(url) else {
            return Vec::new();
        };
        self.replaced.clear();
        self.waiting.push((image, request));
        self.arrived()
    }

    /// Marks `url` as loaded (or failed) on the active page and returns any newly
    /// unblocked responses.
    #[must_use]
    pub fn loaded(&mut self, url: &str) -> Vec<(R, Image)> {
        match self.shown_image(url) {
            Some(image) => self.pacer.loaded(&image),
            None => Vec::new(),
        }
    }

    /// Returns the pacer progress counter for [`unstick`](Self::unstick).
    pub fn progress(&self) -> u64 {
        self.pacer.progress()
    }

    /// Returns `true` when ready images are waiting behind in-flight ones.
    pub fn holds_back(&self) -> bool {
        self.pacer.holds_back()
    }

    /// Unsticks the pacer if `progress` has not changed while images wait.
    #[must_use]
    pub fn unstick(&mut self, progress: u64) -> Vec<(R, Image)> {
        self.pacer.unstick(progress)
    }

    fn image(&self, image: &ServedImage) -> Option<&Image> {
        match image {
            ServedImage::Inline(content_id) => self.inline.get(content_id),
            ServedImage::Remote(url) => self.remote.get(url),
        }
    }

    pub fn has_inline(&self, content_id: &str) -> bool {
        self.inline.contains_key(content_id)
    }

    /// Returns loaded inline parts keyed by Content-ID.
    pub fn inline(&self) -> &HashMap<String, Image> {
        &self.inline
    }

    /// Stores a loaded inline part and returns any unblocked requests.
    #[must_use]
    pub fn add_inline(&mut self, content_id: String, image: Image) -> Vec<(R, Image)> {
        self.inline.insert(content_id, image);
        self.arrived()
    }

    #[cfg(test)]
    fn shows_remote(&self, url: &str) -> bool {
        self.remote.contains_key(url)
    }

    /// Stores fetched or cached remote images and returns any unblocked requests.
    #[must_use]
    pub fn add_remote(&mut self, images: Vec<(String, RemoteImage)>) -> Vec<(R, Image)> {
        for (url, image) in images {
            let image = Image::new(&image.mime_type, image.bytes);
            self.remote.insert(url, image);
        }
        self.arrived()
    }

    /// Moves newly satisfied waiting requests to the pacer in request order and
    /// dispatches within budget.
    fn arrived(&mut self) -> Vec<(R, Image)> {
        for (image, request) in std::mem::take(&mut self.waiting) {
            match self.image(&image).cloned() {
                Some(found) => self.pacer.queue(image, request, found),
                None => self.waiting.push((image, request)),
            }
        }
        self.pacer.send()
    }
}

/// Tracks blocked remote images and fetch state for the "Show remote images" button.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteImages {
    blocked: Vec<String>,
    /// Active fetch state: `(any_succeeded, first_error)` while loading.
    fetch: Option<(bool, Option<String>)>,
}

impl RemoteImages {
    /// Initializes blocked URLs from a newly built page (`Served::remote_urls`).
    pub fn new(blocked: Vec<String>) -> Self {
        RemoteImages {
            blocked,
            fetch: None,
        }
    }

    /// Updates `blocked` when the same message is re-rendered (e.g. theme change) while
    /// preserving any in-flight fetch.
    pub fn again(&mut self, blocked: Vec<String>) {
        self.blocked = blocked;
    }

    /// Returns `Some(in_flight)` if blocked images remain (to disable the button while
    /// fetching), or `None` if all are shown.
    pub fn offered(&self) -> Option<bool> {
        (!self.blocked.is_empty()).then_some(self.fetch.is_some())
    }

    /// Starts a remote-image fetch if none is running and blocked URLs remain.
    pub fn start(&mut self) -> Option<Vec<String>> {
        if self.fetch.is_some() || self.blocked.is_empty() {
            return None;
        }
        self.fetch = Some((false, None));
        Some(self.blocked.clone())
    }

    /// Processes a batch of fetched or cached image results and returns successfully
    /// loaded images.
    pub fn came<I>(&mut self, batch: Vec<(String, Result<I, String>)>) -> Vec<(String, I)> {
        let mut shown = Vec::new();
        for (url, image) in batch {
            match image {
                Ok(image) => {
                    self.blocked.retain(|blocked| *blocked != url);
                    shown.push((url, image));
                }
                Err(e) => {
                    if let Some((_, error)) = &mut self.fetch {
                        error.get_or_insert(e);
                    }
                }
            }
        }
        if let Some((came, _)) = &mut self.fetch {
            *came |= !shown.is_empty();
        }
        shown
    }

    /// Finishes the fetch. If some images loaded, failed ones stay blank; if all failed,
    /// keeps them blocked and returns the first error to retry.
    pub fn ended(&mut self) -> Result<(), String> {
        match self.fetch.take() {
            Some((false, Some(error))) => Err(error),
            _ => {
                self.blocked.clear();
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html::IMAGE_SCHEME;
    use crate::html::page::tests::light;

    fn png(bytes: &[u8]) -> Image {
        Image::new("image/png", bytes)
    }

    fn remote(url: &str, bytes: &[u8]) -> (String, RemoteImage) {
        let image = RemoteImage {
            mime_type: "image/gif".into(),
            bytes: bytes.to_vec(),
        };
        (url.to_owned(), image)
    }

    /// Extracts every `img src` attribute value from a [`Served`] HTML page.
    fn image_urls(page: &Served) -> Vec<String> {
        page.html
            .split(" src=\"")
            .skip(1)
            .map(|rest| rest[..rest.find('"').unwrap()].to_owned())
            .collect()
    }

    /// Extracts `(request, bytes)` pairs from answered requests.
    fn answered(answers: Vec<(&'static str, Image)>) -> Vec<(&'static str, Vec<u8>)> {
        answers
            .into_iter()
            .map(|(request, image)| (request, image.bytes().to_vec()))
            .collect()
    }

    const HTML: &str =
        r#"<img src="cid:logo@x"><img src="https://x/a.gif"><img src="CID:logo%40x">"#;

    #[test]
    fn the_page_refers_to_its_images_by_the_readers_urls() {
        let mut images = BodyPages::<()>::new(None);
        images.blank(&light());
        let page = images.page(Some(HTML), None, &light());
        assert!(images.is_shown(2));
        assert_eq!(
            image_urls(&page),
            [
                "catmail-image://app/2/cid/logo%40x",
                "catmail-image://app/2/remote/https%3A%2F%2Fx%2Fa.gif",
                "catmail-image://app/2/cid/logo%40x",
            ]
        );
        assert_eq!(page.remote_urls, ["https://x/a.gif"]);
        let csp = format!("img-src data: {IMAGE_SCHEME}:;");
        assert!(page.html.contains(&csp), "{}", page.html);
    }

    #[test]
    fn a_request_is_answered_once_its_image_is_here() {
        let mut images = BodyPages::new(None);
        let page = images.page(Some(HTML), None, &light());
        let [logo, gif, logo_again] = <[String; 3]>::try_from(image_urls(&page)).unwrap();

        assert!(images.request(&logo, "logo").is_empty());
        assert!(images.request(&gif, "gif").is_empty());
        assert_eq!(
            answered(images.add_inline("logo@x".into(), png(b"hi"))),
            [("logo", b"hi".to_vec())]
        );
        // Already loaded.
        assert_eq!(
            answered(images.request(&logo_again, "logo again")),
            [("logo again", b"hi".to_vec())]
        );

        // Unused inline parts answer nothing; remote images wait until fetched or cached.
        assert!(images.add_inline("other@x".into(), png(b"no")).is_empty());
        assert_eq!(
            answered(images.add_remote(vec![remote("https://x/a.gif", b"gif")])),
            [("gif", b"gif".to_vec())]
        );
        assert!(images.shows_remote("https://x/a.gif"));
        // Re-rendering the same message reports no uncached remote URLs.
        assert!(
            images
                .page(Some(HTML), None, &light())
                .remote_urls
                .is_empty()
        );
    }

    #[test]
    fn remote_images_are_offered_until_they_come() {
        let ok = |url: &str| (url.to_owned(), Ok(()));
        let failed = |url: &str| (url.to_owned(), Err::<(), _>(format!("{url} failed")));
        let urls = |list: &[&str]| list.iter().map(|u| u.to_string()).collect::<Vec<_>>();
        let mut remote = RemoteImages::new(Vec::new());
        assert_eq!(remote.offered(), None);
        assert_eq!(remote.start(), None);

        let mut remote = RemoteImages::new(urls(&["a", "b", "c"]));
        assert_eq!(remote.offered(), Some(false));
        // Loaded from cache before any user request.
        assert_eq!(remote.came(vec![ok("a")]).len(), 1);
        assert_eq!(remote.start(), Some(urls(&["b", "c"])));
        assert_eq!(remote.offered(), Some(true));
        assert_eq!(remote.start(), None, "on their way");
        // All failed: keep offering the button and report the error.
        assert!(remote.came(vec![failed("b"), failed("c")]).is_empty());
        assert_eq!(remote.ended(), Err("b failed".into()));
        assert_eq!(remote.offered(), Some(false));
        // Partial success: failed images remain blank.
        assert!(remote.start().is_some());
        assert!(remote.came(vec![failed("c")]).is_empty());
        assert_eq!(remote.came(vec![ok("b")]), [("b".to_owned(), ())]);
        assert_eq!(remote.ended(), Ok(()));
        assert_eq!(remote.offered(), None);
    }

    #[test]
    fn a_page_made_again_keeps_the_fetch_on_its_way() {
        let mut remote = RemoteImages::new(vec!["a".into(), "b".into()]);
        assert!(remote.start().is_some());
        // Appearance changed while fetching: same blocked URLs remain.
        remote.again(vec!["a".into(), "b".into()]);
        assert_eq!(remote.offered(), Some(true));
        assert!(
            remote
                .came(vec![("a".to_owned(), Err::<(), _>("gone".to_owned()))])
                .is_empty()
        );
        assert!(
            remote
                .came(vec![("b".to_owned(), Err::<(), _>("gone".to_owned()))])
                .is_empty()
        );
        assert_eq!(remote.ended(), Err("gone".into()));
        assert_eq!(remote.offered(), Some(false), "offered again");
    }

    #[test]
    fn a_page_made_again_gets_the_images_at_once() {
        let mut images = BodyPages::new(None);
        images.page(Some(HTML), None, &light());
        assert!(images.add_inline("logo@x".into(), png(b"hi")).is_empty());
        assert!(
            images
                .add_remote(vec![remote("https://x/a.gif", b"gif")])
                .is_empty()
        );

        // Re-render in a different appearance.
        let page = images.page(Some(HTML), None, &light());
        for url in image_urls(&page) {
            assert_eq!(images.request(&url, ()).len(), 1, "{url}");
        }
    }

    #[test]
    fn only_the_page_shown_is_answered() {
        let mut images = BodyPages::new(None);
        let old = images.page(Some(HTML), None, &light());
        let old = image_urls(&old);
        assert!(images.request(&old[0], "old").is_empty());

        images.forget_message();
        // Hold unanswered requests while the old page remains visible.
        images.blank(&light());
        assert_eq!(images.replaced, ["old"]);
        let new = images.page(Some(HTML), None, &light());
        let new = image_urls(&new);
        assert!(images.request(&new[0], "new").is_empty());
        // Old page is gone; ignore late requests from it.
        assert!(images.replaced.is_empty());
        assert!(images.request(&old[2], "late").is_empty());
        assert_eq!(
            answered(images.add_inline("logo@x".into(), png(b"hi"))),
            [("new", b"hi".to_vec())]
        );
        assert!(!images.has_inline("other@x"));
        assert!(images.waiting.is_empty());
        assert!(!images.is_shown(1));
    }

    #[test]
    fn another_message_forgets_the_images_of_the_one_before() {
        let mut images = BodyPages::<()>::new(None);
        images.page(Some(HTML), None, &light());
        assert!(images.add_inline("logo@x".into(), png(b"hi")).is_empty());
        assert!(
            images
                .add_remote(vec![remote("https://x/a.gif", b"gif")])
                .is_empty()
        );

        images.forget_message();
        assert!(!images.has_inline("logo@x"));
        assert!(images.inline().is_empty());
        assert!(!images.shows_remote("https://x/a.gif"));
        let page = images.page(Some(HTML), None, &light());
        assert!(images.request(&image_urls(&page)[0], ()).is_empty());
    }

    #[test]
    fn urls_the_reader_didnt_write_are_dropped() {
        let mut images = BodyPages::new(None);
        images.page(Some(HTML), None, &light());
        assert!(images.add_inline("logo@x".into(), png(b"hi")).is_empty());
        for url in [
            "catmail-image://app/1/cid/",
            "catmail-image://app/1/",
            "catmail-image://app/x/cid/logo%40x",
            "catmail-image://app/+1/cid/logo%40x",
            "catmail-image://app//cid/logo%40x",
            "catmail-image://other/1/cid/logo%40x",
            "catmail-image://1/cid/logo%40x",
            "catmail-image:1/cid/logo%40x",
            "catmail-image://app/1/file/%2Fetc%2Fpasswd",
            "other://app/1/cid/logo%40x",
            "catmail-image://app/1",
        ] {
            assert!(images.request(url, ()).is_empty(), "{url}");
        }
        assert!(images.waiting.is_empty());
    }

    /// Builds a page with `n` cached remote images of `size` bytes and a `size`-byte
    /// pacing limit.
    fn photos(n: usize, size: usize) -> (BodyPages<usize>, Vec<String>) {
        let mut images = BodyPages::new(Some(size));
        let html: String = (0..n)
            .map(|i| format!(r#"<img src="https://x/{i}.jpg">"#))
            .collect();
        let page = images.page(Some(&html), None, &light());
        let fetched = (0..n).map(|i| remote(&format!("https://x/{i}.jpg"), &vec![0; size]));
        assert!(images.add_remote(fetched.collect()).is_empty());
        (images, image_urls(&page))
    }

    fn requests<R>(answers: Vec<(R, Image)>) -> Vec<R> {
        answers.into_iter().map(|(request, _)| request).collect()
    }

    #[test]
    fn images_go_in_the_order_asked_as_the_page_takes_them() {
        let (mut images, urls) = photos(3, 100);
        let sent: Vec<usize> = (0..3)
            .flat_map(|i| requests(images.request(&urls[i], i)))
            .collect();
        assert_eq!(sent, [0]);
        assert!(images.holds_back());

        // Ignore load events for other pages or non-reader URLs.
        assert!(
            images
                .loaded(&urls[0].replace("/app/1/", "/app/0/"))
                .is_empty()
        );
        assert!(images.loaded("data:image/png;base64,aGk=").is_empty());
        assert_eq!(requests(images.loaded(&urls[0])), [1]);
        assert_eq!(requests(images.loaded(&urls[1])), [2]);

        let progress = images.progress();
        assert!(images.unstick(progress).is_empty(), "nothing held back");
    }

    #[test]
    fn a_new_page_gives_back_what_the_last_was_still_to_get() {
        let (mut images, urls) = photos(2, 100);
        assert_eq!(requests(images.request(&urls[0], 0)), [0]);
        assert!(images.request(&urls[1], 1).is_empty());

        // Re-render in another appearance: the old page keeps its request while the new
        // page starts clean.
        let page = images.page(Some(r#"<img src="https://x/1.jpg">"#), None, &light());
        assert_eq!(images.replaced, [1]);
        assert!(!images.holds_back());
        assert_eq!(requests(images.request(&image_urls(&page)[0], 7)), [7]);
    }
}
