//! The tray icon on Windows: the notification area's icon, the app's icon with the count
//! on it in the taskbar's appearance, which the item follows.

use catmail_frontend::system::tray::Chosen;
use catmail_frontend::system::tray::windows::{self, Bitmap};
use futures_channel::mpsc::UnboundedSender;
use resvg::tiny_skia;

use crate::shell;

#[derive(Clone)]
pub struct Item(windows::Item);

impl Item {
    pub async fn spawn(chosen: UnboundedSender<Chosen>) -> Option<Self> {
        windows::Item::spawn(shell::APP_NAME, chosen).map(Self)
    }

    pub async fn show(&self, icon: Option<Vec<Bitmap>>, unread: u32) {
        self.0.show(icon, unread);
    }

    /// Takes the icon out of the notification area, which would show it until the pointer
    /// crosses it once the process is gone.
    pub fn remove(&self) {
        self.0.remove();
    }
}

/// The icon's straight alpha from resvg's premultiplied; off the main thread.
pub fn icon_from(drawn: tiny_skia::Pixmap) -> Bitmap {
    let rgba: Vec<u8> = drawn
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect();
    Bitmap::from_rgba(drawn.width(), &rgba)
}

/// Follows the taskbar's appearance, which the item reads and hears of.
pub fn follow_appearance() {
    let item = super::TRAY.with_borrow(|tray| tray.item.clone());
    if let Some(item) = item {
        item.0.follow_appearance(super::appearance_changed);
    }
}

#[cfg(test)]
mod tests {
    use catmail_frontend::system::tray::{DARK_ICON, NOTIFICATION_AREA_SIZES, badged};

    use super::*;

    #[test]
    fn the_icon_is_drawn_at_every_size_with_its_count() {
        let drawn = |unread| -> Vec<Bitmap> {
            let svg = badged::svg(DARK_ICON, unread);
            let pixmaps = crate::system::svg::pixmaps(&svg, &NOTIFICATION_AREA_SIZES).into_iter();
            pixmaps.map(icon_from).collect()
        };
        let (plain, badged) = (drawn(0), drawn(7));
        let sizes: Vec<_> = badged.iter().map(|b| b.size).collect();
        assert_eq!(sizes, NOTIFICATION_AREA_SIZES);
        for (plain, badged) in plain.iter().zip(&badged) {
            assert_eq!(plain.bgra.len(), (plain.size * plain.size * 4) as usize);
            assert_ne!(plain, badged, "{}", plain.size);
        }
    }
}
