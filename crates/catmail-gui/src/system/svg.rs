//! SVGs drawn into pixels (resvg): the tray icon, with its badge's digits in the system's
//! fonts, and the app's icon for Windows' toasts.

use std::sync::{Arc, LazyLock};

use resvg::{tiny_skia, usvg};
use usvg::fontdb::{Database, Family, Query};

/// The system's fonts, for the badge's digits: loaded once, on the first drawing's
/// thread that has text to draw.
pub(crate) static FONTS: LazyLock<Arc<Database>> = LazyLock::new(|| {
    let mut fonts = Database::new();
    fonts.load_system_fonts();
    installed_sans_serif(&mut fonts);
    Arc::new(fonts)
});

/// Sans-serif fonts one of which most systems have, tried in order when the one
/// `sans-serif` names isn't installed.
const SANS_SERIF: &[&str] = &[
    "DejaVu Sans",
    "Noto Sans",
    "Liberation Sans",
    "Cantarell",
    "Ubuntu",
    "Arial",
    "Helvetica",
];

/// Makes `sans-serif`, which the badge's digits are in, a font that is installed.
/// fontdb takes it from fontconfig's aliases, the first font each prefers, installed or
/// not, the last alias winning: on Ubuntu one that isn't there, and the digits weren't
/// drawn. Then the first of [`SANS_SERIF`] there is, else any font at all.
fn installed_sans_serif(fonts: &mut Database) {
    let installed = |fonts: &Database, family: Family| {
        let families = [family];
        let query = Query {
            families: &families,
            ..Query::default()
        };
        fonts.query(&query).is_some()
    };
    if installed(fonts, Family::SansSerif) {
        return;
    }
    let name = SANS_SERIF
        .iter()
        .find(|&&name| installed(fonts, Family::Name(name)))
        .map(|&name| name.to_owned())
        .or_else(|| {
            let face = fonts.faces().next()?;
            face.families.first().map(|(name, _)| name.clone())
        });
    if let Some(name) = name {
        tracing::info!(
            font = name,
            "sans-serif isn't installed: the tray's badge uses another"
        );
        fonts.set_sans_serif_family(name);
    }
}

/// `svg` at each of `sizes`, square: RGBA, premultiplied.
pub(crate) fn pixmaps(svg: &str, sizes: &[u32]) -> Vec<tiny_skia::Pixmap> {
    let mut options = usvg::Options::default();
    // macOS's template and the app's icon have none: only a badge has digits.
    if svg.contains("<text") {
        options.fontdb = FONTS.clone();
    }
    let tree = match usvg::Tree::from_str(svg, &options) {
        Ok(tree) => tree,
        Err(e) => {
            tracing::error!(error = %e, "couldn't draw the tray icon");
            return Vec::new();
        }
    };
    sizes
        .iter()
        .filter_map(|&size| {
            let mut pixmap = tiny_skia::Pixmap::new(size, size)?;
            let scale = size as f32 / tree.size().width();
            resvg::render(
                &tree,
                tiny_skia::Transform::from_scale(scale, scale),
                &mut pixmap.as_mut(),
            );
            Some(pixmap)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever fontconfig's aliases name: Ubuntu's named one that isn't installed.
    #[test]
    fn sans_serif_is_a_font_that_is_installed() {
        let mut fonts = Database::new();
        fonts.load_system_fonts();
        fonts.set_sans_serif_family("No Such Font");
        installed_sans_serif(&mut fonts);
        let query = Query {
            families: &[Family::SansSerif],
            ..Query::default()
        };
        let name = fonts.family_name(&Family::SansSerif).to_owned();
        assert!(fonts.query(&query).is_some(), "sans-serif is {name}");
    }
}
