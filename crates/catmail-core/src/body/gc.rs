//! Background and on-demand garbage collection for unreferenced body and attachment
//! blobs (see [`MailClient::collect_garbage`](crate::MailClient::collect_garbage)).

use std::sync::Weak;
use std::time::Duration;

use crate::engine::Engine;
use crate::task::{Closing, blocking};

/// Default interval passed to
/// [`collect_garbage_every`](crate::MailClientBuilder::collect_garbage_every).
pub(crate) const DEFAULT_GC_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// Delay before the first background GC run so startup syncs finish first while still
/// catching short sessions.
const FIRST_DELAY: Duration = Duration::from_secs(5 * 60);

/// Runs periodic blob GC every `every` interval while the engine lives, holding `Storage`
/// only during each run.
pub(crate) async fn run(engine: Weak<Engine>, every: Duration, mut closing: Closing) {
    let mut wait = every.min(FIRST_DELAY);
    loop {
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = closing.closed() => return,
        }
        let Some(storage) = engine.upgrade().map(|e| e.storage()) else {
            return;
        };
        match blocking(move || storage.collect_garbage()).await {
            Ok(report) if report.removed > 0 => {
                tracing::info!(
                    removed = report.removed,
                    bytes = report.bytes,
                    "removed unreferenced blobs"
                );
            }
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "collecting unreferenced blobs failed"),
        }
        wait = every;
    }
}
