//! Engine configuration and tuning parameters set on the client builder, including
//! sizes, intervals, background sync, and body prefetch settings.

use std::time::Duration;

/// Background behavior and tuning settings configured on the engine builder.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EngineSettings {
    /// Schedule for background sync, if enabled (see `watch`).
    pub sync_in_background: Option<SyncSchedule>,
    /// Settings for background body prefetch, if enabled (see `prefetch`).
    pub prefetch: Option<BodyPrefetch>,
    /// Delay after a draft changes before background sync uploads it (see
    /// [`Engine::held_drafts`](crate::engine::Engine::held_drafts)).
    pub draft_upload_delay: Duration,
    pub tuning: EngineTuning,
}

/// Default value for [`EngineSettings::draft_upload_delay`].
const DEFAULT_DRAFT_UPLOAD_DELAY: Duration = Duration::from_secs(15);

impl Default for EngineSettings {
    fn default() -> Self {
        Self {
            sync_in_background: None,
            prefetch: None,
            draft_upload_delay: DEFAULT_DRAFT_UPLOAD_DELAY,
            tuning: EngineTuning::default(),
        }
    }
}

/// Batch sizes, size thresholds, and intervals used by the engine, configurable via
/// [`MailClientBuilder::tuning`](crate::MailClientBuilder::tuning) for tests or metered
/// connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineTuning {
    /// Number of new messages fetched per `UID FETCH` and committed per transaction
    /// \[200\].
    pub fetch_batch: usize,
    /// Maximum number of queued local changes sent per IMAP command, keeping UID sets
    /// for scattered messages bounded \[500\].
    pub replay_batch: usize,
    /// Maximum stored messages per flags `FETCH` and transaction on servers without
    /// `CONDSTORE`, keeping the response size bounded in memory \[5000\].
    pub flags_window: usize,
    /// Size limit (`RFC822.SIZE`) up to which opened messages are downloaded whole. Larger
    /// messages defer attachments until opened and skip text parts above this limit
    /// [2 MiB].
    pub whole_message_limit: u32,
    /// Idle duration after which a pooled on-demand connection sends a `NOOP` so servers
    /// and NAT gateways do not drop it, and dead connections are caught before use
    /// [4 minutes].
    pub keepalive: Duration,
    /// Delay after client startup before rebuilding bodies stored by an older content
    /// version so search indexes match current parsing [2 minutes, leaving time for the
    /// initial sync]. Opening a message rebuilds its body immediately.
    pub rebuild_delay: Duration,
}

impl Default for EngineTuning {
    fn default() -> Self {
        Self {
            fetch_batch: 200,
            replay_batch: 500,
            flags_window: 5000,
            whole_message_limit: 2 * 1024 * 1024,
            // Under 5 minutes so quiet connections stay alive as long as the old pool
            // idle cap. Most servers allow much longer (Gmail allows ~30 minutes), while
            // NetEase closes idle connections after 1 minute; keeping pooled connections
            // alive every 45 seconds would add constant NOOP traffic across all accounts.
            keepalive: Duration::from_secs(4 * 60),
            rebuild_delay: Duration::from_secs(2 * 60),
        }
    }
}

impl EngineTuning {
    /// Clamps batch sizes to at least 1 so `chunks` / `rchunks` never panic.
    pub(crate) fn checked(self) -> Self {
        Self {
            fetch_batch: self.fetch_batch.max(1),
            replay_batch: self.replay_batch.max(1),
            flags_window: self.flags_window.max(1),
            ..self
        }
    }
}

/// Timing parameters for background sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncSchedule {
    /// Interval between full syncs of all folders; between full syncs, only INBOX is
    /// watched [15 minutes].
    pub full_sync: Duration,
    /// Interval between INBOX checks on servers that do not support `IDLE` [2 minutes].
    pub poll: Duration,
    /// Interval for sending `NOOP` while waiting outside `IDLE` (between polls or
    /// retries) so the connection stays open [45 seconds, under NetEase's 1-minute idle
    /// timeout]. Between polls, an INBOX update returned in the `NOOP` response ends the
    /// wait early.
    pub keepalive: Duration,
    /// Maximum duration of a single `IDLE` command before restarting it to detect silent
    /// connection drops such as NAT timeouts [10 minutes].
    pub idle: Duration,
    /// Initial retry delay after a failure, doubling on consecutive failures up to
    /// `full_sync` [30 seconds]. Local changes retry immediately unless the server
    /// rejected login (which waits `full_sync` or until a manual sync succeeds) or the
    /// account is over its download limit (which waits `over_limit`).
    pub retry: Duration,
    /// Initial retry delay after system wake, doubling while shorter than `retry` before
    /// switching to normal `retry` backoff [2 seconds, because network recovery often
    /// lags wake by a few seconds].
    pub retry_after_wake: Duration,
    /// Delay after the server reports a download-limit error [1 hour]. Gmail typically
    /// clears limits after an hour (and Gmail and NetEase within a day), and retries in
    /// between may extend the penalty. Queued local changes also wait, unless a manual
    /// sync or system wake triggers an immediate attempt.
    pub over_limit: Duration,
}

impl Default for SyncSchedule {
    fn default() -> Self {
        Self {
            full_sync: Duration::from_secs(15 * 60),
            poll: Duration::from_secs(2 * 60),
            keepalive: Duration::from_secs(45),
            idle: Duration::from_secs(10 * 60),
            retry: Duration::from_secs(30),
            retry_after_wake: Duration::from_secs(2),
            over_limit: Duration::from_secs(60 * 60),
        }
    }
}

/// Configuration for background body prefetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BodyPrefetch {
    /// Maximum bytes prefetched per account per UTC day on Gmail [1 GiB]. Gmail suspends
    /// IMAP for up to a day past 2500 MB downloaded in a rolling window across all
    /// clients and user-opened messages, and its day boundary need not match UTC.
    pub gmail_daily_budget: u64,
    /// Maximum bytes prefetched per account per UTC day on other servers [200 MiB]. Most
    /// servers do not document limits; NetEase (163, 126) throttles after syncing a few
    /// thousand messages.
    pub daily_budget: u64,
    /// Size limit (`RFC822.SIZE`) up to which prefetch downloads messages with all
    /// attachments; larger messages prefetch text parts only [256 KiB]. Most email falls
    /// below this limit and opens offline with attachments included.
    pub whole_limit: u32,
    /// Number of prefetched bodies committed and announced in one batch \[20\].
    pub batch: usize,
    /// Initial retry delay after a connection or login failure, doubling on consecutive
    /// failures up to 30 minutes [30 seconds].
    pub retry: Duration,
}

impl Default for BodyPrefetch {
    fn default() -> Self {
        Self {
            gmail_daily_budget: 1024 * 1024 * 1024,
            daily_budget: 200 * 1024 * 1024,
            whole_limit: 256 * 1024,
            batch: 20,
            retry: Duration::from_secs(30),
        }
    }
}
