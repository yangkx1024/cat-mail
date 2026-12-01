//! The pages the reader's one web view shows, one after another, and their images: the
//! open message's inline parts as they load, and its remote images, cached or asked for.
//! A page refers to them by URLs of the reader's own scheme ([`IMAGE_SCHEME`](super::IMAGE_SCHEME)), and the
//! web view asks the reader for each, answered once the image is here (where the web
//! view needs it, a few at a time: [`pacer`](super::pacer)). A page shown never loads
//! again for them (it would lose its place), and its images are never copied into a
//! script or a `data:` URL: the web view reads the bytes as they are.

use std::collections::HashMap;

use catmail_core::html::{Image, RemoteImage, Served, ServedImage};

use super::pacer::Pacer;
use super::page::{Appearance, IMAGE_ORIGIN, blank_page, body_page};

/// The page that asks for `url`, and what it asks for; `None` for a URL the reader didn't
/// write: `catmail-image://app/<page>/<path>` ([`IMAGE_SCHEME`](super::IMAGE_SCHEME)).
fn image_of(url: &str) -> Option<(u64, ServedImage)> {
    let (page, path) = url.strip_prefix(IMAGE_ORIGIN)?.split_once('/')?;
    if !page.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((page.parse().ok()?, ServedImage::from_path(path)?))
}

/// The pages made for the web view, numbered (what a page says and its images' URLs carry
/// the number, so what an earlier one says late is told apart), the open message's
/// images, and the requests of the page shown. A request (`R`, the web view's) is
/// answered by returning it with its image; one dropped is never answered.
pub struct BodyPages<R> {
    /// Its inline parts loaded so far, by Content-ID: in its page, and in the browser's.
    inline: HashMap<String, Image>,
    /// The remote images shown (fetched, or from the cache), by URL.
    remote: HashMap<String, Image>,
    /// The number of the page shown, made last.
    shown: u64,
    /// The requests of the page shown waiting for an image that hasn't come yet: one for a
    /// remote image waits until the user asks for those of the message.
    waiting: Vec<(ServedImage, R)>,
    /// Those whose image is here, sent as the page takes them.
    pacer: Pacer<ServedImage, R>,
    /// Those of the page the shown one replaced, unanswered: it stays on screen until the
    /// new one paints, and a request failed would show a broken image there. They go once
    /// the new page asks for an image (the old one has gone by then).
    replaced: Vec<R>,
}

impl<R> BodyPages<R> {
    /// With at most `in_flight` bytes of images on their way to the page at once, or no
    /// limit (`pacer`).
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

    /// Another message is opened: the images of the one before go. Its page stays shown
    /// until the next one's paints, so what it waits for keeps waiting, unanswered.
    pub fn forget_message(&mut self) {
        self.inline.clear();
        self.remote.clear();
    }

    /// The page of the open message's body (its sanitized HTML, or the plain text when it
    /// has none), shown from now on, with the remote images it refers to that aren't shown
    /// yet (the cached ones show at once, the others when the user asks) and whether it is
    /// dark (on a dark reader, unless the message's colors can't be moved).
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

    /// A page with nothing in it, shown from now on while no message is: the web view's
    /// web process is running when one opens.
    pub fn blank(&mut self, appearance: &Appearance) -> String {
        let number = self.next();
        blank_page(number, appearance)
    }

    /// The number of a page about to be made, which is the one shown from now on.
    fn next(&mut self) -> u64 {
        self.shown += 1;
        let waiting = std::mem::take(&mut self.waiting)
            .into_iter()
            .map(|(_, r)| r);
        self.replaced = waiting.chain(self.pacer.clear()).collect();
        self.shown
    }

    /// The image `url` of the page shown, or `None` for one of another page or a URL the
    /// reader didn't write.
    fn shown_image(&self, url: &str) -> Option<ServedImage> {
        image_of(url)
            .filter(|(page, _)| *page == self.shown)
            .map(|(_, image)| image)
    }

    /// The page asks for its image `url`: answered once the image is here, in its turn. A
    /// request of another page, or for a URL the reader didn't write, is dropped.
    #[must_use]
    pub fn request(&mut self, url: &str, request: R) -> Vec<(R, Image)> {
        let Some(image) = self.shown_image(url) else {
            return Vec::new();
        };
        self.replaced.clear();
        self.waiting.push((image, request));
        self.arrived()
    }

    /// The page says its image `url` has come (or failed): what is next goes.
    #[must_use]
    pub fn loaded(&mut self, url: &str) -> Vec<(R, Image)> {
        match self.shown_image(url) {
            Some(image) => self.pacer.loaded(&image),
            None => Vec::new(),
        }
    }

    /// How far the images have come ([`unstick`](Self::unstick)).
    pub fn progress(&self) -> u64 {
        self.pacer.progress()
    }

    /// Whether images that are here wait for those on their way: never with no limit.
    pub fn holds_back(&self) -> bool {
        self.pacer.holds_back()
    }

    /// If no image has come since `progress` while some are held back, sends the rest
    /// anyway: a page that never says one came would get no more.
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

    /// The inline parts loaded, by Content-ID.
    pub fn inline(&self) -> &HashMap<String, Image> {
        &self.inline
    }

    /// An inline part of the open message has loaded: the requests to answer now.
    #[must_use]
    pub fn add_inline(&mut self, content_id: String, image: Image) -> Vec<(R, Image)> {
        self.inline.insert(content_id, image);
        self.arrived()
    }

    #[cfg(test)]
    fn shows_remote(&self, url: &str) -> bool {
        self.remote.contains_key(url)
    }

    /// Remote images of the open message came (fetched, or from the cache), by URL: the
    /// requests to answer now.
    #[must_use]
    pub fn add_remote(&mut self, images: Vec<(String, RemoteImage)>) -> Vec<(R, Image)> {
        for (url, image) in images {
            let image = Image::new(&image.mime_type, image.bytes);
            self.remote.insert(url, image);
        }
        self.arrived()
    }

    /// The requests waiting for images that are here now go to the pacer, in the order
    /// they were made: those to answer now.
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

/// The remote images of the page shown that aren't shown yet, and whether they are being
/// fetched: what "Show remote images" offers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteImages {
    blocked: Vec<String>,
    /// Being fetched: whether one has come since, and why the first that failed did.
    fetch: Option<(bool, Option<String>)>,
}

impl RemoteImages {
    /// Those of a page just made (`Served::remote_urls`).
    pub fn new(blocked: Vec<String>) -> Self {
        RemoteImages {
            blocked,
            fetch: None,
        }
    }

    /// The same message's page made again (in another appearance), `blocked` those of its
    /// remote images not shown: a fetch on its way goes on, and says how it went.
    pub fn again(&mut self, blocked: Vec<String>) {
        self.blocked = blocked;
    }

    /// Whether some are blocked, and if so whether they are coming: the button, dimmed
    /// while they come.
    pub fn offered(&self) -> Option<bool> {
        (!self.blocked.is_empty()).then_some(self.fetch.is_some())
    }

    /// The user asked for them: those to fetch, unless they are on their way already.
    pub fn start(&mut self) -> Option<Vec<String>> {
        if self.fetch.is_some() || self.blocked.is_empty() {
            return None;
        }
        self.fetch = Some((false, None));
        Some(self.blocked.clone())
    }

    /// What came (fetched, or from the cache), each image or why it couldn't be had: those
    /// to show.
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

    /// The fetch is over. Those that failed while others came stay blank; if none came
    /// and one failed, they stay blocked, to try again, and this says why.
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

    /// The URLs of the images a page refers to, as written.
    fn image_urls(page: &Served) -> Vec<String> {
        page.html
            .split(" src=\"")
            .skip(1)
            .map(|rest| rest[..rest.find('"').unwrap()].to_owned())
            .collect()
    }

    /// The requests answered (named by the test) and the bytes they got.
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
        // Here already.
        assert_eq!(
            answered(images.request(&logo_again, "logo again")),
            [("logo again", b"hi".to_vec())]
        );

        // A part the page doesn't show answers nothing; the remote image waits until it is
        // fetched (the user asked) or found cached.
        assert!(images.add_inline("other@x".into(), png(b"no")).is_empty());
        assert_eq!(
            answered(images.add_remote(vec![remote("https://x/a.gif", b"gif")])),
            [("gif", b"gif".to_vec())]
        );
        assert!(images.shows_remote("https://x/a.gif"));
        // Made again, it has none to fetch.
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
        // From the cache, before anyone asked.
        assert_eq!(remote.came(vec![ok("a")]).len(), 1);
        assert_eq!(remote.start(), Some(urls(&["b", "c"])));
        assert_eq!(remote.offered(), Some(true));
        assert_eq!(remote.start(), None, "on their way");
        // None could be had: offered again, saying why.
        assert!(remote.came(vec![failed("b"), failed("c")]).is_empty());
        assert_eq!(remote.ended(), Err("b failed".into()));
        assert_eq!(remote.offered(), Some(false));
        // One came, one failed: that one stays blank.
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
        // The appearance changed meanwhile: the same two, still blocked.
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

        // In another appearance.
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
        // Kept, unanswered, while the old page is still on screen.
        images.blank(&light());
        assert_eq!(images.replaced, ["old"]);
        let new = images.page(Some(HTML), None, &light());
        let new = image_urls(&new);
        assert!(images.request(&new[0], "new").is_empty());
        // The old page has gone; late, from it.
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

    /// A page of `n` remote images, each `size` bytes and here, with a limit of `size` on
    /// their way: one at a time.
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

        // Of another page, or not the reader's: nothing goes.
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

        // The same message in another appearance: the old page keeps its request, and the
        // new one starts with nothing on its way.
        let page = images.page(Some(r#"<img src="https://x/1.jpg">"#), None, &light());
        assert_eq!(images.replaced, [1]);
        assert!(!images.holds_back());
        assert_eq!(requests(images.request(&image_urls(&page)[0], 7)), [7]);
    }
}
