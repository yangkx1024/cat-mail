//! Headless tests for attachment tools: preview, save all, and drag-out.

use std::path::PathBuf;

use super::{TestMail, WAIT, open_message, wait_until};

fn handoff_files(mail: &TestMail) -> Vec<PathBuf> {
    fn walk(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(
        &mail.client.config().handoff_dir().join("attachments"),
        &mut files,
    );
    files
}

#[test]
fn attachment_chips_preview_and_offer_save_all() {
    let raw = "From: Bob <bob@example.com>\r\nTo: alice@example.com\r\nSubject: Two files\r\n\
        Date: Sat, 17 Oct 2026 11:00:00 +0800\r\nMessage-ID: <files@example.com>\r\n\
        Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
        --b\r\nContent-Type: text/plain\r\n\r\nSee attached.\r\n\
        --b\r\nContent-Type: text/plain; name=\"note.txt\"\r\n\
        Content-Disposition: attachment; filename=\"note.txt\"\r\n\r\nhello\r\n\
        --b\r\nContent-Type: application/pdf; name=\"invoice.pdf\"\r\n\
        Content-Disposition: attachment; filename=\"invoice.pdf\"\r\n\r\n%PDF-1.4\r\n\
        --b--\r\n";
    let mail = TestMail::start_with_messages(&[raw]);
    let dest = tempfile::tempdir().unwrap();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.on_open_dialog(vec![dest.path().to_path_buf()]).unwrap();
    open_message(app, "Two files");
    app.wait_for_within("id:reader >> id:attachment-chip >> nth=0", WAIT)
        .unwrap();
    wait_until("the attachments are listed", || {
        let texts = app.screen().texts().join("\n");
        texts.contains("note.txt") && texts.contains("invoice.pdf")
    });
    app.wait_for_within("id:reader >> label:Save all", WAIT)
        .unwrap();
    assert!(
        app.screen()
            .matches("id:reader >> id:attachment-preview")
            .unwrap()
    );

    // Clicking a safe attachment previews it through one handoff copy.
    app.press("id:reader >> id:attachment-preview >> nth=0")
        .unwrap();
    wait_until("the preview handoff file appears", || {
        handoff_files(&mail)
            .iter()
            .any(|path| path.file_name().is_some_and(|n| n == "note.txt"))
    });
    let files = handoff_files(&mail);
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(std::fs::read(&files[0]).unwrap(), b"hello");

    // Save all writes every attachment into the chosen folder.
    app.press("id:reader >> label:Save all").unwrap();
    let note = dest.path().join("note.txt");
    let invoice = dest.path().join("invoice.pdf");
    wait_until("Save all writes both files", || {
        note.is_file() && invoice.is_file()
    });
    assert_eq!(std::fs::read(&note).unwrap(), b"hello");
    assert_eq!(std::fs::read(&invoice).unwrap(), b"%PDF-1.4");
}

#[test]
fn an_unsafe_attachment_goes_to_save_instead_of_preview() {
    let raw = "From: Bob <bob@example.com>\r\nTo: alice@example.com\r\nSubject: Program\r\n\
        Date: Sat, 17 Oct 2026 11:00:00 +0800\r\nMessage-ID: <program@example.com>\r\n\
        Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
        --b\r\nContent-Type: text/plain\r\n\r\nSee attached.\r\n\
        --b\r\nContent-Type: application/x-msdownload; name=\"program.exe\"\r\n\
        Content-Disposition: attachment; filename=\"program.exe\"\r\n\r\nMZ\r\n\
        --b--\r\n";
    let mail = TestMail::start_with_messages(&[raw]);
    let dest = tempfile::tempdir().unwrap();
    let saved = dest.path().join("program.exe");
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.on_save_dialog(Some(saved.clone())).unwrap();
    open_message(app, "Program");
    app.wait_for_within("id:reader >> id:attachment-chip >> nth=0", WAIT)
        .unwrap();
    app.press("id:reader >> id:attachment-preview >> nth=0")
        .unwrap();
    wait_until("the attachment is saved instead of previewed", || {
        saved.is_file()
    });
    assert_eq!(std::fs::read(&saved).unwrap(), b"MZ");
    assert!(
        handoff_files(&mail).is_empty(),
        "unsafe types never create a preview handoff file"
    );
}
