//! Translates Flatpak portal update monitor signals into [`Update`] states.

use super::{Failure, Update};

/// Commit hashes reported by the portal: running commit, locally installed commit, and remote commit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Commits {
    pub running: String,
    pub local: String,
    pub remote: String,
}

/// Update installation progress reported by the portal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Progress {
    /// Operation `op` of `n_ops` (0-indexed) at `percent` completion.
    Running {
        op: u32,
        n_ops: u32,
        percent: u32,
    },
    /// Remote commit is already installed locally.
    Empty,
    Done,
    /// D-Bus error name and message.
    Failed {
        error: String,
        message: String,
    },
}

/// D-Bus error names indicating permission, missing portal, or user-denial failures.
const NOT_SUPPORTED: &str = "org.freedesktop.DBus.Error.NotSupported";
const SERVICE_UNKNOWN: &str = "org.freedesktop.DBus.Error.ServiceUnknown";
pub(super) const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";

/// Stateful translator tracking Flatpak monitor commits and active installations into [`Update`] values.
#[derive(Default)]
pub(super) struct Tracker {
    commits: Commits,
    installing: bool,
}

impl Tracker {
    /// Updates tracked commit hashes and returns the resulting [`Update`] state.
    pub fn available(&mut self, commits: Commits) -> Option<Update> {
        self.commits = commits;
        if self.installing {
            // Progress signals determine when the active installation finishes.
            return Some(Update::Installing(None));
        }
        self.settled()
    }

    /// Marks an installation as in progress.
    pub fn install(&mut self) -> Update {
        self.installing = true;
        Update::Installing(None)
    }

    /// Clears active installation state after a portal call fails before starting.
    pub fn not_installing(&mut self, why: String) -> Update {
        self.installing = false;
        Update::Failed(Failure::Other(why))
    }

    /// Fails any active installation if the portal exits the bus.
    pub fn portal_left(&mut self) -> Option<Update> {
        self.installing
            .then(|| self.not_installing("the Flatpak portal stopped".into()))
    }

    pub fn progress(&mut self, progress: Progress) -> Option<Update> {
        self.installing = matches!(progress, Progress::Running { .. });
        match progress {
            Progress::Running { op, n_ops, percent } => {
                Some(Update::Installing(overall(op, n_ops, percent)))
            }
            Progress::Empty => {
                // Another tool (such as the software center) installed the remote commit since the last check.
                self.commits.local.clone_from(&self.commits.remote);
                self.settled()
            }
            Progress::Done => {
                self.commits.local.clone_from(&self.commits.remote);
                Some(Update::Ready)
            }
            Progress::Failed { error, message } => Some(Update::Failed(match error.as_str() {
                NOT_SUPPORTED | SERVICE_UNKNOWN => Failure::Elsewhere,
                ACCESS_DENIED => Failure::NotAllowed,
                _ => Failure::Other(plain(&error, &message)),
            })),
        }
    }

    /// Computes the [`Update`] state from the current commits when no installation is running.
    fn settled(&self) -> Option<Update> {
        let Commits {
            running,
            local,
            remote,
        } = &self.commits;
        if remote != local {
            Some(Update::Available)
        } else if local != running {
            Some(Update::Ready)
        } else {
            None
        }
    }
}

/// Strips the `GDBus.Error:<error>: ` prefix added by GLib, falling back to `error` if the message is empty.
fn plain(error: &str, message: &str) -> String {
    let message = message
        .strip_prefix("GDBus.Error:")
        .and_then(|rest| rest.strip_prefix(error))
        .and_then(|rest| rest.strip_prefix(": "))
        .unwrap_or(message);
    if message.is_empty() { error } else { message }.to_owned()
}

/// Computes overall completion percentage across `n_ops` operations, returning `None` when `n_ops` is zero.
fn overall(op: u32, n_ops: u32, percent: u32) -> Option<u8> {
    if n_ops == 0 {
        return None;
    }
    let done = (u64::from(op.min(n_ops)) * 100 + u64::from(percent.min(100))) / u64::from(n_ops);
    u8::try_from(done.min(100)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commits(running: &str, local: &str, remote: &str) -> Commits {
        Commits {
            running: running.into(),
            local: local.into(),
            remote: remote.into(),
        }
    }

    #[test]
    fn a_newer_commit_is_an_update_to_install_or_to_restart_into() {
        let mut tracker = Tracker::default();
        assert_eq!(
            tracker.available(commits("a", "a", "b")),
            Some(Update::Available)
        );
        // Software center installed the remote commit in the background.
        assert_eq!(
            tracker.available(commits("a", "b", "b")),
            Some(Update::Ready)
        );
        // A newer remote commit supersedes restarting into the locally installed one.
        assert_eq!(
            tracker.available(commits("a", "b", "c")),
            Some(Update::Available)
        );
        // Remote rollback matches the running commit again.
        assert_eq!(tracker.available(commits("a", "a", "a")), None);
    }

    #[test]
    fn installing_ends_installed_or_failed() {
        let mut tracker = Tracker::default();
        tracker.available(commits("a", "a", "b"));
        assert_eq!(tracker.install(), Update::Installing(None));
        let running = |op, n_ops, percent| Progress::Running { op, n_ops, percent };
        assert_eq!(
            tracker.progress(running(0, 0, 0)),
            Some(Update::Installing(None))
        );
        assert_eq!(
            tracker.progress(running(1, 2, 50)),
            Some(Update::Installing(Some(75)))
        );
        // Monitor checks during installation keep the Installing state.
        assert_eq!(
            tracker.available(commits("a", "a", "b")),
            Some(Update::Installing(None))
        );
        assert_eq!(tracker.progress(Progress::Done), Some(Update::Ready));
        // Subsequent monitor check confirms Ready state.
        assert_eq!(
            tracker.available(commits("a", "b", "b")),
            Some(Update::Ready)
        );

        let mut tracker = Tracker::default();
        tracker.available(commits("a", "a", "b"));
        tracker.install();
        let failed = |error: &str, message: &str| Progress::Failed {
            error: error.into(),
            message: message.into(),
        };
        let permissions = failed(NOT_SUPPORTED, "new version requires new permissions");
        assert_eq!(
            tracker.progress(permissions),
            Some(Update::Failed(Failure::Elsewhere))
        );
        assert_eq!(
            tracker.progress(failed(ACCESS_DENIED, "not allowed")),
            Some(Update::Failed(Failure::NotAllowed))
        );
        let other = tracker.progress(failed("org.freedesktop.DBus.Error.Failed", "no network"));
        assert_eq!(
            other,
            Some(Update::Failed(Failure::Other("no network".into())))
        );
        // Portal could not display its permission dialog.
        let no_dialog = failed(
            SERVICE_UNKNOWN,
            "GDBus.Error:org.freedesktop.DBus.Error.ServiceUnknown: The name is not activatable",
        );
        assert_eq!(
            tracker.progress(no_dialog),
            Some(Update::Failed(Failure::Elsewhere))
        );
        // Subsequent check reports Available again after installation stops.
        assert_eq!(
            tracker.available(commits("a", "a", "b")),
            Some(Update::Available)
        );
    }

    #[test]
    fn nothing_to_install_is_what_the_commits_say() {
        let mut tracker = Tracker::default();
        tracker.available(commits("a", "a", "b"));
        tracker.install();
        // Software center finished installing the update right before the check.
        assert_eq!(tracker.progress(Progress::Empty), Some(Update::Ready));
    }

    #[test]
    fn the_overall_progress_spans_the_operations() {
        assert_eq!(overall(0, 0, 0), None);
        assert_eq!(overall(0, 1, 40), Some(40));
        assert_eq!(overall(0, 2, 100), Some(50));
        assert_eq!(overall(1, 2, 0), Some(50));
        // Out-of-range inputs clamp to 100%.
        assert_eq!(overall(5, 2, 300), Some(100));
    }

    #[test]
    fn a_portal_that_leaves_ends_an_installation_only() {
        let mut tracker = Tracker::default();
        tracker.available(commits("a", "a", "b"));
        assert_eq!(tracker.portal_left(), None);
        tracker.install();
        assert!(matches!(
            tracker.portal_left(),
            Some(Update::Failed(Failure::Other(_)))
        ));
        assert_eq!(tracker.portal_left(), None);
    }

    #[test]
    fn a_message_over_dbus_is_told_without_its_error_name() {
        let error = "org.freedesktop.DBus.Error.Failed";
        let over_dbus = format!("GDBus.Error:{error}: Remote not found");
        assert_eq!(plain(error, &over_dbus), "Remote not found");
        assert_eq!(plain(error, "No network"), "No network");
        assert_eq!(plain(error, ""), error);
    }
}
