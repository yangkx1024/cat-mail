//! Headless tests for remembered pane widths and main-window placement.

use nsh_core::geometry::{Points, Size, point};
use nsh_testing::DragOptions;

use super::{TestMail, WAIT, open_message, wait_until};
use crate::shell;

fn width(app: &mut nsh_testing::Headless, selector: &str) -> f32 {
    app.screen()
        .layout(selector)
        .unwrap()
        .unwrap()
        .bounds
        .size
        .width
        .0
}

#[test]
fn drags_persist_pane_widths_for_the_next_window() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();
    // The list resize handle is shown while the reading pane is open.
    open_message(app, "Lunch on Friday");

    app.drag(
        "id:sidebar-resize",
        point(Points(60.0), Points(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    wait_until("the sidebar width is saved", || {
        shell::settings().panes.sidebar == 300.0
    });
    assert_eq!(width(app, "id:sidebar-pane"), 300.0);

    app.drag(
        "id:list-resize",
        point(Points(80.0), Points(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    wait_until("the list width is saved", || {
        shell::settings().panes.list == 448.0
    });
    assert_eq!(width(app, "id:list-pane"), 448.0);

    // Closing the main window keeps the app resident; reopening restores the widths.
    desktop.close(&main);
    desktop.wait_closed(&main);
    shell::show_at(None);
    let reopened = desktop.window(shell::APP_NAME);
    desktop
        .app
        .wait_for_within(&reopened.at("Weekend plans"), WAIT)
        .unwrap();
    let app = &mut desktop.app;
    assert_eq!(width(app, "id:sidebar-pane"), 300.0);
    open_message(app, "Weekend plans");
    assert_eq!(width(app, "id:list-pane"), 448.0);
}

#[test]
fn window_placement_is_restored_when_the_main_window_reopens() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    app.set_viewport(Size::new(Points(1100.0), Points(720.0)))
        .unwrap();
    wait_until("the window state reports the new size", || {
        app.window_state("main").is_ok_and(|state| {
            state.is_some_and(|state| {
                state.placement.bounds.size.width.0 == 1100.0
                    && state.placement.bounds.size.height.0 == 720.0
            })
        })
    });
    // Let the engine process the reported window state and keep the placement.
    app.wait(std::time::Duration::from_millis(50)).unwrap();
    let saved = app.window_state("main").unwrap().unwrap().placement;

    desktop.close(&main);
    desktop.wait_closed(&main);
    shell::show_at(None);
    let reopened = desktop.window(shell::APP_NAME);
    desktop
        .app
        .wait_for_within(&reopened.at("Weekend plans"), WAIT)
        .unwrap();
    let state = desktop.app.window_state("main").unwrap().unwrap();
    assert_eq!(state.placement.bounds.origin.x.0, saved.bounds.origin.x.0);
    assert_eq!(state.placement.bounds.origin.y.0, saved.bounds.origin.y.0);
    assert_eq!(
        state.placement.bounds.size.width.0,
        saved.bounds.size.width.0
    );
    assert_eq!(
        state.placement.bounds.size.height.0,
        saved.bounds.size.height.0
    );
}
