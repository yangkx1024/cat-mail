//! Windows `.ico` icon file generation for unpackaged builds (`nsh`'s `AppOptions::icon`).
//!
//! Renders the light SVG icon into PNG frames via `resvg`, packs them into an `.ico`
//! container (Windows Vista+ supports PNG-compressed icon frames) for window title bars,
//! taskbar buttons, Alt+Tab, and toast notifications (`IconUri`), and caches the file
//! next to settings.

use std::error::Error;
use std::path::{Path, PathBuf};

use image::ExtendedColorType;
use image::codecs::ico::{IcoEncoder, IcoFrame};
use resvg::{tiny_skia, usvg};

use super::APP_ICON;

/// Target icon frame sizes in pixels: 16–64 px for 100–200% window scaling and 96 px for
/// 300% toast notifications. Explorer uses the executable's embedded icon, so larger
/// sizes are unnecessary.
const SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 96];

/// Output filename created inside the directory passed to [`file`].
const FILE: &str = "app-icon.ico";

/// Renders the icon and writes it to `dir` if missing or changed.
/// Returns `None` if rendering or writing fails.
pub fn file(dir: &Path) -> Option<PathBuf> {
    let ico = drawn()
        .inspect_err(|e| tracing::warn!(error = %e, "couldn't draw the app's icon"))
        .ok()?;
    keep(dir, &ico)
}

/// Renders [`APP_ICON`] at all [`SIZES`] and encodes an `.ico` payload.
fn drawn() -> Result<Vec<u8>, Box<dyn Error>> {
    let tree = usvg::Tree::from_str(APP_ICON, &usvg::Options::default())?;
    let pngs = SIZES
        .iter()
        .map(|&size| {
            let mut pixmap = tiny_skia::Pixmap::new(size, size).ok_or("an icon of no size")?;
            let scale = size as f32 / tree.size().width();
            resvg::render(
                &tree,
                tiny_skia::Transform::from_scale(scale, scale),
                &mut pixmap.as_mut(),
            );
            Ok((size, pixmap.encode_png()?))
        })
        .collect::<Result<Vec<_>, Box<dyn Error>>>()?;
    let frames = pngs
        .iter()
        .map(|(size, png)| {
            IcoFrame::with_encoded(png.as_slice(), *size, *size, ExtendedColorType::Rgba8)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut ico = Vec::new();
    IcoEncoder::new(&mut ico).encode_images(&frames)?;
    Ok(ico)
}

/// Writes `ico` inside `dir` only when the existing file differs or does not exist.
fn keep(dir: &Path, ico: &[u8]) -> Option<PathBuf> {
    let path = dir.join(FILE);
    if std::fs::read(&path).is_ok_and(|there| there == ico) {
        return Some(path);
    }
    match crate::fs::write_atomically(&path, ico) {
        Ok(()) => Some(path),
        Err(e) => {
            tracing::warn!(error = %e, path = %path.display(), "couldn't write the app's icon");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::{
        DestroyIcon, HICON, IMAGE_ICON, LR_LOADFROMFILE, LoadImageW,
    };
    use windows::core::HSTRING;

    use super::*;

    /// Verifies that Windows loads the generated `.ico` at all standard icon dimensions.
    #[test]
    #[allow(unsafe_code, reason = "Win32's calls")]
    fn windows_loads_the_icon_at_the_sizes_it_shows() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(dir.path()).unwrap();
        let path = HSTRING::from(path.as_os_str());
        for side in [16, 32, 48, 96] {
            // SAFETY: `path` is a valid file path and the returned handle is destroyed.
            unsafe {
                let icon = LoadImageW(None, &path, IMAGE_ICON, side, side, LR_LOADFROMFILE)
                    .unwrap_or_else(|e| panic!("at {side} pixels: {e}"));
                DestroyIcon(HICON(icon.0)).unwrap();
            }
        }
    }

    #[test]
    fn the_file_is_written_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = keep(dir.path(), b"one").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"one");
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert_eq!(keep(dir.path(), b"one"), Some(path.clone()));
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            modified
        );
        keep(dir.path(), b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
    }
}
