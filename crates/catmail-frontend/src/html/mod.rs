//! What the reader does with a message's sanitized HTML (`MessageBody::html`): which
//! images it shows, which links it opens, and the page "Open in browser" writes.
//!
//! The engine has already removed scripts, styles that load resources and dangerous
//! links, but leaves image URLs alone. Loading a remote image tells the sender the
//! message was read (and from where), so only images carried by the message itself are
//! shown (inline parts, `cid:`, and `data:` URLs) until the user asks for the remote
//! ones of a message (`catmail_core::html::serve_images`). The page the reader shows a
//! body as is `page`'s, and the reader serves its images ([`BodyPages`]).

mod pacer;
mod page;
mod pages;
mod sideways;

pub use page::{
    Appearance, BRIDGE, Colors, DarkAppearance, FromPage, IMAGE_SCHEME, MIN_HEIGHT, WATCH_IMAGES,
    scroll_sideways, tall_enough,
};
pub use pages::{BodyPages, RemoteImages};
pub use sideways::Sideways;

use std::collections::HashMap;

use catmail_core::html::{Image, embed_inline_images, escape};

/// Content-Security-Policy of the browser page: nothing may load except the images
/// embedded in the page and its inline styles. Browsers ignore `cid:`, so inline parts are
/// embedded as `data:` URLs first.
const BROWSER_CSP: &str = "default-src 'none'; img-src data:; style-src 'unsafe-inline'";

/// Links that are handed to the system: web pages and new mail. The sanitizer also lets
/// `cid:` links through, which point into the message and lead nowhere outside it.
pub fn is_openable_link(url: &str) -> bool {
    url.split_once(':').is_some_and(|(scheme, _)| {
        ["http", "https", "mailto"]
            .iter()
            .any(|s| scheme.eq_ignore_ascii_case(s))
    })
}

/// Keeps a web view on the pages it is given (loaded as HTML: at `about:blank` in WebKit,
/// at a `data:` URL holding the page in WebView2, which pages themselves can't navigate
/// to). nsh lets a Rust app's web view go anywhere, and [`BRIDGE`] only stops what the
/// page sees: the rest (whatever WebKit's own menus and drops do) still mustn't show a
/// remote page in the reader, without its CSP. Told where the view is going, it says when
/// to load the page again, which puts it back (or stops what started).
#[derive(Debug, Default)]
pub struct StaysOnPage {
    /// The page is loading again: until it is back, where the view says it is may be
    /// where it went, and loading it once more would only start over.
    returning: bool,
}

impl StaysOnPage {
    /// The view started or finished loading `url`: true when the page must be loaded
    /// again.
    pub fn navigated(&mut self, url: &str) -> bool {
        // Empty before anything has loaded.
        if url.is_empty() || url == "about:blank" || url.starts_with("data:") {
            return false;
        }
        !std::mem::replace(&mut self.returning, true)
    }

    /// The page shown said something ([`BRIDGE`]): it is back. Not when it has finished
    /// loading, which a remote image the user hasn't asked for holds off for good.
    pub fn on_page(&mut self) {
        self.returning = false;
    }
}

/// A standalone HTML page showing the message in a browser: inline images embedded, and
/// a CSP so the browser doesn't load the remote content the reader blocks.
pub fn browser_page(title: &str, html: &str, inline: HashMap<String, Image>) -> String {
    format!(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{BROWSER_CSP}\">\
         <meta name=\"referrer\" content=\"no-referrer\">\
         <title>{}</title></head>\n<body>\n{}\n</body></html>\n",
        escape(title),
        embed_inline_images(html, inline),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_only_web_and_mail_links() {
        assert!(is_openable_link("https://example.com/a?b"));
        assert!(is_openable_link("HTTP://example.com"));
        assert!(is_openable_link("mailto:a@example.com"));
        assert!(!is_openable_link("cid:part1"));
        assert!(!is_openable_link("file:///etc/passwd"));
        assert!(!is_openable_link("example.com"));
    }

    #[test]
    fn a_page_left_is_loaded_again_once() {
        let mut stays = StaysOnPage::default();
        assert!(!stays.navigated(""));
        assert!(!stays.navigated("about:blank"));
        // The page as WebView2 says it loaded it.
        assert!(!stays.navigated("data:text/html;charset=utf-8;base64,PCFET0NUWVBFIGh0bWw+"));

        // "Open Link" from WebKit's menu: the page loads again.
        assert!(stays.navigated("https://example.com/"));
        // Not again while it does, whatever the view says meanwhile (the remote page
        // finishing first, or the view still at it as the page starts).
        assert!(!stays.navigated("https://example.com/"));
        assert!(!stays.navigated("about:blank"));

        // Back on the page: the next one leaving it is caught too.
        stays.on_page();
        assert!(stays.navigated("file:///tmp/dropped.html"));
    }

    #[test]
    fn a_page_back_is_watched_before_its_images_have_all_come() {
        // A remote image the user hasn't asked for is never answered, so the page put
        // back never finishes loading: what it says is all there is to go by.
        let mut stays = StaysOnPage::default();
        assert!(stays.navigated("https://example.com/"));
        assert!(!stays.navigated("about:blank"));
        stays.on_page();
        assert!(stays.navigated("https://example.com/again"));
    }

    #[test]
    fn browser_page_embeds_inline_images_and_forbids_remote_loads() {
        let inline = HashMap::from([("logo@x".to_owned(), Image::new("image/png", *b"hi"))]);
        let html = r#"<img src="cid:logo@x"> <img src="https://x/p.gif">"#;
        let page = browser_page("报告 <Q3>", html, inline);

        assert!(page.contains(&format!(
            r#"<meta http-equiv="Content-Security-Policy" content="{BROWSER_CSP}">"#
        )));
        assert!(page.contains("<title>报告 &lt;Q3&gt;</title>"));
        assert!(page.contains(r#"<img src="data:image/png;base64,aGk=">"#));
        // Left for the CSP to block, as the reader does.
        assert!(page.contains(r#"<img src="https://x/p.gif">"#));
    }
}
