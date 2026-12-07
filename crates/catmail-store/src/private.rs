//! Helpers for creating files and directories readable only by the current user, because
//! they hold full messages. On Unix this sets mode `0600` or `0700`; on other platforms,
//! entries inherit the parent directory's ACL (the user profile's ACL for the default data
//! directory).

use std::fs::{self, File};
use std::io;
use std::path::Path;

/// Creates `dir` (whose parent must exist) readable only by the current user. Existing
/// directories are left unchanged.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder
    };
    #[cfg(not(unix))]
    let builder = fs::DirBuilder::new();
    match builder.create(dir) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && dir.is_dir() => Ok(()),
        result => result,
    }
}

/// Removes group and other permissions from a file or directory, such as one created by
/// an older version. Does nothing if the path does not exist or on non-Unix platforms.
pub(crate) fn make_private(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = match fs::metadata(path) {
            Ok(metadata) => metadata.permissions(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let mode = permissions.mode();
        if mode & 0o077 != 0 {
            permissions.set_mode(mode & !0o077);
            fs::set_permissions(path, permissions)?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Creates an empty file at `path` readable only by the current user if it does not exist.
/// Sets the restrictive mode at creation rather than afterward so no other reader can open
/// the file in the meantime.
pub(crate) fn new_file(path: &Path) -> io::Result<()> {
    private_file_options()
        .write(true)
        .truncate(false)
        .open(path)
        .map(drop)
}

/// Returns `OpenOptions` that create a file readable only by the current user (see
/// `new_file` for why the mode is set at creation). The caller chooses the access flags.
pub fn private_file_options() -> fs::OpenOptions {
    let mut options = File::options();
    options.create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_existing_file_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, b"x").unwrap();
        new_file(&file).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"x");
    }
}
