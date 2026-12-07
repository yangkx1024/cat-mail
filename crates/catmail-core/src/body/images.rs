//! On-demand remote image fetching for HTML message bodies when requested by the user.

use std::sync::Arc;

use catmail_html::MAX_REMOTE_IMAGES;
use catmail_proto::http::{ImageFetcher, RemoteImage};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinSet;

use crate::engine::runtime::Runtime;
use crate::engine::storage::Storage;
use crate::task::blocking;
use crate::{Error, Result};

/// Maximum concurrent HTTP image fetches per stream, matching browser per-host limits.
const CONCURRENT_FETCHES: usize = 6;

/// Stream of remote images returned by
/// [`MailClient::fetch_remote_images`](crate::MailClient::fetch_remote_images); dropping
/// it cancels pending requests.
pub struct RemoteImageStream {
    fetched: mpsc::Receiver<(String, Result<RemoteImage>)>,
}

impl RemoteImageStream {
    /// Returns the next completed image or fetch error, or `None` once all URLs finish.
    pub async fn next(&mut self) -> Option<(String, Result<RemoteImage>)> {
        self.fetched.recv().await
    }

    /// Returns an already-completed image without waiting, useful for draining cached hits
    /// together.
    pub fn next_ready(&mut self) -> Option<(String, Result<RemoteImage>)> {
        self.fetched.try_recv().ok()
    }
}

/// Spawns image fetches on `rt`, retaining `storage` until all requests and cache trimming
/// complete.
pub(crate) fn fetch(
    rt: &Runtime,
    fetcher: ImageFetcher,
    storage: Storage,
    urls: Vec<String>,
) -> RemoteImageStream {
    let (sender, fetched) = mpsc::channel(CONCURRENT_FETCHES);
    rt.spawn(async move {
        let mut urls: Vec<String> = urls.into_iter().take(MAX_REMOTE_IMAGES).collect();
        // Yield cached images first without issuing network requests.
        let cached = {
            let (storage, urls) = (storage.clone(), urls.clone());
            blocking(move || Ok(storage.cached_images(&urls)))
                .await
                .unwrap_or_default()
        };
        for (url, image) in cached {
            urls.retain(|u| *u != url);
            if sender.send((url, Ok(image))).await.is_err() {
                return;
            }
        }

        let permits = Arc::new(Semaphore::new(CONCURRENT_FETCHES));
        let mut fetches = JoinSet::new();
        for url in urls {
            let (fetcher, permits, storage) = (fetcher.clone(), permits.clone(), storage.clone());
            fetches.spawn(async move {
                let _permit = permits.acquire_owned().await;
                let image = match fetcher.fetch(&url).await {
                    Ok(image) => keep(storage, url.clone(), image).await,
                    Err(e) => Err(Error::from(e)),
                };
                (url, image)
            });
        }
        let mut stored = false;
        loop {
            // Stop and abort remaining fetches once the receiver is dropped.
            let done = tokio::select! {
                done = fetches.join_next() => done,
                () = sender.closed() => break,
            };
            let Some(done) = done else {
                break;
            };
            let fetched = match done {
                Ok(fetched) => fetched,
                Err(e) => {
                    tracing::warn!(error = %e, "remote image fetch failed");
                    continue;
                }
            };
            stored |= fetched.1.is_ok();
            if sender.send(fetched).await.is_err() {
                break;
            }
        }
        drop(fetches);
        if !stored {
            return;
        }
        match blocking(move || storage.trim_images()).await {
            Ok(0) => {}
            Ok(freed) => tracing::debug!(freed, "trimmed the image cache"),
            Err(e) => tracing::warn!(error = %e, "couldn't trim the image cache"),
        }
    });
    RemoteImageStream { fetched }
}

/// Stores `image` under `url` in the cache, logging and ignoring cache write errors.
async fn keep(storage: Storage, url: String, image: RemoteImage) -> Result<RemoteImage> {
    blocking(move || {
        if let Err(e) = storage.cache_image(&url, &image) {
            tracing::warn!(error = %e, "couldn't cache a remote image");
        }
        Ok(image)
    })
    .await
}
