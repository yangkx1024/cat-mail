use serde::{Deserialize, Serialize};

use crate::{AccountId, FolderId, ReportedError};

/// Summary of a single account sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub account: AccountId,
    pub folders: Vec<FolderSyncReport>,
    /// Number of drafts rejected by the server during pre-sync upload;
    /// [`Draft::upload_error`](crate::Draft::upload_error) holds the error.
    pub drafts_failed: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderSyncReport {
    pub folder: FolderId,
    pub name: String,
    /// New messages fetched from the server.
    pub added: u32,
    /// Existing messages whose flags changed.
    pub updated: u32,
    /// Messages removed from the server.
    pub removed: u32,
    /// Queued local operations applied to the server.
    pub ops_applied: u32,
    /// Queued local operations rejected by the server and reverted locally.
    pub ops_failed: u32,
    /// Arriving messages matched by rules or blocked-sender filters.
    #[serde(default)]
    pub sorted: u32,
    /// Whether the server changed UIDVALIDITY, requiring a full folder re-sync.
    pub uidvalidity_changed: bool,
    /// Folder-level error if this folder failed while other folders continued syncing.
    pub error: Option<ReportedError>,
}

impl SyncReport {
    /// Returns the total number of queued operations rejected across all folders.
    pub fn changes_refused(&self) -> u32 {
        self.folders.iter().map(|f| f.ops_failed).sum()
    }
}

impl FolderSyncReport {
    pub fn new(folder: FolderId, name: impl Into<String>) -> Self {
        Self {
            folder,
            name: name.into(),
            added: 0,
            updated: 0,
            removed: 0,
            ops_applied: 0,
            ops_failed: 0,
            sorted: 0,
            uidvalidity_changed: false,
            error: None,
        }
    }
}

/// Summary of a blob garbage collection run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcReport {
    pub removed: u64,
    pub bytes: u64,
}
