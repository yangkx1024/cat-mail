//! GTK 4 (Linux) main-thread platform integration.
//!
//! Uses GLib's main loop (driven by nsh's `run_app`) for main-thread futures and implements
//! Linux-specific features missing from nsh's GTK backend: owning the app ID on the session
//! D-Bus, handling `SIGHUP`/`SIGINT`, and presenting windows with Wayland activation tokens.

use nsh_platform_linux::gtk4::{self as gtk, glib, prelude::*};

/// Performs pre-startup setup; no-op on GTK because nsh creates the `gtk::Application`.
pub fn launching() {}

/// Claims the session D-Bus app ID and installs Unix signal handlers on the main thread
/// after nsh's `gtk::Application` starts. Called once from the app root.
pub fn started() {
    let Some(app) = application() else {
        tracing::warn!("no GTK application: nsh's `run_app` runs none");
        return;
    };
    own_app_id(app.upcast_ref());
    quit_on_signals();
}

/// Returns `false`; login-launch detection is only supported on macOS.
pub fn launched_at_login() -> bool {
    false
}

/// Returns `false`; GTK does not intercept notification activations before the app.
pub fn notification_pressed(_id: &str) -> bool {
    false
}

/// Owns the app ID on the session D-Bus so desktop notification clicks reach this instance.
///
/// Flatpak portals and GNOME Shell invoke `org.freedesktop.Application.ActivateAction` on the
/// well-known bus name. Because nsh registers a `NON_UNIQUE` application, it exports that
/// interface at its object path without claiming the bus name. If another instance (for a
/// different data directory) already owns the name, clicks route to that instance instead.
fn own_app_id(app: &gtk::gio::Application) {
    let (Some(bus), Some(id)) = (app.dbus_connection(), app.application_id()) else {
        return;
    };
    gtk::gio::bus_own_name_on_connection(
        &bus,
        &id,
        gtk::gio::BusNameOwnerFlags::DO_NOT_QUEUE,
        |_, _| {},
        |_, name| tracing::info!(name, "the app id is another instance's"),
    );
}

fn application() -> Option<gtk::Application> {
    gtk::gio::Application::default().and_downcast()
}

/// Spawns `future` on GLib's main-thread loop.
pub fn spawn(future: impl Future<Output = ()> + 'static) {
    glib::spawn_future_local(future);
}

/// Schedules `f` to run on GLib's main thread from any thread.
pub fn invoke(f: impl FnOnce() + Send + 'static) {
    glib::MainContext::default().invoke(f);
}

/// Enters background residency with no open windows; the tray item remains registered.
/// ⚠️ GTK keeps its display connection open while resident.
pub fn resident() {}

/// Presents the main window using `activation_token` so it can take focus on Wayland
/// (nsh's `focus()` lacks startup-ID support).
/// ⚠️ Looks up the window by title because nsh does not expose the underlying GTK widget.
pub fn presented(activation_token: Option<&str>) {
    let Some(token) = activation_token else {
        return;
    };
    let Some(app) = application() else {
        return;
    };
    let window = app
        .windows()
        .into_iter()
        .find(|window| window.title().is_some_and(|t| t == super::APP_NAME));
    if let Some(window) = window {
        window.set_startup_id(token);
        window.present();
    }
}

/// Installs GLib handlers for `SIGHUP` and `SIGINT` to trigger graceful shutdown.
/// nsh handles `SIGTERM` directly without asking open composers to save.
/// ⚠️ `SIGTERM` still bypasses composer save prompts.
fn quit_on_signals() {
    const SIGNALS: [(i32, &str); 2] = [(1, "SIGHUP"), (2, "SIGINT")];
    for (signal, name) in SIGNALS {
        glib_unix::unix_signal_add_local(signal, move || {
            super::signalled(name);
            glib::ControlFlow::Continue
        });
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::process::Command;
    use std::rc::Rc;
    use std::time::Duration;

    use nsh_platform_linux::gtk4::{gio, glib, prelude::*};

    use super::own_app_id;

    const ID: &str = "net.yangkx.catmail.Test";
    const CHILD: &str = "shell::gtk::tests::clicks_reach_the_app_through_its_id";

    /// GLib caches the session bus address per process, so this test spawns a dedicated
    /// subprocess on a fresh `dbus-run-session` bus.
    #[test]
    fn a_notification_click_finds_the_non_unique_app() {
        let run = Command::new("dbus-run-session")
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", CHILD, "--ignored", "--test-threads=1"])
            .output()
            .expect("dbus-run-session");
        assert!(
            run.status.success(),
            "{}{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
    }

    #[test]
    #[ignore = "run on a bus of its own by a_notification_click_finds_the_non_unique_app"]
    fn clicks_reach_the_app_through_its_id() {
        let app = gio::Application::new(Some(ID), gio::ApplicationFlags::NON_UNIQUE);
        let clicked = Rc::new(RefCell::new(None));
        let open = gio::SimpleAction::new("open-mail", Some(glib::VariantTy::STRING));
        open.connect_activate({
            let clicked = clicked.clone();
            move |_, tag| *clicked.borrow_mut() = tag.and_then(|tag| tag.str()).map(str::to_owned)
        });
        app.add_action(&open);
        app.register(gio::Cancellable::NONE).unwrap();
        own_app_id(&app);

        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
        glib::MainContext::default().block_on(async {
            // Simulate the desktop shell from an independent D-Bus connection.
            let desktop = gio::DBusConnection::for_address_future(
                &address,
                gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                    | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                None,
            )
            .await
            .unwrap();
            let mut tries = 0;
            loop {
                let owned = desktop
                    .call_future(
                        Some("org.freedesktop.DBus"),
                        "/org/freedesktop/DBus",
                        "org.freedesktop.DBus",
                        "NameHasOwner",
                        Some(&(ID,).to_variant()),
                        Some(glib::VariantTy::new("(b)").unwrap()),
                        gio::DBusCallFlags::NONE,
                        1000,
                    )
                    .await
                    .unwrap();
                if owned.get::<(bool,)>().unwrap().0 {
                    break;
                }
                tries += 1;
                assert!(tries < 300, "nobody owns {ID}");
                glib::timeout_future(Duration::from_millis(10)).await;
            }
            // Send the same `ActivateAction` call that portals and GNOME Shell emit on click.
            let tag = "new-mail/1/8".to_variant();
            let platform_data = HashMap::<String, glib::Variant>::new();
            desktop
                .call_future(
                    Some(ID),
                    "/net/yangkx/catmail/Test",
                    "org.freedesktop.Application",
                    "ActivateAction",
                    Some(&("open-mail", vec![tag], platform_data).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    5000,
                )
                .await
                .unwrap();
        });
        assert_eq!(clicked.borrow().as_deref(), Some("new-mail/1/8"));
    }
}
