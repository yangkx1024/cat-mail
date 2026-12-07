//! Linux new-mail notifications via `GNotification` on GTK's main thread.
//!
//! Unsandboxed sessions talk to `org.freedesktop.Notifications`; Flatpak uses the
//! notification portal; GNOME uses `org.gtk.Notifications` via the session bus app ID
//! claimed by `own_app_id`. Clicking a notification triggers the app's `open-mail` action.

use std::cell::RefCell;

use catmail_frontend::new_mail::Notice;
use nsh_core::prelude::run_on_main_thread;
use nsh_platform_linux::gtk4::{gio, glib, prelude::*};

/// `GAction` name invoked with a notification's tag when clicked.
const OPEN: &str = "open-mail";

/// D-Bus call timeout in milliseconds when probing notification server capabilities.
const TIMEOUT_MS: i32 = 5000;

/// Cached markup support for the active Linux notification backend.
enum Markup {
    Unknown,
    /// Probe in flight; queues notices submitted while waiting so order is preserved.
    Asking(Vec<Notice<String>>),
    Known(bool),
}

thread_local! {
    static MARKUP: RefCell<Markup> = const { RefCell::new(Markup::Unknown) };
}

/// Registers the `open-mail` action on GTK's thread and reports whether notifications are
/// available. Called from the app root.
pub async fn listen() -> bool {
    run_on_main_thread(hear_presses).await.unwrap_or(false)
}

fn hear_presses() -> bool {
    let Some(app) = gio::Application::default() else {
        return false;
    };
    let open = gio::SimpleAction::new(OPEN, Some(glib::VariantTy::STRING));
    open.connect_activate(|_, tag| {
        if let Some(tag) = tag.and_then(|tag| tag.str()) {
            super::pressed(tag);
        }
    });
    app.add_action(&open);
    true
}

/// Posts `notice` on GTK's thread, replacing any visible notification with the same tag.
/// Called from the app root.
pub fn show(notice: Notice<String>) {
    drop(run_on_main_thread(move || send(&notice)));
}

fn send(notice: &Notice<String>) {
    let known = MARKUP.with_borrow_mut(|state| match state {
        Markup::Known(markup) => Some(*markup),
        Markup::Asking(waiting) => {
            waiting.push(notice.clone());
            None
        }
        Markup::Unknown => {
            *state = Markup::Asking(vec![notice.clone()]);
            // Spawn on GLib's loop rather than polling inside the `MARKUP` borrow.
            glib::spawn_future_local(post_waiting());
            None
        }
    });
    if let Some(markup) = known {
        post(notice, markup);
    }
}

/// Probes whether the notification server parses markup, then flushes queued notices.
async fn post_waiting() {
    let markup = reads_markup().await;
    let Markup::Asking(waiting) = MARKUP.replace(Markup::Known(markup)) else {
        unreachable!("only this asks, once");
    };
    for notice in &waiting {
        post(notice, markup);
    }
}

fn post(notice: &Notice<String>, markup: bool) {
    let Some(app) = gio::Application::default() else {
        return;
    };
    let notification = gio::Notification::new(&notice.title);
    // Escape markup-capable servers so raw HTML tags or `&` in subjects do not corrupt rendering.
    if markup {
        notification.set_body(Some(&glib::markup_escape_text(&notice.body)));
    } else {
        notification.set_body(Some(&notice.body));
    }
    notification.set_category(Some("email.arrived"));
    notification.set_default_action_and_target_value(
        &format!("app.{OPEN}"),
        Some(&notice.tag.to_variant()),
    );
    // Reusing `notice.tag` replaces any existing summary notification for the same scope.
    app.send_notification(Some(&notice.tag), &notification);
}

/// Probes whether GLib's selected notification backend interprets body markup.
///
/// Mirrors GLib's backend selection order (`_g_io_module_get_default_type`):
/// 1. Sandbox portal (plain text), unless `GNOTIFICATION_BACKEND=freedesktop` overrides it.
/// 2. GNOME Shell's `org.gtk.Notifications` if owned on D-Bus (plain text).
/// 3. `org.freedesktop.Notifications` (markup when `body-markup` capability is present).
async fn reads_markup() -> bool {
    let freedesktop =
        std::env::var_os("GNOTIFICATION_BACKEND").is_some_and(|name| name == "freedesktop");
    if !freedesktop && uses_portal() {
        return false;
    }
    let Some(bus) = gio::Application::default().and_then(|app| app.dbus_connection()) else {
        return false;
    };
    if !freedesktop {
        // Treat D-Bus query errors as "unowned", matching GLib's fallback.
        let gtk_server = call::<(bool,)>(
            &bus,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "NameHasOwner",
            Some(&("org.gtk.Notifications",).to_variant()),
        )
        .await;
        if gtk_server == Some((true,)) {
            return false;
        }
    }
    let capabilities = call::<(Vec<String>,)>(
        &bus,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "GetCapabilities",
        None,
    )
    .await;
    // Default to escaping if capabilities cannot be queried, because most servers parse markup.
    capabilities.is_none_or(|(capabilities,)| capabilities.iter().any(|c| c == "body-markup"))
}

/// Calls D-Bus `method` on `name` at `path`, returning `None` on timeout or type mismatch.
async fn call<T: glib::variant::FromVariant>(
    bus: &gio::DBusConnection,
    name: &str,
    path: &str,
    method: &str,
    args: Option<&glib::Variant>,
) -> Option<T> {
    bus.call_future(
        Some(name),
        path,
        name,
        method,
        args,
        Some(&*T::static_variant_type()),
        gio::DBusCallFlags::NONE,
        TIMEOUT_MS,
    )
    .await
    .ok()?
    .get()
}

/// Mirrors GLib's `glib_should_use_portal` check (excluding Snap, which catmail does not ship).
fn uses_portal() -> bool {
    catmail_frontend::in_flatpak()
        || std::env::var("GIO_USE_PORTALS").is_ok_and(|v| v.starts_with('1'))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::process::Command;
    use std::rc::Rc;
    use std::time::Duration;

    use catmail_frontend::new_mail::Notice;
    use nsh_platform_linux::gtk4::{gio, glib, prelude::*};

    use super::send;

    const ID: &str = "net.yangkx.catmail.NotifTest";
    const CASE_ENV: &str = "CATMAIL_TEST_NOTIF_CASE";
    const BODY: &str = "Q&A <draft> & <b>hi</b>";
    const ESCAPED: &str = "Q&amp;A &lt;draft&gt; &amp; &lt;b&gt;hi&lt;/b&gt;";

    /// Returns the libtest filter path (module path minus crate prefix) for subprocess runs.
    fn child() -> String {
        let (_, tests) = module_path!().split_once("::").unwrap();
        format!("{tests}::sends_escaped_or_plain_body")
    }

    /// Spawns each scenario on a dedicated `dbus-run-session` bus because GLib caches its
    /// notification backend selection once per process.
    #[test]
    fn body_escaping_follows_glib_backend() {
        let cases: &[(&str, &[(&str, &str)])] = &[
            // KDE / freedesktop server with `body-markup`: escaped.
            ("fdo_markup", &[]),
            // Freedesktop server without `body-markup` (e.g. noctalia): plain.
            ("fdo_plain", &[]),
            // GNOME Shell (`org.gtk.Notifications` owned, even with a markup fdo server): plain.
            ("gnome", &[]),
            // Flatpak / portal (`GIO_USE_PORTALS=1`): plain.
            ("portal", &[("GIO_USE_PORTALS", "1")]),
            // Forced freedesktop backend overrides portal and checks capabilities: escaped.
            (
                "forced_fdo",
                &[
                    ("GIO_USE_PORTALS", "1"),
                    ("GNOTIFICATION_BACKEND", "freedesktop"),
                ],
            ),
        ];
        for (case, envs) in cases {
            let mut cmd = Command::new("dbus-run-session");
            cmd.arg("--")
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", &child(), "--ignored", "--test-threads=1"])
                .env_remove("GIO_USE_PORTALS")
                .env_remove("GNOTIFICATION_BACKEND")
                .env(CASE_ENV, case);
            for (k, v) in *envs {
                cmd.env(k, v);
            }
            let run = cmd.output().expect("dbus-run-session");
            assert!(
                run.status.success(),
                "case {case} failed:\n{}{}",
                String::from_utf8_lossy(&run.stdout),
                String::from_utf8_lossy(&run.stderr),
            );
        }
    }

    const FDO_XML: &str = r#"
        <node>
          <interface name='org.freedesktop.Notifications'>
            <method name='GetCapabilities'>
              <arg type='as' name='caps' direction='out'/>
            </method>
            <method name='Notify'>
              <arg type='s' name='app_name' direction='in'/>
              <arg type='u' name='replaces_id' direction='in'/>
              <arg type='s' name='app_icon' direction='in'/>
              <arg type='s' name='summary' direction='in'/>
              <arg type='s' name='body' direction='in'/>
              <arg type='as' name='actions' direction='in'/>
              <arg type='a{sv}' name='hints' direction='in'/>
              <arg type='i' name='expire_timeout' direction='in'/>
              <arg type='u' name='id' direction='out'/>
            </method>
          </interface>
        </node>
    "#;

    const GTK_XML: &str = r#"
        <node>
          <interface name='org.gtk.Notifications'>
            <method name='AddNotification'>
              <arg type='s' name='app_id' direction='in'/>
              <arg type='s' name='id' direction='in'/>
              <arg type='a{sv}' name='notification' direction='in'/>
            </method>
          </interface>
        </node>
    "#;

    const PORTAL_XML: &str = r#"
        <node>
          <interface name='org.freedesktop.portal.Notification'>
            <method name='AddNotification'>
              <arg type='s' name='id' direction='in'/>
              <arg type='a{sv}' name='notification' direction='in'/>
            </method>
          </interface>
        </node>
    "#;

    #[test]
    #[ignore = "run on a bus of its own by body_escaping_follows_glib_backend"]
    fn sends_escaped_or_plain_body() {
        let case = std::env::var(CASE_ENV).expect("case env");
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
        let captured: Rc<RefCell<Option<(String, String)>>> = Rc::new(RefCell::new(None));

        let app = gio::Application::new(Some(ID), gio::ApplicationFlags::NON_UNIQUE);
        app.set_default();
        app.register(gio::Cancellable::NONE).unwrap();

        glib::MainContext::default().block_on(async {
            let server = gio::DBusConnection::for_address_future(
                &address,
                gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                    | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                None,
            )
            .await
            .unwrap();

            let mut regs = Vec::new();
            let mut names = Vec::new();

            // Export freedesktop server in every case except pure portal.
            let fdo_caps: Vec<&str> = match case.as_str() {
                "fdo_plain" => vec!["actions", "body"],
                _ => vec!["actions", "body", "body-markup"],
            };
            let fdo_info = gio::DBusNodeInfo::for_xml(FDO_XML).unwrap();
            let fdo_iface = fdo_info
                .lookup_interface("org.freedesktop.Notifications")
                .unwrap();
            let cap_fdo = captured.clone();
            regs.push(
                server
                    .register_object("/org/freedesktop/Notifications", &fdo_iface)
                    .method_call(move |_, _, _, _, method, params, inv| match method {
                        "GetCapabilities" => {
                            inv.return_value(Some(&(fdo_caps.clone(),).to_variant()));
                        }
                        "Notify" => {
                            let body = params.child_value(4).get::<String>().unwrap();
                            *cap_fdo.borrow_mut() = Some(("fdo".into(), body));
                            inv.return_value(Some(&(1_u32,).to_variant()));
                        }
                        other => panic!("unexpected fdo method: {other}"),
                    })
                    .build()
                    .unwrap(),
            );
            own_name(&server, "org.freedesktop.Notifications", &mut names).await;

            if case == "gnome" {
                let gtk_info = gio::DBusNodeInfo::for_xml(GTK_XML).unwrap();
                let gtk_iface = gtk_info.lookup_interface("org.gtk.Notifications").unwrap();
                let cap_gtk = captured.clone();
                regs.push(
                    server
                        .register_object("/org/gtk/Notifications", &gtk_iface)
                        .method_call(move |_, _, _, _, method, params, inv| {
                            assert_eq!(method, "AddNotification");
                            let dict = params.child_value(2);
                            let body = dict_string(&dict, "body");
                            *cap_gtk.borrow_mut() = Some(("gtk".into(), body));
                            inv.return_value(None);
                        })
                        .build()
                        .unwrap(),
                );
                own_name(&server, "org.gtk.Notifications", &mut names).await;
            }

            if case == "portal" || case == "forced_fdo" {
                let portal_info = gio::DBusNodeInfo::for_xml(PORTAL_XML).unwrap();
                let portal_iface = portal_info
                    .lookup_interface("org.freedesktop.portal.Notification")
                    .unwrap();
                let cap_portal = captured.clone();
                regs.push(
                    server
                        .register_object("/org/freedesktop/portal/desktop", &portal_iface)
                        .method_call(move |_, _, _, _, method, params, inv| {
                            assert_eq!(method, "AddNotification");
                            let dict = params.child_value(1);
                            let body = dict_string(&dict, "body");
                            *cap_portal.borrow_mut() = Some(("portal".into(), body));
                            inv.return_value(None);
                        })
                        .build()
                        .unwrap(),
                );
                own_name(&server, "org.freedesktop.portal.Desktop", &mut names).await;
            }

            send(&Notice {
                tag: "new-mail/1/42".into(),
                title: "Alice & Bob <team>".into(),
                body: BODY.into(),
            });

            for _ in 0..300 {
                if captured.borrow().is_some() {
                    break;
                }
                glib::timeout_future(Duration::from_millis(10)).await;
            }
            for reg in regs {
                let _ = server.unregister_object(reg);
            }
            for id in names {
                gio::bus_unown_name(id);
            }
        });

        let (backend, body) = captured
            .borrow()
            .clone()
            .expect("notification was not delivered");
        match case.as_str() {
            "fdo_markup" | "forced_fdo" => {
                assert_eq!((backend.as_str(), body.as_str()), ("fdo", ESCAPED))
            }
            "fdo_plain" => assert_eq!((backend.as_str(), body.as_str()), ("fdo", BODY)),
            "gnome" => assert_eq!((backend.as_str(), body.as_str()), ("gtk", BODY)),
            "portal" => assert_eq!((backend.as_str(), body.as_str()), ("portal", BODY)),
            other => panic!("unknown case: {other}"),
        }
    }

    async fn own_name(conn: &gio::DBusConnection, name: &str, owned: &mut Vec<gio::OwnerId>) {
        let ready = Rc::new(RefCell::new(false));
        let flag = ready.clone();
        owned.push(gio::bus_own_name_on_connection(
            conn,
            name,
            gio::BusNameOwnerFlags::NONE,
            move |_, _| *flag.borrow_mut() = true,
            |_, _| {},
        ));
        for _ in 0..200 {
            if *ready.borrow() {
                return;
            }
            glib::timeout_future(Duration::from_millis(5)).await;
        }
        panic!("could not own {name}");
    }

    fn dict_string(dict: &glib::Variant, key: &str) -> String {
        let map = glib::VariantDict::new(Some(dict));
        map.lookup::<String>(key).unwrap().unwrap()
    }
}
