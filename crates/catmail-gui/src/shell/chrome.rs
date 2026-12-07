//! Window title-bar chrome and top toolbar layout.
//!
//! On macOS, the main window hides its system title bar and places the traffic-light buttons
//! in the unified top bar row alongside the pane toolbars; composer windows use a custom
//! themed title bar. On Linux and Windows, windows use the system title bar.

use nsh_base::theme;
use nsh_core::desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes};
use nsh_core::element::desktop::{current_window, title_bar};
use nsh_core::prelude::*;

/// Default height of pane top bars when no window buttons sit inside them.
const BAR_HEIGHT: f32 = 48.0;

/// Height of the macOS main window top row, matching AppKit's unified toolbar (as in Mail.app).
const WINDOW_BUTTONS_ROW: f32 = 52.0;

/// Left inset for the macOS main window close button, aligning it with the sidebar's
/// 12-pt content inset and Compose button instead of AppKit's tighter default.
const WINDOW_BUTTONS_LEFT: f32 = 12.0;

/// Diameter of macOS traffic-light buttons used to vertically center them in the row.
const WINDOW_BUTTON_SIZE: f32 = 14.0;

/// Height of the custom composer title bar on macOS.
const TITLE_BAR_HEIGHT: f32 = 34.0;

/// Configures the macOS main window with a hidden title bar and traffic-light buttons
/// aligned with the sidebar. Call once from the window's root view.
pub fn unified() {
    hide_title_bar(
        WINDOW_BUTTONS_ROW,
        Some(Point {
            x: Points(WINDOW_BUTTONS_LEFT),
            y: Points((WINDOW_BUTTONS_ROW - WINDOW_BUTTON_SIZE) / 2.0),
        }),
    );
}

/// Replaces the system title bar on macOS with a custom `height`-pt title bar area and
/// optional `buttons` offset. No-ops on Linux and Windows, which keep system title bars.
fn hide_title_bar(height: f32, buttons: Option<Point<Points>>) {
    if cfg!(target_os = "macos") {
        let mut bar = TitleBarOptions::default();
        bar.style = TitleBarStyle::Hidden;
        bar.height = Some(Points(height));
        bar.controls_offset = buttons;
        let mut attributes = WindowAttributes::default();
        attributes.title_bar = Some(bar);
        current_window().set(attributes);
    }
}

/// Syncs the window title attribute to `title` for the Window menu, Mission Control, and
/// accessibility even when the title bar is hidden. Call once from the root view.
pub fn follow_title(title: Memo<String>) {
    let window = current_window();
    effect(move || {
        let mut attributes = WindowAttributes::default();
        attributes.title = Some(title.get());
        window.set(attributes);
    });
}

/// Returns the shared height for pane toolbars and the message-list search header.
/// Tracks the macOS traffic-light row height and updates when toggling full screen.
pub fn bar_height() -> f32 {
    if has_window_buttons() {
        title_bar().top.0
    } else {
        BAR_HEIGHT
    }
}

/// Reports whether window buttons overlay the content area (macOS non-fullscreen windows).
pub fn has_window_buttons() -> bool {
    // Linux and Windows render buttons in the system title bar.
    cfg!(target_os = "macos") && title_bar().top.0 > 0.0
}

/// Draggable spacer row matching [`bar_height`] so window buttons have space above panes
/// without toolbars of their own.
pub fn move_row() -> View {
    view()
        .flex_shrink_0()
        .h(move || px(bar_height()))
        .window_drag(true)
}

pub fn toolbar() -> View {
    move_row()
        .flex_row()
        .items_center()
        .px(px(12.0))
        .border_b_1()
        .border_color(move || theme().border)
}

/// Wraps `content` below a [`move_row`] when window buttons overlap the content area
/// (used by full-window pages without a toolbar, such as sign-in or error screens).
pub fn page(content: impl IntoElement) -> View {
    view()
        .flex_1()
        .child(when(has_window_buttons, move_row))
        .child(content)
}

/// Top navigation bar for subpages with a single leading back button, padded past the
/// window buttons when present and draggable across the window.
pub fn page_bar(button: impl IntoElement) -> View {
    move_row()
        .flex_row()
        .items_center()
        .pl(move || {
            px(if has_window_buttons() {
                title_bar().left.0 + 8.0
            } else {
                12.0
            })
        })
        .child(button)
}

/// Renders a themed custom title bar centering `title` for composer windows on macOS.
/// No-ops on Linux and Windows. Call once from the composer's root view.
pub fn title_bar_of(title: Memo<String>) -> impl IntoElement {
    hide_title_bar(TITLE_BAR_HEIGHT, None);
    when(has_window_buttons, move || {
        // Mirror the left button inset on the right so the title stays centered.
        let buttons = move || px(title_bar().left.0);
        view()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .h(move || px(title_bar().top.0))
            .pl(buttons)
            .pr(buttons)
            .bg(move || theme().sidebar)
            .border_b_1()
            .border_color(move || theme().border)
            .window_drag(true)
            .child(
                text(move || title.get())
                    .number_of_lines(1)
                    .flex_1()
                    .text_center()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme().foreground),
            )
    })
}
