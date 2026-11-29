//! No tray icon on Windows yet (#109): the shell's windows and later launches bring the
//! app back, and nothing is counted.

use std::convert::Infallible;

use catmail_frontend::system::tray::Chosen;
use futures_channel::mpsc::UnboundedSender;
use resvg::tiny_skia;

#[derive(Clone)]
pub struct Item(Infallible);

impl Item {
    pub async fn spawn(_chosen: UnboundedSender<Chosen>) -> Option<Self> {
        None
    }

    pub async fn show(&self, _icon: Option<Vec<tiny_skia::Pixmap>>, _unread: u32) {
        match self.0 {}
    }
}

pub fn icon_from(drawn: tiny_skia::Pixmap) -> tiny_skia::Pixmap {
    drawn
}

pub fn follow_appearance() {}
