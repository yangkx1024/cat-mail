//! Sender favicon lookup and caching for message-list avatars.
//!
//! Favicons are fetched lazily for visible rows through the engine's remote-image cache
//! and fetcher, then decoded into RGBA images for nsh. Missing icons (empty responses,
//! network errors, undecodable images) remain remembered for the window so rows fall back
//! to initials without retrying on every render.

use std::collections::{HashMap, HashSet};

use catmail_core::html::RemoteImage;
use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use crate::engine;
use crate::shell::Window;

/// Per-window favicon lookup: decoded images (or `None` for missing icons) keyed by domain,
/// plus the domains already requested.
#[derive(Clone, Copy, Default)]
struct Shared(Option<Handle>);

#[derive(Clone, Copy)]
struct Handle {
    images: Signal<HashMap<String, Option<ImageSrc>>>,
    requested: Stored<HashSet<String>>,
}

fn handle(w: Window) -> Handle {
    if let Some(handle) = w.kept::<Shared>().with(|shared| shared.0) {
        return handle;
    }
    let handle = w.run(|| Handle {
        images: signal_with(HashMap::new(), SignalEquals::Never),
        requested: stored(HashSet::new()),
    });
    w.kept::<Shared>().replace(Shared(Some(handle)));
    handle
}

/// Returns the favicon for `domain`, starting a lazy fetch on first request.
/// `None` while loading or when the domain has no usable favicon.
pub fn favicon(w: Window, domain: &str) -> Option<ImageSrc> {
    let handle = handle(w);
    let known = handle.images.with(|images| images.get(domain).cloned());
    if let Some(known) = known {
        return known;
    }
    let first = handle
        .requested
        .with(|requested| requested.insert(domain.to_owned()));
    if first {
        let domain = domain.to_owned();
        w.spawn(async move {
            let image = load(&domain).await;
            if let Some(mut images) = handle.images.try_get() {
                images.insert(domain, image);
                let _ = handle.images.try_set(images);
            }
        });
    }
    None
}

/// Loads and decodes the favicon for `domain`, using the engine's image cache before the
/// network. Returns `None` once the engine closes.
async fn load(domain: &str) -> Option<ImageSrc> {
    let url = favicon_url(domain)?;
    let client = engine::open()?;
    let mut stream = client.fetch_remote_images(vec![url]).await.ok()?;
    let (_, result) = stream.next().await?;
    decode(&result.ok()?)
}

/// Decodes a fetched favicon (ICO, PNG, etc.) into an RGBA image for nsh. Large icons are
/// downscaled so a service returning an oversized image cannot bloat the list.
fn decode(image: &RemoteImage) -> Option<ImageSrc> {
    let (width, height, pixels) = decode_pixels(image)?;
    Some(ImageSrc::rgba(width, height, pixels))
}

/// Decodes `image` to straight RGBA pixels, limiting large images to a 64 px thumbnail.
fn decode_pixels(image: &RemoteImage) -> Option<(u32, u32, Vec<u8>)> {
    let decoded = ::image::load_from_memory(&image.bytes).ok()?;
    let (width, height) = (decoded.width(), decoded.height());
    if width == 0 || height == 0 {
        return None;
    }
    let decoded = if width > 128 || height > 128 {
        decoded.thumbnail(64, 64)
    } else {
        decoded
    };
    let rgba = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    Some((width, height, rgba.into_raw()))
}

/// Builds the favicon URL for `domain` (DuckDuckGo's icon service in normal builds; tests
/// can point it at a local fake server).
fn favicon_url(domain: &str) -> Option<String> {
    #[cfg(test)]
    {
        let endpoint = TEST_ENDPOINT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()?;
        Some(format!("{}/{domain}.ico", endpoint.trim_end_matches('/')))
    }
    #[cfg(not(test))]
    {
        Some(format!("https://icons.duckduckgo.com/ip3/{domain}.ico"))
    }
}

#[cfg(test)]
static TEST_ENDPOINT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Overrides the favicon endpoint for GUI tests; `None` disables network fetches.
#[cfg(test)]
pub(crate) fn set_test_endpoint(endpoint: Option<String>) {
    *TEST_ENDPOINT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = endpoint;
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = ::image::RgbaImage::from_pixel(width, height, ::image::Rgba([20, 40, 60, 255]));
        let mut out = Cursor::new(Vec::new());
        ::image::DynamicImage::ImageRgba8(image)
            .write_to(&mut out, ::image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    fn remote(bytes: Vec<u8>) -> RemoteImage {
        RemoteImage {
            mime_type: "image/png".into(),
            bytes,
        }
    }

    #[test]
    fn decodes_favicons_and_rejects_other_bytes() {
        assert!(decode(&remote(png(32, 32))).is_some());
        assert!(
            decode(&remote(
                b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>".to_vec()
            ))
            .is_none()
        );
        assert!(decode(&remote(Vec::new())).is_none());
    }

    #[test]
    fn shrinks_oversized_favicons() {
        let (width, height, pixels) = decode_pixels(&remote(png(256, 128))).unwrap();
        assert!(width <= 64 && height <= 64);
        assert_eq!((width * height * 4) as usize, pixels.len());
        assert_eq!(
            decode_pixels(&remote(png(24, 24))),
            Some((24, 24, [20, 40, 60, 255].repeat(24 * 24)))
        );
    }
}
