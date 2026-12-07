//! Atomic file writes and safe file removal for settings, themes, autostart entries,
//! and the single-instance socket.

use std::path::Path;

/// Writes `contents` to `path` via a sibling temporary file so crashes never leave a
/// partial file. Creates missing parent directories.
///
/// Syncs file data before renaming so a power loss cannot leave an empty file. On Unix,
/// also syncs the parent directory so the rename persists (Windows does not support
/// syncing directory handles).
pub(crate) fn write_atomically(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(contents)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    Ok(())
}

/// Removes the file at `path`, succeeding if it does not exist.
pub(crate) fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_written_whole_in_a_folder_made_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new").join("file.json");
        write_atomically(&path, b"old").unwrap();
        write_atomically(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        // Verify no temporary files remain next to the target.
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
    }

    #[test]
    fn removing_a_file_that_is_not_there_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        remove_if_present(&path).unwrap();
        std::fs::write(&path, b"").unwrap();
        remove_if_present(&path).unwrap();
        assert!(!path.exists());
        // Removing a directory as a file still fails.
        assert!(remove_if_present(dir.path()).is_err());
    }
}
