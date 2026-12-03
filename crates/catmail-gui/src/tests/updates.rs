//! The update's button in the sidebar, as the Flatpak portal's monitor would drive it.

use catmail_frontend::system::update::{Failure, Update};

use super::{TestMail, wait_until};
use crate::system::update;

#[test]
fn the_sidebar_installs_an_update_then_restarts_into_it() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("Weekend plans").unwrap();
    assert!(!app.screen().shows("Install update"));

    update::said(Some(Update::Available));
    app.wait_for("Install update").unwrap();
    update::said(Some(Update::Installing(Some(40))));
    app.wait_for("Updating 40%").unwrap();

    // One that only the software center can install: said, and the button goes.
    update::said(Some(Update::Failed(Failure::Elsewhere)));
    assert_eq!(
        Failure::Elsewhere.message().key_of(),
        Some("update.failure.elsewhere")
    );
    app.wait_for(
        "catmail can't install this update itself. Update it in your software center or with \
         flatpak update.",
    )
    .unwrap();
    wait_until("the button is gone", || {
        let screen = app.screen();
        !screen.shows("Updating") && !screen.shows("Install update")
    });

    // Installed by the software center meanwhile: restarting quits, to start it.
    update::said(Some(Update::Ready));
    app.wait_for("Restart to update").unwrap();
    app.press("Restart to update").unwrap();
    desktop.wait_quit();
    update::said(None);
}
