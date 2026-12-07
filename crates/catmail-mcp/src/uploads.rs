//! Out-of-band HTTP file uploads for draft attachments.
//!
//! Rather than passing large base64 payloads through model tool arguments,
//! `prepare_upload` returns an upload URL; the agent's shell uploads raw bytes there
//! (e.g., `curl -T`), and draft tools accept the handle in place of inline content.
//!
//! The unguessable random handle in the URL acts as a single-use capability (the model
//! does not have access to its configured bearer token). Each handle belongs to the
//! preparing token, expires after [`UPLOAD_WITHIN`], and is deleted once a draft tool
//! consumes it. Stored in memory only, so host restarts clear pending uploads.
//!
//! Per-token memory accounting reserves capacity for in-flight uploads up to their
//! maximum allowed size so concurrent uploads cannot exceed the per-token buffer cap.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use hyper::body::Bytes;

/// Maximum decoded byte size for all attachments in a single draft call, and for a
/// single HTTP upload (base64 encoding expands inline payloads against
/// `http::MAX_REQUEST_BYTES`).
pub(crate) const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;
/// URL path prefix for upload requests: `/mcp/uploads/<handle>`.
pub(crate) const PATH: &str = "/mcp/uploads/";
/// Lifetime of a prepared upload handle before it expires.
pub(crate) const UPLOAD_WITHIN: Duration = Duration::from_secs(15 * 60);
/// Maximum number of active (unused, unexpired) upload handles per token.
const PREPARED_PER_TOKEN: usize = 16;
/// Maximum total bytes held or reserved across a token's pending uploads (two calls'
/// worth, so one failed call does not block another).
const HELD_PER_TOKEN: usize = 2 * MAX_FILE_BYTES;

/// External `<scheme>://<host>` origin at which the client reached the server, stored in
/// HTTP request extensions by `http.rs` so `prepare_upload` can construct reachable URLs.
#[derive(Clone)]
pub(crate) struct BaseUrl(pub String);

#[derive(Default)]
pub(crate) struct Uploads(Mutex<HashMap<String, Upload>>);

struct Upload {
    /// Name of the token that prepared this upload.
    token: String,
    prepared_at: Instant,
    state: State,
}

enum State {
    Waiting,
    /// Upload body is currently streaming in ([`Receiving`]). Reserves `reserved` bytes
    /// of per-token quota and remains pinned past expiry until streaming ends so slot and
    /// memory accounting stay accurate.
    Receiving {
        reserved: usize,
    },
    Received(Bytes),
}

/// Error returned when a token has reached [`PREPARED_PER_TOKEN`] active uploads.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TooMany;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PutRefused {
    /// Unknown, expired, already consumed, or lost in a host restart.
    Unknown,
    /// Upload already has a file or is currently receiving one.
    Taken,
    /// Exceeds [`MAX_FILE_BYTES`].
    TooLarge,
    /// Exceeds the token's remaining buffer quota (`room` bytes available).
    Full { room: usize },
}

/// Error when looking up an upload for a draft tool.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Missing {
    /// Handle does not exist for this token.
    Unknown,
    /// Handle exists, but no file has been uploaded to its URL yet.
    NotPut,
}

impl Uploads {
    /// Reserves a new upload handle for `token`.
    pub fn prepare(&self, token: &str, now: Instant) -> Result<String, TooMany> {
        let mut uploads = self.live(now);
        if uploads.values().filter(|u| u.token == token).count() >= PREPARED_PER_TOKEN {
            return Err(TooMany);
        }
        let handle = crate::random_handle();
        uploads.insert(
            handle.clone(),
            Upload {
                token: token.to_owned(),
                prepared_at: now,
                state: State::Waiting,
            },
        );
        Ok(handle)
    }

    /// Begins receiving an upload for `handle` with optional `declared` Content-Length.
    /// Locks the handle into `Receiving` and reserves `declared` bytes (or all remaining
    /// quota up to [`MAX_FILE_BYTES`] when unknown).
    pub fn begin<'a>(
        &'a self,
        handle: &'a str,
        declared: Option<usize>,
        now: Instant,
    ) -> Result<Receiving<'a>, PutRefused> {
        let mut uploads = self.live(now);
        let upload = uploads.get(handle).ok_or(PutRefused::Unknown)?;
        if !matches!(upload.state, State::Waiting) {
            return Err(PutRefused::Taken);
        }
        let room = room(&uploads, &upload.token).min(MAX_FILE_BYTES);
        let limit = match declared {
            Some(size) if size > MAX_FILE_BYTES => return Err(PutRefused::TooLarge),
            Some(size) if size > room => return Err(PutRefused::Full { room }),
            Some(size) => size,
            None if room == 0 => return Err(PutRefused::Full { room }),
            None => room,
        };
        let upload = uploads.get_mut(handle).expect("found above");
        upload.state = State::Receiving { reserved: limit };
        Ok(Receiving {
            uploads: self,
            handle,
            limit,
            until: upload.prepared_at + UPLOAD_WITHIN,
            put: false,
        })
    }

    /// Returns the bytes uploaded to `handle` for `token`. Bytes remain available until
    /// [`used`](Self::used) is called, allowing retries if a draft tool fails.
    pub fn file(&self, handle: &str, token: &str, now: Instant) -> Result<Bytes, Missing> {
        let uploads = self.live(now);
        let upload = uploads
            .get(handle)
            .filter(|u| u.token == token)
            .ok_or(Missing::Unknown)?;
        match &upload.state {
            State::Received(content) => Ok(content.clone()),
            State::Waiting | State::Receiving { .. } => Err(Missing::NotPut),
        }
    }

    /// Releases upload handles after a draft tool succeeds.
    pub fn used(&self, handles: &[String]) {
        let mut uploads = self.lock();
        for handle in handles {
            uploads.remove(handle);
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Upload>> {
        self.0.lock().expect("uploads")
    }

    /// Locks the upload map after pruning expired entries (except in-flight [`Receiving`]
    /// uploads, which stay until their guard drops).
    fn live(&self, now: Instant) -> MutexGuard<'_, HashMap<String, Upload>> {
        let mut uploads = self.lock();
        uploads.retain(|_, u| {
            now.duration_since(u.prepared_at) < UPLOAD_WITHIN
                || matches!(u.state, State::Receiving { .. })
        });
        uploads
    }
}

/// Guard for an in-flight upload body. If dropped before [`put`](Self::put) is called
/// (due to disconnect, size limit, or timeout), the upload returns to `Waiting` and can
/// be retried until it expires.
pub(crate) struct Receiving<'a> {
    uploads: &'a Uploads,
    handle: &'a str,
    /// Maximum allowed bytes for this transfer (also the amount reserved from the token's
    /// buffer quota): either the declared Content-Length or remaining quota up to
    /// [`MAX_FILE_BYTES`].
    pub limit: usize,
    /// Deadline by which the full body must arrive.
    pub until: Instant,
    put: bool,
}

impl Receiving<'_> {
    /// Maps a [`limit`](Self::limit) overflow to [`PutRefused::TooLarge`] or
    /// [`PutRefused::Full`] depending on whether the cap was [`MAX_FILE_BYTES`] or the
    /// token's remaining quota.
    pub fn too_large(&self) -> PutRefused {
        if self.limit == MAX_FILE_BYTES {
            PutRefused::TooLarge
        } else {
            PutRefused::Full { room: self.limit }
        }
    }

    /// Commits the received file and returns the owning token's name. Quota was reserved
    /// in [`Uploads::begin`], and a body completed before [`until`](Self::until) is kept
    /// even if the handle expires immediately afterward (until the next pruning pass).
    pub fn put(mut self, content: Bytes) -> Result<String, PutRefused> {
        let mut uploads = self.uploads.lock();
        let upload = uploads.get_mut(self.handle).ok_or(PutRefused::Unknown)?;
        debug_assert!(content.len() <= self.limit, "`Limited` keeps to the limit");
        upload.state = State::Received(content);
        self.put = true;
        Ok(upload.token.clone())
    }
}

impl Drop for Receiving<'_> {
    fn drop(&mut self) {
        if self.put {
            return;
        }
        // Avoid `lock()` so dropping during panic unwinding cannot panic again.
        if let Ok(mut uploads) = self.uploads.0.lock()
            && let Some(upload) = uploads.get_mut(self.handle)
        {
            // If already expired, the next `live()` call will prune it.
            upload.state = State::Waiting;
        }
    }
}

/// Remaining buffer quota (in bytes) available to `token` across stored and in-flight
/// uploads.
fn room(uploads: &HashMap<String, Upload>, token: &str) -> usize {
    let held: usize = uploads
        .values()
        .filter(|u| u.token == token)
        .map(|u| match &u.state {
            State::Received(content) => content.len(),
            State::Receiving { reserved } => *reserved,
            State::Waiting => 0,
        })
        .sum();
    HELD_PER_TOKEN.saturating_sub(held)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upload_takes_one_file_for_its_token_in_time() {
        let uploads = Uploads::default();
        let start = Instant::now();
        let handle = uploads.prepare("laptop", start).unwrap();
        assert_eq!(uploads.file(&handle, "laptop", start), Err(Missing::NotPut));
        let receiving = uploads.begin(&handle, None, start).unwrap();
        assert_eq!(receiving.limit, MAX_FILE_BYTES);
        assert_eq!(receiving.until, start + UPLOAD_WITHIN);
        assert_eq!(receiving.too_large(), PutRefused::TooLarge);
        assert_eq!(
            uploads.begin(&handle, None, start).err(),
            Some(PutRefused::Taken)
        );
        receiving.put(Bytes::from_static(b"receipt")).unwrap();
        assert_eq!(
            uploads.begin(&handle, None, start).err(),
            Some(PutRefused::Taken)
        );

        assert_eq!(uploads.file(&handle, "laptop", start).unwrap(), "receipt");
        // Remains available for retries until consumed by `used`.
        assert!(uploads.file(&handle, "laptop", start).is_ok());
        assert_eq!(uploads.file(&handle, "phone", start), Err(Missing::Unknown));
        uploads.used(std::slice::from_ref(&handle));
        assert_eq!(
            uploads.file(&handle, "laptop", start),
            Err(Missing::Unknown)
        );
        assert_eq!(
            uploads.begin("made up", None, start).err(),
            Some(PutRefused::Unknown)
        );

        let late = uploads.prepare("laptop", start).unwrap();
        assert_eq!(
            uploads.begin(&late, None, start + UPLOAD_WITHIN).err(),
            Some(PutRefused::Unknown)
        );
    }

    #[test]
    fn a_put_that_failed_can_be_tried_again() {
        let uploads = Uploads::default();
        let now = Instant::now();
        let handle = uploads.prepare("laptop", now).unwrap();
        drop(uploads.begin(&handle, None, now).unwrap());
        assert!(uploads.begin(&handle, None, now).is_ok());
    }

    #[test]
    fn a_token_holds_only_so_much_with_the_files_being_put() {
        let uploads = Uploads::default();
        let now = Instant::now();
        let [first, second, third, fourth] =
            [(); 4].map(|()| uploads.prepare("laptop", now).unwrap());
        // Concurrent unsized uploads each reserve a full `MAX_FILE_BYTES` while in flight.
        let a = uploads.begin(&first, None, now).unwrap();
        let b = uploads.begin(&second, None, now).unwrap();
        assert_eq!((a.limit, b.limit), (MAX_FILE_BYTES, MAX_FILE_BYTES));
        assert_eq!(
            uploads.begin(&third, None, now).err(),
            Some(PutRefused::Full { room: 0 })
        );
        // Dropped upload returns its reservation; declared length reserves only that size.
        drop(b);
        let c = uploads.begin(&third, Some(3), now).unwrap();
        assert_eq!(c.limit, 3);
        a.put(vec![0; MAX_FILE_BYTES - 1].into()).unwrap();
        let room = MAX_FILE_BYTES - 2;
        let d = uploads.begin(&fourth, None, now).unwrap();
        assert_eq!(d.limit, room);
        assert_eq!(d.too_large(), PutRefused::Full { room });
        drop(d);
        assert_eq!(
            uploads.begin(&fourth, Some(room + 1), now).err(),
            Some(PutRefused::Full { room })
        );
        assert_eq!(
            uploads.begin(&fourth, Some(MAX_FILE_BYTES + 1), now).err(),
            Some(PutRefused::TooLarge)
        );
        c.put(Bytes::from_static(b"abc")).unwrap();
        assert_eq!(uploads.begin(&fourth, None, now).unwrap().limit, room);

        // Separate tokens have independent quotas.
        let other = uploads.prepare("phone", now).unwrap();
        assert_eq!(
            uploads.begin(&other, None, now).unwrap().limit,
            MAX_FILE_BYTES
        );

        uploads.used(&[first]);
        assert_eq!(
            uploads.begin(&fourth, None, now).unwrap().limit,
            MAX_FILE_BYTES
        );
    }

    #[test]
    fn a_token_prepares_only_so_many_and_expired_ones_are_forgotten() {
        let uploads = Uploads::default();
        let start = Instant::now();
        for _ in 0..PREPARED_PER_TOKEN {
            uploads.prepare("laptop", start).unwrap();
        }
        assert_eq!(uploads.prepare("laptop", start), Err(TooMany));
        let theirs = uploads.prepare("phone", start).unwrap();
        // Any operation prunes expired entries.
        let later = start + UPLOAD_WITHIN;
        assert_eq!(uploads.file(&theirs, "phone", later), Err(Missing::Unknown));
        assert!(uploads.0.lock().unwrap().is_empty());
    }

    #[test]
    fn a_file_being_put_holds_its_slot_and_room_past_the_expiry() {
        let uploads = Uploads::default();
        let start = Instant::now();
        let [first, second] = [(); 2].map(|()| uploads.prepare("laptop", start).unwrap());
        let a = uploads.begin(&first, None, start).unwrap();
        let b = uploads.begin(&second, None, start).unwrap();

        // Once past expiry, in-flight transfers keep their slots and quota until dropped.
        let later = start + UPLOAD_WITHIN;
        let new = uploads.prepare("laptop", later).unwrap();
        assert_eq!(
            uploads.begin(&new, None, later).err(),
            Some(PutRefused::Full { room: 0 })
        );
        for _ in 3..PREPARED_PER_TOKEN {
            uploads.prepare("laptop", later).unwrap();
        }
        assert_eq!(uploads.prepare("laptop", later), Err(TooMany));

        // Dropping the transfers frees both slots and quota.
        drop((a, b));
        assert_eq!(uploads.file(&first, "laptop", later), Err(Missing::Unknown));
        assert_eq!(
            uploads.begin(&new, None, later).unwrap().limit,
            MAX_FILE_BYTES
        );
        assert!(uploads.prepare("laptop", later).is_ok());
    }
}
