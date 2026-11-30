//! The Windows executable's resources: its version (Explorer's Details; the name Task
//! Manager and the "open with" lists show is `FileDescription`) and, for a package, its
//! icon. The icon is the `.ico` `CATMAIL_WINDOWS_ICON` names, which
//! packaging/windows/build-windows.sh draws; a development build has none. With it, as icon
//! group 1, Explorer, the Start menu's shortcut and the taskbar show it, and nsh's windows
//! take it; without it nsh gives them the icon file the app writes
//! (`catmail_frontend::system::app_icon`). Nothing on other systems.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=CATMAIL_WINDOWS_ICON");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    resource
        .set("ProductName", "catmail")
        .set("FileDescription", "catmail");
    if let Some(icon) = std::env::var_os("CATMAIL_WINDOWS_ICON").filter(|i| !i.is_empty()) {
        let icon = icon
            .into_string()
            .unwrap_or_else(|icon| panic!("CATMAIL_WINDOWS_ICON isn't UTF-8: {icon:?}"));
        println!("cargo:rerun-if-changed={icon}");
        resource.set_icon(&icon);
    }
    // The app's binary only: not its tests'.
    if let Err(e) = resource.compile_for("catmail-gui") {
        panic!("couldn't compile the Windows resources: {e}");
    }
}
