//! The app's icon as a file on Windows, where the app isn't packaged and nothing else gives
//! it one: nsh's `AppOptions::icon`, an `.ico` file, which its windows show (the title bar,
//! the taskbar, Alt+Tab) and its toasts (the registration's `IconUri`). The light version
//! of the app's icon drawn into PNGs (resvg), packed into an `.ico` (Windows reads PNG
//! images in an icon since Vista), and kept next to the settings.

use std::error::Error;
use std::path::{Path, PathBuf};

use image::ExtendedColorType;
use image::codecs::ico::{IcoEncoder, IcoFrame};
use resvg::{tiny_skia, usvg};

/// The app's icon, in its light version (`assets/app-icon/`, 512 × 512).
const APP_ICON: &str = include_str!("../../assets/app-icon/catmail-light.svg");

/// The sizes to draw it at, in pixels: the windows' at 100–200 % scaling (16–64) and the
/// toasts' largest (96, at 300 %). Nothing shows a larger one: the file isn't the
/// executable's icon, which Explorer would show.
const SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 96];

/// The file it is kept in, in the folder [`file`] is given.
const FILE: &str = "app-icon.ico";

/// The app's icon file in `dir`, drawn again (it may have changed since the last launch)
/// and written if it did: `None` if it can't be drawn or written.
pub fn file(dir: &Path) -> Option<PathBuf> {
    let ico = drawn()
        .inspect_err(|e| tracing::warn!(error = %e, "couldn't draw the app's icon"))
        .ok()?;
    keep(dir, &ico)
}

/// The app's icon at each of [`SIZES`], as an `.ico` file.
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

/// `ico` in its file in `dir`, written unless it is there already: `None` if it can't be.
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

    /// As nsh loads it for a window: its PNG images are icons to Windows.
    #[test]
    #[allow(unsafe_code, reason = "Win32's calls")]
    fn windows_loads_the_icon_at_the_sizes_it_shows() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(dir.path()).unwrap();
        let path = HSTRING::from(path.as_os_str());
        for side in [16, 32, 48, 96] {
            // SAFETY: a valid path; the icon is destroyed once loaded.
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
