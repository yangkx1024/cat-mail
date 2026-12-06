//! `catmail restore --check` reads a file and changes nothing: it needs no data
//! directory, and makes none.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn catmail(data: &Path, args: &[&str]) -> Output {
    catmail_told(data, args, "")
}

/// With `stdin` piped to it.
fn catmail_told(data: &Path, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_catmail"))
        .arg("--data-dir")
        .arg(data)
        .arg("--config-dir")
        .arg(data.with_extension("config"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Closed after: one that reads none of it is no failure of the test's.
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    child.wait_with_output().unwrap()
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

#[test]
fn a_backup_with_passwords_takes_its_passphrase_from_stdin() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sealed.catmailbackup");
    let file = file.to_str().unwrap();
    let made = dir.path().join("made");
    let fresh = dir.path().join("fresh");

    // Nothing to ask (no terminal), and nothing said of where it comes from.
    let asked = catmail(&made, &["backup", "--passwords", file]);
    assert!(!asked.status.success());
    let stderr = String::from_utf8_lossy(&asked.stderr);
    assert!(stderr.contains("--passphrase-stdin"), "{stderr}");
    let empty = catmail_told(
        &made,
        &["backup", "--passwords", "--passphrase-stdin", file],
        "\n",
    );
    assert!(!empty.status.success());
    assert!(!Path::new(file).exists());

    let args = ["backup", "--passwords", "--passphrase-stdin", file];
    let sealed = catmail_told(&made, &args, "correct horse\n");
    assert!(sealed.status.success(), "{sealed:?}");
    let stdout = String::from_utf8_lossy(&sealed.stdout);
    assert!(stdout.contains("encrypted with the passphrase"), "{stdout}");
    // No account, so no password: it doesn't say it has any.
    assert!(stdout.contains("No password either"), "{stdout}");
    let bytes = std::fs::read(file).unwrap();
    assert!(bytes.starts_with(b"age-encryption.org/v1\n"));

    let args = ["--json", "restore", "--check", "--passphrase-stdin", file];
    let checked = catmail_told(&fresh, &args, "correct horse\r\n");
    assert!(checked.status.success(), "{checked:?}");
    let stdout = String::from_utf8_lossy(&checked.stdout);
    assert!(stdout.contains(r#""passwords": false"#), "{stdout}");

    let wrong = catmail_told(&fresh, &args, "another\n");
    assert!(!wrong.status.success());
    let stderr = String::from_utf8_lossy(&wrong.stderr);
    assert!(stderr.contains("passphrase isn't the one"), "{stderr}");
    // Without it, and no one to ask.
    let unasked = catmail(&fresh, &["restore", "--check", file]);
    assert!(!unasked.status.success());
    let stderr = String::from_utf8_lossy(&unasked.stderr);
    assert!(stderr.contains("--passphrase-stdin"), "{stderr}");
    assert!(!fresh.exists());
}
