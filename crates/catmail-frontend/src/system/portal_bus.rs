//! Shared D-Bus portal helpers for the Background and Flatpak portals: constructing
//! request/monitor object paths and detecting when a portal daemon disappears from the bus.

use futures_util::StreamExt as _;
use futures_util::future::{self, FutureExt as _, LocalBoxFuture};
use zbus::Proxy;
use zbus::proxy::{Builder, CacheProperties};

/// Builds a portal handle object path: `<base>/<sender without ':', '.' as '_'>/<token>`.
pub fn handle_path(base: &str, sender: &str, token: &str) -> String {
    let sender = sender.trim_start_matches(':').replace('.', "_");
    format!("{base}/{sender}/{token}")
}

/// Returns this D-Bus connection's unique name used by portals to scope handle paths.
pub fn unique_name(bus: &zbus::Connection) -> zbus::Result<String> {
    bus.unique_name()
        .map(ToString::to_string)
        .ok_or_else(|| zbus::Error::Failure("no name on the session bus".into()))
}

/// Creates a proxy for `interface` at `path` on `destination` without property caching,
/// since portal objects are short-lived and communicate through signals.
pub async fn proxy<'a>(
    bus: &zbus::Connection,
    destination: &'a str,
    path: &'a str,
    interface: &'a str,
) -> zbus::Result<Proxy<'a>> {
    Builder::new(bus)
        .destination(destination)?
        .path(path)?
        .interface(interface)?
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

/// Returns a future that resolves once the unique bus peer that sent `reply` disappears
/// (for example, if the portal crashes or restarts), or immediately if it is already gone.
///
/// Tracks the unique sender name rather than the well-known name because D-Bus activation
/// transfers the well-known name during startup without interrupting the call.
pub async fn left(
    bus: &zbus::Connection,
    reply: &zbus::Message,
) -> zbus::Result<LocalBoxFuture<'static, ()>> {
    let taker = reply
        .header()
        .sender()
        .ok_or_else(|| zbus::Error::Failure("the portal's reply has no sender".into()))?
        .to_owned();
    let names = zbus::fdo::DBusProxy::builder(bus)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let mut gone = names
        .receive_name_owner_changed_with_args(&[(0, taker.as_str())])
        .await?;
    // Handle the race where the peer exited before the signal subscription registered.
    if !names.name_has_owner(taker.into()).await? {
        return Ok(future::ready(()).boxed_local());
    }
    Ok(async move {
        gone.next().await;
    }
    .boxed_local())
}
