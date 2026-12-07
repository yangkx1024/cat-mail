//! Prepares sanitized message HTML (`MessageBody::html`) for the reader and browser
//! export.
//!
//! The engine sanitizer strips scripts, unsafe links, and resource-loading styles, but
//! leaves image URLs intact so the reader can display inline parts (`cid:`, `data:`)
//! while blocking remote images until requested (`catmail_core::html::serve_images`).
//!
//! - `page` builds the HTML document, CSP, and JS bridge for the web view.
//! - [`BodyPages`] serves inline and remote images across page loads.
//! - `pacer` throttles image responses where the web view needs it.
//! - [`Sideways`] computes horizontal scrollbar geometry for wide messages.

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

/// Content-Security-Policy for browser export: allows only embedded `data:` images and
/// inline styles. Inline `cid:` parts are embedded as `data:` URLs first because browsers
/// ignore `cid:`.
const BROWSER_CSP: &str = "default-src 'none'; img-src data:; style-src 'unsafe-inline'";

/// Returns `true` for URLs the OS should open (`http`, `https`, `mailto`). The sanitizer
/// also permits `cid:` links, which point inside the message and cannot open externally.
pub fn is_openable_link(url: &str) -> bool {
    url.split_once(':').is_some_and(|(scheme, _)| {
        ["http", "https", "mailto"]
            .iter()
            .any(|s| scheme.eq_ignore_ascii_case(s))
    })
}

/// Keeps the reader web view on its local HTML page.
///
/// WebKit loads HTML at `about:blank` and WebView2 loads it as a `data:` URL. Because
/// `nsh` allows web views to navigate anywhere and [`BRIDGE`] only intercepts in-page
/// clicks and drops, WebKit's own context menus or other actions could still load a
/// remote page without the reader CSP. This state machine tells the caller when to
/// reload the local page.
#[derive(Debug, Default)]
pub struct StaysOnPage {
    /// True while reloading the local page; ignores further navigation events until it
    /// returns.
    returning: bool,
}

impl StaysOnPage {
    /// Records a navigation start or finish for `url`. Returns `true` when the caller
    /// should reload the local page.
    pub fn navigated(&mut self, url: &str) -> bool {
        // Empty before any page loads.
        if url.is_empty() || url == "about:blank" || url.starts_with("data:") {
            return false;
        }
        !std::mem::replace(&mut self.returning, true)
    }

    /// Marks the local page as active again after [`BRIDGE`] posts a message. Uses
    /// bridge messages rather than load-completion events because blocked remote images
    /// keep the page loading indefinitely.
    pub fn on_page(&mut self) {
        self.returning = false;
    }
}

/// Builds a standalone HTML page for opening the message in an external browser, with
/// inline images embedded as `data:` URLs and a CSP that blocks remote loads.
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
        // Initial load URL reported by WebView2.
        assert!(!stays.navigated("data:text/html;charset=utf-8;base64,PCFET0NUWVBFIGh0bWw+"));

        // Navigating via WebKit's "Open Link" menu triggers a page reload.
        assert!(stays.navigated("https://example.com/"));
        // Ignore follow-up navigation events while the reload is still in flight.
        assert!(!stays.navigated("https://example.com/"));
        assert!(!stays.navigated("about:blank"));

        // Once back on the local page, watch for the next external navigation.
        stays.on_page();
        assert!(stays.navigated("file:///tmp/dropped.html"));
    }

    #[test]
    fn a_page_back_is_watched_before_its_images_have_all_come() {
        // Blocked remote images prevent load completion, so bridge messages must confirm
        // the page returned.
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
        // Remote URL stays intact so the CSP blocks it, matching the reader.
        assert!(page.contains(r#"<img src="https://x/p.gif">"#));
    }
}
