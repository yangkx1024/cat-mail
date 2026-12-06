//! `catmail restore --check` reads a file and changes nothing: it needs no data
//! directory, and makes none.

use std::path::Path;
use std::process::{Command, Output};

fn catmail(data: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_catmail"))
        .arg("--data-dir")
        .arg(data)
        .arg("--config-dir")
        .arg(data.with_extension("config"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn checking_a_backup_leaves_no_data_directory() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mail.catmailbackup");
    let file = file.to_str().unwrap();
    let made = catmail(&dir.path().join("made"), &["backup", file]);
    assert!(made.status.success(), "{made:?}");

    let fresh = dir.path().join("fresh");
    for args in [
        &["restore", "--check", file][..],
        &["--json", "restore", "--check", file],
    ] {
        let checked = catmail(&fresh, args);
        assert!(checked.status.success(), "{checked:?}");
        assert!(!fresh.exists(), "{args:?} made the data directory");
    }
    let stdout = String::from_utf8_lossy(&catmail(&fresh, &["restore", "--check", file]).stdout)
        .into_owned();
    assert!(stdout.starts_with("The backup is whole"), "{stdout}");

    // One that is no backup is told, there too.
    let not = dir.path().join("not.catmailbackup");
    std::fs::write(&not, "some text, not a backup at all").unwrap();
    let checked = catmail(&fresh, &["restore", "--check", not.to_str().unwrap()]);
    assert!(!checked.status.success());
    let stderr = String::from_utf8_lossy(&checked.stderr);
    assert!(stderr.contains("not a catmail backup"), "{stderr}");
    assert!(!fresh.exists());
}
