//! Inspects and rewrites `<img>` sources in sanitized HTML for remote loading,
//! reader-hosted URLs, and inline `cid:` embedding.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};

use crate::dark::DarkPalette;
use crate::sanitize::{ImageHook, clean, clean_for, sanitizer};

/// Collects non-`None` results from calling `f` on every `<img>` `src` attribute in
/// sanitized HTML in document order, without cloning large `data:` URLs.
pub(crate) fn image_sources<T: Send + 'static>(html: &str, f: fn(&str) -> Option<T>) -> Vec<T> {
    let found = Arc::new(Mutex::new(Vec::new()));
    let sink = found.clone();
    sanitizer(
        Some(Box::new(move |src| {
            if let Some(found) = f(src) {
                sink.lock().unwrap().push(found);
            }
            None
        })),
        None,
    )
    .clean(html);
    std::mem::take(&mut *found.lock().unwrap())
}

/// Maximum number of distinct remote image URLs rewritten per message.
pub const MAX_REMOTE_IMAGES: usize = 200;

/// Normalizes an `http` or `https` image URL using the URL parser, returning `None` for
/// other schemes or invalid URLs. Readers use this canonical spelling for fetching and
/// caching.
pub fn remote_image_url(url: &str) -> Option<String> {
    let url = url::Url::parse(url.trim()).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.into())
}

/// Extracts the Content-ID from an image's `src` attribute if it uses `cid:`
/// ([`cid_image_ids`]).
fn cid_image_id(src: &str) -> Option<String> {
    content_id_from_url(src.trim())
}

/// Returns all `Content-ID` values referenced by `<img>` `src` attributes via `cid:` URLs
/// in sanitized HTML. Non-image links (`<a href="cid:...">`) and plain text do not
/// count, so those parts remain file attachments.
pub fn cid_image_ids(html: &str) -> HashSet<String> {
    image_sources(html, cid_image_id).into_iter().collect()
}

/// Decoded image payload and MIME type, cheaply cloneable via `Arc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    mime_type: Arc<str>,
    bytes: Arc<[u8]>,
}

impl Image {
    /// Creates an image, preferring a MIME type sniffed from `bytes` ([`sniff_image`])
    /// and falling back to a sanitized `mime_type`.
    pub fn new(mime_type: &str, bytes: impl Into<Arc<[u8]>>) -> Self {
        let bytes = bytes.into();
        let mime_type = sniff_image(&bytes).unwrap_or_else(|| media_type(mime_type));
        Self {
            mime_type: mime_type.into(),
            bytes,
        }
    }

    pub fn mime_type(&self) -> &Arc<str> {
        &self.mime_type
    }

    pub fn bytes(&self) -> &Arc<[u8]> {
        &self.bytes
    }

    /// Encodes the image as a `data:` URL.
    pub(crate) fn data_url(&self) -> String {
        format!(
            "data:{};base64,{}",
            self.mime_type,
            STANDARD.encode(&self.bytes)
        )
    }
}

/// Image identifier mapped to a reader-served URL by [`serve_images`].
#[derive(Debug, PartialEq, Eq)]
pub enum ServedImage {
    /// Inline attachment identified by Content-ID.
    Inline(String),
    /// Remote image identified by its canonical [`remote_image_url`].
    Remote(String),
}

impl ServedImage {
    /// Encodes this image as a relative path (`cid/<key>` or `remote/<key>`) with all
    /// non-unreserved bytes percent-encoded so URL parsers preserve the exact spelling.
    pub fn path(&self) -> String {
        let (kind, key) = match self {
            ServedImage::Inline(content_id) => ("cid", content_id),
            ServedImage::Remote(url) => ("remote", url),
        };
        format!("{kind}/{}", utf8_percent_encode(key, RESERVED))
    }

    pub fn from_path(path: &str) -> Option<Self> {
        let (kind, key) = path.split_once('/')?;
        let key = percent_decode(key);
        match kind {
            "cid" if !key.is_empty() => Some(ServedImage::Inline(key)),
            "remote" => remote_image_url(&key)
                .filter(|url| *url == key)
                .map(ServedImage::Remote),
            _ => None,
        }
    }
}

/// Result of [`serve_images`], holding rewritten HTML, remote URLs, and dark-mode state.
pub struct Served {
    pub html: String,
    /// Distinct remote image URLs in document order, formatted by [`remote_image_url`].
    pub remote_urls: Vec<String>,
    /// True if colors were recolored for dark mode or the message includes dark-mode
    /// styles.
    pub dark: bool,
}

/// Rewrites inline `cid:` images and up to [`MAX_REMOTE_IMAGES`] remote images in
/// sanitized HTML to `<base><ServedImage::path>`.
///
/// Other URLs (such as `file:`, relative paths, or excess remote URLs) remain unchanged
/// for the renderer to block. When `dark` is `Some`, colors are recolored in the same
/// pass unless CSS variables prevent it; [`Served::dark`] reports whether dark mode
/// applies.
///
/// With a hierarchical `base` (such as `scheme://host/`), URL parsers collapse dot
/// segments, so invalid `.` or `..` Content-IDs cannot resolve. All other IDs stay in
/// one segment because [`ServedImage::path`] percent-encodes `/`.
pub fn serve_images(html: &str, base: &str, dark: Option<DarkPalette>) -> Served {
    let remote = Arc::new(Mutex::new(Vec::new()));
    let serving = || -> Option<ImageHook> {
        // Reset remote list if `clean_for` runs a second pass.
        remote.lock().unwrap().clear();
        let picked = remote.clone();
        let base = base.to_owned();
        Some(Box::new(move |src| {
            let image = match cid_image_id(src) {
                Some(content_id) => ServedImage::Inline(content_id),
                None => {
                    let url = remote_image_url(src)?;
                    let mut remote = picked.lock().unwrap();
                    if !remote.contains(&url) {
                        if remote.len() == MAX_REMOTE_IMAGES {
                            return None;
                        }
                        remote.push(url.clone());
                    }
                    ServedImage::Remote(url)
                }
            };
            Some(format!("{base}{}", image.path()))
        }))
    };
    let (html, dark) = clean_for(html, &serving, dark);
    let remote_urls = std::mem::take(&mut *remote.lock().unwrap());
    Served {
        html,
        remote_urls,
        dark,
    }
}

/// Replaces `cid:` image sources present in `inline` with `data:` URLs for renderers
/// that cannot resolve `cid:` directly. Data URLs are constructed via `Image::data_url`
/// rather than copied from untrusted input because ammonia does not re-validate hook
/// output.
pub fn embed_inline_images(html: &str, inline: HashMap<String, Image>) -> String {
    let embedding = sanitizer(
        Some(Box::new(move |src| {
            let image = inline.get(&cid_image_id(src)?)?;
            Some(image.data_url())
        })),
        None,
    );
    clean(&embedding, html)
}

/// Rewrites `cid:` image sources matching keys in `renamed` to `cid:<new_id>`, used when
/// copying inline images into a new message.
pub fn rename_cid_images(html: &str, renamed: HashMap<String, String>) -> String {
    let renaming = sanitizer(
        Some(Box::new(move |src| {
            let new = renamed.get(&cid_image_id(src)?)?;
            Some(format!("cid:{new}"))
        })),
        None,
    );
    clean(&renaming, html)
}

/// Detects the MIME type of common raster formats from leading magic bytes, overriding
/// unreliable sender or server labels.
pub fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    const SIGNATURES: [(&[u8], &str); 6] = [
        (b"\x89PNG\r\n\x1a\n", "image/png"),
        (b"\xff\xd8\xff", "image/jpeg"),
        (b"GIF87a", "image/gif"),
        (b"GIF89a", "image/gif"),
        (b"BM", "image/bmp"),
        (b"\0\0\x01\0", "image/x-icon"),
    ];
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    SIGNATURES
        .iter()
        .find(|(magic, _)| bytes.starts_with(magic))
        .map(|&(_, mime_type)| mime_type)
}

/// Validates `mime_type` for safe inclusion in a `data:` URL, falling back to
/// `application/octet-stream`.
fn media_type(mime_type: &str) -> &str {
    let valid = mime_type.split_once('/').is_some_and(|(t, s)| {
        !t.is_empty()
            && !s.is_empty()
            && mime_type
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/.+-".contains(&b))
    });
    if valid {
        mime_type
    } else {
        "application/octet-stream"
    }
}

/// Extracts and percent-decodes the Content-ID from a `cid:` URL (case-insensitive
/// scheme, RFC 2392).
fn content_id_from_url(url: &str) -> Option<String> {
    let scheme = url.get(..4)?;
    if !scheme.eq_ignore_ascii_case("cid:") {
        return None;
    }
    let id = percent_decode(&url[4..]);
    (!id.is_empty()).then_some(id)
}

/// Percent-encoding set escaping every byte except RFC 3986 unreserved characters.
const RESERVED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Percent-decodes `s`, replacing invalid UTF-8 sequences with U+FFFD.
fn percent_decode(s: &str) -> String {
    percent_decode_str(s).decode_utf8_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dark::TEST_PALETTE as PALETTE;
    use crate::sanitize_html;

    #[test]
    fn content_id_from_url_accepts_only_cid_urls() {
        assert_eq!(content_id_from_url("CID:a%40b").as_deref(), Some("a@b"));
        assert_eq!(content_id_from_url("cid:logo").as_deref(), Some("logo"));
        assert_eq!(content_id_from_url("cid:"), None);
        assert_eq!(content_id_from_url("https://x/cid:logo"), None);
        assert_eq!(content_id_from_url("ci"), None);
        // Multi-byte input shorter than the scheme must not panic on a char boundary.
        assert_eq!(content_id_from_url("图片"), None);
    }

    #[test]
    fn the_browser_page_keeps_the_style_sheet() {
        let html = sanitize_html("<style>.a{color:red}</style><img src=\"cid:logo@x\">");
        let inline = HashMap::from([("logo@x".to_owned(), Image::new("image/png", *b"hi"))]);
        let page = embed_inline_images(&html, inline);
        assert!(page.starts_with("<style>.a{color:red;}</style>"), "{page}");
        assert!(page.contains("data:image/png;base64,aGk="), "{page}");
    }

    #[test]
    fn finds_and_embeds_images_by_parsing() {
        let clean = sanitize_html(
            r#"<p>src="cid:in-text"</p><img src="cid:logo" alt="a"><img data-src="https://x/a.gif">
            <img src="https://tracker.example/p.gif"><a href="cid:logo">link</a>"#,
        );
        assert_eq!(
            image_sources(&clean, |src| Some(src.to_owned())),
            ["cid:logo", "https://tracker.example/p.gif"]
        );

        let inline = HashMap::from([
            ("logo".to_owned(), Image::new("image/png", *b"hi")),
            (
                "odd".to_owned(),
                Image::new("image/gif\"><script>", *b"gif"),
            ),
        ]);
        let clean = format!("{clean}<img src=\"cid:odd\"><img src=\"cid:missing\">");
        let embedded = embed_inline_images(&clean, inline);
        assert!(embedded.contains(r#"<img src="data:image/png;base64,aGk=" alt="a">"#));
        assert!(embedded.contains(r#"<img src="data:application/octet-stream;base64,Z2lm">"#));
        assert!(embedded.contains(r#"<img src="cid:missing">"#));
        assert!(
            embedded.contains(r#"src="cid:in-text""#),
            "text is not an attribute"
        );
        assert!(
            embedded.contains(r#"href="cid:logo""#),
            "only images are replaced"
        );
        assert!(embedded.contains("https://tracker.example/p.gif"));
        assert!(!embedded.contains("<script>"));
    }

    #[test]
    fn only_images_make_parts_inline() {
        let clean = sanitize_html(
            r#"<img src=" cid:logo@x "><img src="CID:a%40b"><a href="cid:report@x">report</a>
            <p>see cid:note@x</p><img src="https://x/cid:remote">"#,
        );
        assert_eq!(
            cid_image_ids(&clean),
            HashSet::from(["logo@x".to_owned(), "a@b".to_owned()])
        );
    }

    /// Extracts `src` attributes directly from HTML so unknown schemes are not stripped
    /// by re-sanitizing.
    fn srcs(html: &str) -> Vec<String> {
        html.split(" src=\"")
            .skip(1)
            .map(|rest| rest[..rest.find('"').unwrap()].replace("&amp;", "&"))
            .collect()
    }

    #[test]
    fn serves_inline_and_remote_images_from_the_base() {
        let clean = sanitize_html(
            r#"<img src="cid:logo@x" alt="a"><img src=" CID:a%40b "><img src="Cid:图片@x">
            <img src="cid:a b/c?d#e"><img src="cid:..">
            <img src="HTTPS://x.example/a b.png?q=1&amp;r=%2F"><img src="data:image/png;base64,aGk">
            <img src="cid:"><img src="file:///etc/passwd"><a href="cid:report@x">report</a>"#,
        );
        let served = serve_images(&clean, "app:7/", None);
        assert_eq!(
            served.remote_urls,
            ["https://x.example/a%20b.png?q=1&r=%2F"]
        );
        let served = served.html;
        let srcs = srcs(&served);
        assert_eq!(
            srcs,
            [
                "app:7/cid/logo%40x",
                "app:7/cid/a%40b",
                "app:7/cid/%E5%9B%BE%E7%89%87%40x",
                "app:7/cid/a%20b%2Fc%3Fd%23e",
                "app:7/cid/..",
                "app:7/remote/https%3A%2F%2Fx.example%2Fa%2520b.png%3Fq%3D1%26r%3D%252F",
                "data:image/png;base64,aGk",
                "cid:",
            ]
        );
        assert!(served.contains(r#"href="cid:report@x""#), "only images");
        let expected = [
            ServedImage::Inline("logo@x".into()),
            ServedImage::Inline("a@b".into()),
            ServedImage::Inline("图片@x".into()),
            ServedImage::Inline("a b/c?d#e".into()),
            ServedImage::Inline("..".into()),
            ServedImage::Remote("https://x.example/a%20b.png?q=1&r=%2F".into()),
        ];
        for (src, image) in srcs.iter().zip(expected) {
            // Match the exact WHATWG URL serialization so the page requests this
            // canonical string.
            assert_eq!(url::Url::parse(src).unwrap().as_str(), src);
            let path = src.strip_prefix("app:7/").unwrap();
            assert_eq!(ServedImage::from_path(path), Some(image));
        }
    }

    #[test]
    fn renamed_images_show_their_new_parts() {
        let html = sanitize_html(
            r#"<style>p{color:red}</style><img src="cid:a@x"><img src="CID:%62@x"><img src="cid:c@x"><a href="cid:a@x">a</a><img src="https://x.example/a.png">"#,
        );
        let renamed = HashMap::from([
            ("a@x".to_owned(), "1@catmail".to_owned()),
            ("b@x".to_owned(), "2@catmail".to_owned()),
        ]);
        let html = rename_cid_images(&html, renamed);
        assert!(html.starts_with("<style>p{color:red;}</style>"), "{html}");
        assert_eq!(
            srcs(&html),
            [
                "cid:1@catmail",
                "cid:2@catmail",
                "cid:c@x",
                "https://x.example/a.png"
            ]
        );
        assert!(
            html.contains(r#"href="cid:a@x""#),
            "a link isn't an image: {html}"
        );
    }

    #[test]
    fn serves_as_many_remote_images_as_a_reader_shows() {
        let many: String = (0..MAX_REMOTE_IMAGES + 5)
            .map(|i| format!(r#"<img src="https://x.example/{i}.png">"#))
            .chain([r#"<img src="https://x.example/0.png">"#.to_owned()])
            .collect();
        let served = serve_images(&many, "app:", None);
        assert_eq!(served.remote_urls.len(), MAX_REMOTE_IMAGES);
        assert_eq!(served.remote_urls[0], "https://x.example/0.png");
        let srcs = srcs(&served.html);
        let served_count = srcs.iter().filter(|s| s.starts_with("app:")).count();
        assert_eq!(served_count, MAX_REMOTE_IMAGES + 1, "and the first again");
        assert_eq!(srcs[MAX_REMOTE_IMAGES], "https://x.example/200.png");
    }

    #[test]
    fn serves_images_and_moves_colors_in_one_pass() {
        let images = r#"<img src="cid:logo@x"><img src="https://x.example/a.png">
            <img src="https://x.example/b.png"><img src="https://x.example/a.png">"#;
        let light = serve_images(&sanitize_html(images), "app:", None);
        assert!(!light.dark);
        let serves_the_same = |served: &Served| {
            assert_eq!(srcs(&served.html), srcs(&light.html));
            assert_eq!(served.remote_urls, light.remote_urls);
        };
        let recolored = sanitize_html(&format!(
            r##"<style>.a{{color:#000}}</style><table bgcolor="#ffffff"><tr><td>{images}</td></tr></table>"##
        ));
        let served = serve_images(&recolored, "app:", Some(PALETTE));
        assert!(served.dark);
        assert!(
            served.html.starts_with("<style>.a{color:#e0e0e0;}</style>"),
            "{}",
            served.html
        );
        assert!(
            served.html.contains(r##"bgcolor="#202020""##),
            "{}",
            served.html
        );
        serves_the_same(&served);
        // Dark-mode rules remain unchanged while other colors are recolored.
        let adaptive = sanitize_html(&format!(
            r#"<style>@media (prefers-color-scheme: dark){{.a{{color:#eee}}}}</style><p class=a style="color:#333">{images}</p>"#
        ));
        let served = serve_images(&adaptive, "app:", Some(PALETTE));
        assert!(served.dark);
        assert!(
            served.html.starts_with(
                "<style>@media (prefers-color-scheme: dark){.a{color:#eeeeee;}}</style>"
            ),
            "{}",
            served.html
        );
        assert!(!served.html.contains("#333"), "{}", served.html);
        serves_the_same(&served);
        // Messages using CSS variables for colors keep light-mode appearance while still
        // serving images.
        for custom in [
            format!(r#"<style>.a{{color:var(--fg)}}</style><p bgcolor="white">{images}</p>"#),
            format!(r#"<p bgcolor="white">{images}</p><p style="color:var(--fg)">x</p>"#),
        ] {
            let custom = sanitize_html(&custom);
            let served = serve_images(&custom, "app:", Some(PALETTE));
            assert!(!served.dark, "{custom}");
            assert!(
                served.html.contains(r#"bgcolor="white""#),
                "{}",
                served.html
            );
            serves_the_same(&served);
        }
    }

    #[test]
    fn a_served_path_names_only_what_could_be_served() {
        for path in [
            "",
            "cid",
            "cid/",
            "other/x",
            "remote/file%3A%2F%2F%2Fetc%2Fpasswd",
            // Must match the canonical spelling produced by `remote_image_url`.
            "remote/HTTPS%3A%2F%2Fx.example%2F",
        ] {
            assert_eq!(ServedImage::from_path(path), None, "{path}");
        }
    }

    #[test]
    fn sniffs_raster_formats() {
        assert_eq!(sniff_image(b"\x89PNG\r\n\x1a\n"), Some("image/png"));
        assert_eq!(sniff_image(b"\xff\xd8\xff\xe0"), Some("image/jpeg"));
        assert_eq!(sniff_image(b"GIF89a\x01"), Some("image/gif"));
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_image(b"<svg xmlns="), None);
        assert_eq!(sniff_image(b""), None);
    }

    #[test]
    fn an_image_is_of_the_type_its_bytes_are() {
        let png = Image::new("application/octet-stream", *b"\x89PNG\r\n\x1a\n...");
        assert!(png.data_url().starts_with("data:image/png;base64,"));
        let mislabelled = Image::new("image/jpeg", *b"GIF89a");
        assert_eq!(&**mislabelled.mime_type(), "image/gif");
        let svg = Image::new("image/svg+xml", *b"<svg/>");
        assert_eq!(&**svg.mime_type(), "image/svg+xml");
        let odd = Image::new("image/png\r\nX-Evil: 1", *b"?");
        assert_eq!(&**odd.mime_type(), "application/octet-stream");
        assert_eq!(&**odd.bytes(), b"?");
    }

    #[test]
    fn finds_remote_images() {
        let remote_urls = |html: &str| serve_images(html, "app:", None).remote_urls;
        assert_eq!(
            remote_urls(
                r#"<p>hi</p><img src="https://Tracker.example/p.gif?a=1&amp;b=2" alt="">
                <img src="cid:logo"><img src="data:image/png;base64,aGk"><a href="https://x">x</a>
                <img src="http://x.example/a b.png"><img src="file:///etc/passwd"><img src="a.png">
                <img src="https://tracker.example/p.gif?a=1&b=2">"#
            ),
            [
                "https://tracker.example/p.gif?a=1&b=2",
                "http://x.example/a%20b.png"
            ]
        );
        assert!(remote_urls(r#"<img src="cid:logo"><img src="//x/a.png">"#).is_empty());
        assert_eq!(remote_image_url("cid:logo"), None);
        assert_eq!(
            remote_image_url("HTTPS://x.example/a b.png").as_deref(),
            Some("https://x.example/a%20b.png")
        );
    }
}
