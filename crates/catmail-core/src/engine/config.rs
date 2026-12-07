use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};

use directories::ProjectDirs;

use crate::{Error, Result};

/// The application ID used as the macOS bundle ID, Flatpak ID, and Wayland app ID.
/// Platform directory paths are built from its three parts; see
/// `docs/architecture/packaging.md`.
pub const APP_ID: &str = "net.yangkx.catmail";

/// Local storage paths for catmail state.
#[derive(Debug, Clone)]
pub struct Config {
    data_dir: PathBuf,
}

impl Config {
    /// Returns the default data directory for the current platform:
    /// `$XDG_DATA_HOME/catmail` on Linux,
    /// `~/Library/Application Support/net.yangkx.catmail` on macOS, and
    /// `%APPDATA%\yangkx\catmail\data` on Windows.
    pub fn platform_default() -> Result<Self> {
        let dirs = project_dirs().ok_or(Error::NoDataDir)?;
        Ok(Self::with_data_dir(dirs.data_dir()))
    }

    /// Returns the platform directory where frontends store their settings:
    /// `$XDG_CONFIG_HOME/catmail` on Linux,
    /// `~/Library/Application Support/net.yangkx.catmail` on macOS, and
    /// `%APPDATA%\yangkx\catmail\config` on Windows.
    pub fn platform_config_dir() -> Option<PathBuf> {
        project_dirs().map(|dirs| dirs.config_dir().to_path_buf())
    }

    pub fn with_data_dir(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("catmail.db")
    }

    pub fn blob_dir(&self) -> PathBuf {
        self.data_dir.join("blobs")
    }

    pub fn lock_path(&self) -> PathBuf {
        self.data_dir.join("lock")
    }

    /// Directory for temporary files that frontends pass to external programs, such as a
    /// message page opened in a browser. Opening the engine clears this directory.
    pub fn handoff_dir(&self) -> PathBuf {
        self.data_dir.join("handoff")
    }

    /// Cache directory for remote images the user chose to display, so later views do not
    /// fetch them again.
    pub fn image_cache_dir(&self) -> PathBuf {
        self.data_dir.join("remote-images")
    }

    pub fn log_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    /// Staging directory where a restored backup is read and verified until the next
    /// engine startup swaps it into place; see `backup::restore`.
    pub(crate) fn restore_dir(&self) -> PathBuf {
        self.data_dir.join("restore")
    }

    /// Temporary directory where database snapshots for backups are assembled. Opening the
    /// engine clears this directory.
    pub(crate) fn backup_work_dir(&self) -> PathBuf {
        self.data_dir.join("backup.tmp")
    }

    /// Prepares the data directory before [`lock`](Self::lock). Creates the directory if
    /// needed (see `create_data_dir`), returns [`Error::DataDirNotOwned`] if another user
    /// owns it, and logs a warning if other users can list it. Opening the engine runs
    /// this step unless the caller provides a lock
    /// ([`MailClient::builder_locked`](crate::MailClient::builder_locked)).
    pub fn prepare_data_dir(&self) -> Result<()> {
        create_data_dir(&self.data_dir)?;
        warn_if_listable(&self.data_dir);
        Ok(())
    }

    /// Locks the data directory (after [`prepare_data_dir`](Self::prepare_data_dir)) for
    /// exclusive use by one engine. Returns [`Error::AlreadyRunning`] if another engine
    /// in this or another process holds the lock. Retrying while another process holds it
    /// only opens one file. Opening the engine runs this step unless the caller provides
    /// a lock.
    pub fn lock(&self) -> Result<DataDirLock> {
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.lock_path())?;
        match file.try_lock() {
            Ok(()) => Ok(DataDirLock {
                config: self.clone(),
                _file: file,
            }),
            Err(TryLockError::WouldBlock) => Err(Error::AlreadyRunning(self.data_dir.clone())),
            Err(TryLockError::Error(e)) => Err(e.into()),
        }
    }
}

/// Exclusive lock on the data directory, held until this value is dropped; see
/// [`Config::lock`].
#[derive(Debug)]
pub struct DataDirLock {
    config: Config,
    _file: File,
}

impl DataDirLock {
    pub fn config(&self) -> &Config {
        &self.config
    }
}

/// Creates the data directory so only the current user can read it, because the database
/// holds message headers, message text, and drafts. Parent directories use normal
/// permissions. If the target directory already exists (for example, the user's home
/// directory), this keeps its permissions untouched because files created inside it are
/// private anyway, though the current user must still own it.
pub(crate) fn create_data_dir(dir: &Path) -> Result<()> {
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    // On Windows, the new directory inherits the user profile's ACL.
    catmail_store::create_private_dir(dir)?;
    check_data_dir_owner(dir)
}

/// Verifies that the current user owns `dir`. Another owner could swap files inside it,
/// or a symlink planted in a shared directory could point to an attacker-controlled
/// directory. A symlink to a directory owned by the current user is allowed. On Windows,
/// the user controls the directory's ACL.
fn check_data_dir_owner(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fs::metadata(dir)?.uid() != rustix::process::geteuid().as_raw() {
            return Err(Error::DataDirNotOwned(dir.to_path_buf()));
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Logs a warning once when `dir` is prepared if other users can list it, even though the
/// log file setup also creates it.
fn warn_if_listable(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Ok(metadata) = fs::metadata(dir) else {
            return;
        };
        let mode = metadata.mode() & 0o777;
        if mode & 0o077 != 0 {
            tracing::warn!(
                dir = %dir.display(),
                mode = format!("{mode:o}"),
                "other users can list the data directory; the files in it are private"
            );
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Builds platform directory lookup from `APP_ID`. Linux uses only the application name,
/// Windows uses the organization and application, and macOS uses all three parts.
fn project_dirs() -> Option<ProjectDirs> {
    let mut parts = APP_ID.splitn(3, '.');
    ProjectDirs::from(parts.next()?, parts.next()?, parts.next()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_id_is_qualifier_organization_application() {
        assert_eq!(APP_ID.split('.').count(), 3);
    }
}
