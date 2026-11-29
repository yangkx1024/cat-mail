//! The shell's main thread on GTK 4 (Linux): GLib's loop, which nsh's `run_app` runs, for
//! the main thread's work, and what GTK has and nsh's GTK backend hasn't: the app id owned
//! on the session bus, SIGHUP and SIGINT, the press that takes the focus off a text field,
//! and a window taking the focus with an activation token.

use std::time::Duration;

use nsh_platform_linux::gtk4::{self as gtk, glib, prelude::*};

/// Before nsh's `run_app`: nothing, GTK's application is nsh's.
pub fn launching() {}

/// nsh's `run_app` runs its `gtk::Application`, on this thread: the app id is owned on
/// the session bus, the signals quit as Ctrl+Q does, and every window of the app's takes
/// the focus off a text field on a press outside it, and has its menus in the app's
/// appearance. Once, from the app's root.
pub fn started() {
    let Some(app) = application() else {
        tracing::warn!("no GTK application: nsh's `run_app` runs none");
        return;
    };
    own_app_id(app.upcast_ref());
    quit_on_signals();
    for window in app.windows() {
        blur_on_press_outside(&window);
        follow_scheme(&window);
    }
    app.connect_window_added(|_, window| {
        blur_on_press_outside(window);
        follow_scheme(window);
    });
    if let Some(settings) = gtk::Settings::default() {
        settings.connect_gtk_application_prefer_dark_theme_notify(move |_| {
            for window in app.windows() {
                follow_scheme(&window);
            }
        });
    }
}

/// Gives `window` the app's appearance, for its menus: nsh draws them dark inside
/// `.nsh-dark`, which it puts on a window of the app's own only as the appearance
/// changes, not as the window opens (longbridge/nsh#3679). ⚠️ Read from GTK's
/// `prefer-dark` setting, which nsh keeps to the app's appearance.
fn follow_scheme(window: &gtk::Window) {
    let dark = gtk::Settings::default().is_some_and(|s| s.is_gtk_application_prefer_dark_theme());
    if dark {
        window.add_css_class("nsh-dark");
    } else {
        window.remove_css_class("nsh-dark");
    }
}

/// Only macOS knows whether the launch was the login's.
pub fn launched_at_login() -> bool {
    false
}

/// Owns the app id on the session bus, where the desktop looks for the app when one of
/// its notifications is clicked: the portal (in a Flatpak) and GNOME Shell call
/// `org.freedesktop.Application.ActivateAction` there. nsh's `NON_UNIQUE` app exports
/// that interface and its actions at its object path all the same; it only leaves the
/// name alone. Owned while the app runs. The instance of another data directory may have
/// it already: then clicks on this one's notifications reach that one, which ignores them.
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

/// Runs `future` on the main thread's loop.
pub fn spawn(future: impl Future<Output = ()> + 'static) {
    glib::spawn_future_local(future);
}

/// Runs `f` on the main thread, from any.
pub fn invoke(f: impl FnOnce() + Send + 'static) {
    glib::MainContext::default().invoke(f);
}

/// Runs `f` on the main thread once `delay` is over.
pub fn after(delay: Duration, f: impl FnOnce() + 'static) {
    glib::timeout_add_local_once(delay, f);
}

/// The app runs on with no window: nothing changes, the tray's item was there already.
/// ⚠️ GTK stays connected to the display meanwhile.
pub fn resident() {}

/// The main window was shown: with the activation token the tray or a later launch gave,
/// it takes the focus on Wayland (nsh's focusing has no token to give). ⚠️ Found by its
/// title: nsh hands out no window's widget.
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

/// SIGHUP and SIGINT, on GTK's loop. SIGTERM is nsh's: it ends the app as the session
/// ending does. ⚠️ Without asking the composers.
fn quit_on_signals() {
    const SIGNALS: [(i32, &str); 2] = [(1, "SIGHUP"), (2, "SIGINT")];
    for (signal, name) in SIGNALS {
        glib_unix::unix_signal_add_local(signal, move || {
            super::signalled(name);
            glib::ControlFlow::Continue
        });
    }
}

/// A press outside the text field that has the focus takes the focus off it, as in a
/// browser: typing in the search field, then clicking a row, gives the keys back to the
/// window (E, X, L act on messages only while no field takes them). nsh's backend only
/// sends a press to the innermost view that handles it, so no view of the app sees them
/// all; the window does, before its widgets (capture), and leaves the press to them.
/// ⚠️ nsh should have it (#248).
fn blur_on_press_outside(window: &gtk::Window) {
    let press = gtk::GestureClick::new();
    press.set_button(0);
    press.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = window.downgrade();
    press.connect_pressed(move |_, _, x, y| {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let Some(focus) = GtkWindowExt::focus(&window) else {
            return;
        };
        if !(focus.is::<gtk::Text>() || focus.is::<gtk::TextView>()) {
            return;
        }
        let on_it = window
            .pick(x, y, gtk::PickFlags::DEFAULT)
            .is_some_and(|picked| picked == focus || picked.is_ancestor(&focus));
        if !on_it {
            GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
        }
    });
    window.add_controller(press);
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

    /// GLib reads the session bus's address once per process: the test runs again in a
    /// process of its own, on a bus of its own.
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
            // The desktop's side, on a connection of its own.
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
            // What the portal and GNOME Shell do with a click on the notification.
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
