//! `catmail gc`: delete unreferenced stored bodies and attachments.

use anyhow::Result;
use catmail_core::{MailClient, display};

use crate::json::{self, JsonGc};
use crate::output::outln;

pub(crate) async fn gc(client: &MailClient, json: bool) -> Result<()> {
    let report = client.collect_garbage().await?;
    if json {
        json::print(&JsonGc::from(&report))?;
    } else {
        outln!(
            "Removed {} unreferenced files ({}).",
            report.removed,
            display::size(report.bytes)
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    use catmail_core::ListQuery;
    use catmail_testkit::{FakeImap, ServerState};
    use serde_json::json;

    use super::*;
    use crate::test_support::{printed, printed_json, synced};

    fn files(dir: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.extend(files(&path));
            } else {
                found.push(path);
            }
        }
        found.sort();
        found
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn gc_reports_the_files_it_removed() {
        let mut state = ServerState::new("alice", "pw");
        state.inbox().append_simple("one");
        let fake = FakeImap::start(state).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, account) = synced(&fake, dir.path()).await;
        let inbox = client.find_folder(account, "INBOX").await.unwrap().unwrap();
        let listed = client.list_messages(inbox.id, ListQuery::new(1)).await;
        client
            .download_message(listed.unwrap()[0].id)
            .await
            .unwrap();
        // Only files past the grace period are looked at.
        let blobs = client.config().blob_dir();
        let stored = files(&blobs);
        let mut size = 0;
        for path in &stored {
            let file = std::fs::File::options().write(true).open(path).unwrap();
            size += file.metadata().unwrap().len();
            file.set_modified(SystemTime::now() - Duration::from_secs(7 * 24 * 3600))
                .unwrap();
        }
        assert!(!stored.is_empty());

        // The message still refers to them.
        assert_eq!(
            printed(gc(&client, false)).await,
            "Removed 0 unreferenced files (0 B).\n"
        );
        assert_eq!(files(&blobs), stored);

        client.remove_account(account).await.unwrap();
        let report = printed_json(gc(&client, true)).await;
        assert_eq!(
            (&report["removed"], &report["bytes"]),
            (&json!(stored.len()), &json!(size)),
            "{report}"
        );
        assert_eq!(files(&blobs), Vec::<PathBuf>::new());
    }
}
