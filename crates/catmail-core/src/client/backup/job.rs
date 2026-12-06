//! A backup being written or read, as whoever started it sees it: how far along it is,
//! and a way to stop it. One that holds the mail takes minutes.

use std::io::{self, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use tokio::sync::watch;

use crate::{Error, Result};

/// How far a backup or a restore is, in bytes of what it has to read: the database and
/// the files of a backup being made, the file of one being restored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
}

impl Progress {
    /// From 0 to 1.
    pub fn fraction(self) -> f32 {
        if self.total == 0 {
            return 1.0;
        }
        (self.done as f64 / self.total as f64).min(1.0) as f32
    }
}

/// How often the progress is told of, at most: in this many steps from start to end.
const STEPS: u64 = 200;

/// A backup or a restore under way: made by whoever starts one, given along
/// ([`MailClient::back_up`](crate::MailClient::back_up),
/// [`MailClient::stage_restore`](crate::MailClient::stage_restore)) and kept, to follow
/// it and to stop it. One for each.
///
/// Stopped, the backup or restore fails with [`Error::Cancelled`] and leaves nothing
/// behind: no file, nothing staged. A [`cancel`](Self::cancel) that comes as it ends is
/// too late, and it succeeds.
#[derive(Clone, Debug, Default)]
pub struct Job(Arc<Inner>);

#[derive(Debug, Default)]
struct Inner {
    cancelled: AtomicBool,
    /// Past where it can be stopped: what fails from here on failed of itself.
    settled: AtomicBool,
    /// Every byte read, where `progress` has the count it last told of.
    done: AtomicU64,
    progress: watch::Sender<Option<Progress>>,
}

impl Job {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stops it at the next chance, which is soon.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }

    /// How far it is. `None` until it knows how much there is: while the database is
    /// copied for a backup, which has no measure.
    pub fn progress(&self) -> Option<Progress> {
        *self.0.progress.borrow()
    }

    /// Waits until the progress is other than `seen`, and returns it. Never ends once
    /// the job has: for beside what the job is for, dropped with it. Needs no runtime.
    pub async fn progress_after(&self, seen: Option<Progress>) -> Option<Progress> {
        let mut progress = self.0.progress.subscribe();
        match progress.wait_for(|now| *now != seen).await {
            Ok(now) => *now,
            // The sender is this job's own.
            Err(_) => seen,
        }
    }

    /// [`Error::Cancelled`] once it was stopped.
    pub(crate) fn check(&self) -> Result<()> {
        match self.is_cancelled() {
            true => Err(Error::Cancelled),
            false => Ok(()),
        }
    }

    /// [`check`](Self::check), for where the work speaks of files.
    pub(crate) fn check_io(&self) -> io::Result<()> {
        match self.is_cancelled() {
            true => Err(io::Error::other("cancelled")),
            false => Ok(()),
        }
    }

    /// [`check_io`](Self::check_io) for the last time: not stopped by now, the work goes
    /// on to its end whatever [`cancel`](Self::cancel) says, and a failure after this
    /// is its own ([`outcome`](Self::outcome)), not that it was stopped.
    pub(crate) fn settle(&self) -> io::Result<()> {
        self.check_io()?;
        self.0.settled.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// What a failure of the job's work is to its caller: that it was stopped, if it
    /// was, whatever the work made of that.
    pub(crate) fn outcome<T>(&self, result: Result<T>) -> Result<T> {
        let stopped = self.is_cancelled() && !self.0.settled.load(Ordering::SeqCst);
        match result {
            Err(_) if stopped => Err(Error::Cancelled),
            result => result,
        }
    }

    /// There are `total` bytes to read, none of them read yet.
    pub(crate) fn begin(&self, total: u64) {
        self.0.done.store(0, Ordering::SeqCst);
        self.0
            .progress
            .send_replace(Some(Progress { done: 0, total }));
    }

    /// `from`, counted as it is read, and failing once the job is stopped.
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
        // Not for every buffer: whoever follows it redraws for each.
        let step = (total / STEPS).max(1);
        if done >= total || done.saturating_sub(told) >= step {
            let done = done.min(total);
            self.0.progress.send_replace(Some(Progress { done, total }));
        }
    }
}

/// See [`Job::reading`].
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
        // Less than a step: not told of.
        counted.read_exact(&mut buf).unwrap();
        assert_eq!(job.progress().unwrap().done, 0);
        let mut buf = [0u8; 2];
        counted.read_exact(&mut buf).unwrap();
        assert_eq!(job.progress().unwrap().done, 5);

        io::copy(&mut counted, &mut io::sink()).unwrap();
        let end = job.progress().unwrap();
        assert_eq!((end.done, end.total), (1000, 1000));
        assert_eq!(end.fraction(), 1.0);

        // Whoever follows it hears of what it hasn't seen.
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

        // Too late to stop it: what fails then is told as it is.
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
