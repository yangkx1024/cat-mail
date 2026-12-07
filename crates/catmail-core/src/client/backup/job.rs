//! Progress tracking and cancellation handle for backup and restore jobs (full-mail
//! operations can take minutes).

use std::io::{self, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use tokio::sync::watch;

use crate::{Error, Result};

/// Byte-level progress of an active backup or restore operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
}

impl Progress {
    /// Returns completion fraction in `[0.0, 1.0]`.
    pub fn fraction(self) -> f32 {
        if self.total == 0 {
            return 1.0;
        }
        (self.done as f64 / self.total as f64).min(1.0) as f32
    }
}

/// Maximum number of progress updates emitted across the job's byte span.
const STEPS: u64 = 200;

/// Progress and cancellation handle passed to
/// [`MailClient::back_up`](crate::MailClient::back_up) and
/// [`MailClient::stage_restore`](crate::MailClient::stage_restore) (one per operation).
///
/// Cancelling fails the operation with [`Error::Cancelled`] and cleans up partial output.
/// A [`cancel`](Self::cancel) called after the final commit point lets the operation
/// succeed.
#[derive(Clone, Debug, Default)]
pub struct Job(Arc<Inner>);

#[derive(Debug, Default)]
struct Inner {
    cancelled: AtomicBool,
    /// Set once the operation passes its point of no return; later failures report their
    /// own error instead of cancellation.
    settled: AtomicBool,
    /// Cumulative bytes read across `Counted` readers; `progress` holds the last emitted count.
    done: AtomicU64,
    progress: watch::Sender<Option<Progress>>,
}

impl Job {
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation; the operation stops at its next read or checkpoint.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }

    /// Returns current progress, or `None` while the total byte count is not yet known
    /// (such as while snapshotting the database).
    pub fn progress(&self) -> Option<Progress> {
        *self.0.progress.borrow()
    }

    /// Waits until progress differs from `seen` and returns it.
    ///
    /// Never resolves after the job finishes, so callers pair it with the operation future
    /// rather than awaiting indefinitely. Does not require a Tokio runtime.
    pub async fn progress_after(&self, seen: Option<Progress>) -> Option<Progress> {
        let mut progress = self.0.progress.subscribe();
        match progress.wait_for(|now| *now != seen).await {
            Ok(now) => *now,
            // `Job` itself owns the sender, so this branch is unreachable while alive.
            Err(_) => seen,
        }
    }

    /// Returns [`Error::Cancelled`] if cancelled.
    pub(crate) fn check(&self) -> Result<()> {
        match self.is_cancelled() {
            true => Err(Error::Cancelled),
            false => Ok(()),
        }
    }

    /// Returns an `io::Error` if cancelled, for use inside `std::io::Read` adapters.
    pub(crate) fn check_io(&self) -> io::Result<()> {
        match self.is_cancelled() {
            true => Err(io::Error::other("cancelled")),
            false => Ok(()),
        }
    }

    /// Checks for cancellation one final time and marks the job settled so later errors
    /// surface directly rather than mapping to [`Error::Cancelled`] in
    /// [`outcome`](Self::outcome).
    pub(crate) fn settle(&self) -> io::Result<()> {
        self.check_io()?;
        self.0.settled.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Translates errors into [`Error::Cancelled`] when the job was cancelled before
    /// settling.
    pub(crate) fn outcome<T>(&self, result: Result<T>) -> Result<T> {
        let stopped = self.is_cancelled() && !self.0.settled.load(Ordering::SeqCst);
        match result {
            Err(_) if stopped => Err(Error::Cancelled),
            result => result,
        }
    }

    /// Initializes progress reporting for `total` bytes.
    pub(crate) fn begin(&self, total: u64) {
        self.0.done.store(0, Ordering::SeqCst);
        self.0
            .progress
            .send_replace(Some(Progress { done: 0, total }));
    }

    /// Wraps `from` to track read progress and abort with an I/O error if cancelled.
    pub(crate) fn reading<R: Read>(&self, from: R) -> Counted<R> {
        Counted {
            from,
            job: self.clone(),
        }
    }

    fn read(&self, bytes: u64) {
        let done = self.0.done.fetch_add(bytes, Ordering::SeqCst) + bytes;
        let Some(Progress { done: told, total }) = self.progress() else {
            return;
        };
        // Throttle updates to `STEPS` increments so UI observers do not redraw on every read.
        let step = (total / STEPS).max(1);
        if done >= total || done.saturating_sub(told) >= step {
            let done = done.min(total);
            self.0.progress.send_replace(Some(Progress { done, total }));
        }
    }
}

/// Reader wrapper returned by [`Job::reading`].
pub(crate) struct Counted<R> {
    from: R,
    job: Job,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.job.check_io()?;
        let n = self.from.read(buf)?;
        self.job.read(n as u64);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_read_is_counted_and_told_of_in_steps() {
        let job = Job::new();
        assert_eq!(job.progress(), None, "nothing to measure yet");
        let data = vec![7u8; 1000];
        job.begin(1000);
        assert_eq!(job.progress().unwrap().fraction(), 0.0);

        let mut counted = job.reading(&data[..]);
        let mut buf = [0u8; 3];
        // Reads smaller than one step do not trigger an update yet.
        counted.read_exact(&mut buf).unwrap();
        assert_eq!(job.progress().unwrap().done, 0);
        let mut buf = [0u8; 2];
        counted.read_exact(&mut buf).unwrap();
        assert_eq!(job.progress().unwrap().done, 5);

        io::copy(&mut counted, &mut io::sink()).unwrap();
        let end = job.progress().unwrap();
        assert_eq!((end.done, end.total), (1000, 1000));
        assert_eq!(end.fraction(), 1.0);

        // Callers passing stale progress receive the latest value immediately.
        let seen = Some(Progress {
            done: 5,
            total: 1000,
        });
        assert_eq!(pollster::block_on(job.progress_after(seen)), Some(end));
        assert_eq!(pollster::block_on(job.progress_after(None)), Some(end));
    }

    #[test]
    fn a_stopped_job_reads_no_more_and_says_so_whatever_failed() {
        let job = Job::new();
        job.begin(4);
        let mut counted = job.reading(&b"data"[..]);
        let mut buf = [0u8; 2];
        counted.read_exact(&mut buf).unwrap();
        job.check().unwrap();
        let other = job.clone();
        other.cancel();
        assert!(counted.read(&mut buf).is_err());
        assert!(matches!(job.check(), Err(Error::Cancelled)));
        let failed: Result<()> = Err(Error::Backup("the backup is damaged".into()));
        assert!(matches!(job.outcome(failed), Err(Error::Cancelled)));
        assert!(job.outcome(Ok(())).is_ok(), "too late to stop it");

        // After settling, report the actual failure instead of cancellation.
        let late = Job::new();
        late.settle().unwrap();
        late.cancel();
        let failed: Result<()> = Err(Error::Backup("the disk is full".into()));
        assert!(matches!(late.outcome(failed), Err(Error::Backup(_))));
        assert!(job.settle().is_err(), "stopped before");

        let running = Job::new();
        let failed: Result<()> = Err(Error::Backup("the backup is damaged".into()));
        assert!(matches!(running.outcome(failed), Err(Error::Backup(_))));
    }

    #[test]
    fn nothing_to_read_is_all_read() {
        let empty = Progress { done: 0, total: 0 };
        assert_eq!(empty.fraction(), 1.0);
    }
}
