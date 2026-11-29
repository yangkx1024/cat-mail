//! New mail's notifications on Windows: toasts (`catmail_frontend::system::notifications`).
//! A toast's tag is the notice's, so one for several messages replaces the one before, and
//! a click brings the tag back.

use catmail_frontend::new_mail::Notice;
use catmail_frontend::system::notifications;
use catmail_frontend::system::tray::LIGHT_ICON;

use crate::shell;

/// The app's icon in the toasts, in pixels: their largest, at 300 %.
const ICON_SIZE: u32 = 96;

/// Registers the app for toasts, with its icon kept next to the settings, and hears their
/// clicks. On the main thread, before its loop runs: a click that launched the app comes
/// then.
pub fn install() {
    let png = crate::system::svg::pixmaps(LIGHT_ICON, &[ICON_SIZE])
        .pop()
        .and_then(|drawn| {
            drawn
                .encode_png()
                .inspect_err(
                    |e| tracing::warn!(error = %e, "couldn't draw the notifications' icon"),
                )
                .ok()
        });
    let dir = shell::config_dir();
    let icon = dir.as_deref().zip(png.as_deref());
    notifications::install(shell::APP_NAME, icon, super::clicked);
}

/// Whether there are notifications.
pub fn listen() -> bool {
    notifications::installed()
}

/// On the main thread.
pub fn show(notice: &Notice) {
    if let Err(e) = notifications::show(notice) {
        tracing::warn!(error = %e, "couldn't notify");
    }
}
