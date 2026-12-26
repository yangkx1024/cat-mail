//! Sidebar preferences: saved local smart folders shown as virtual folders.
//!
//! Account-group ordering lives in the desktop shell once that feature lands; this module
//! currently carries only the smart folders settings those views share.

use catmail_core::FlagFilter;
use serde::{Deserialize, Serialize};

/// A saved local search shown as a virtual sidebar folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SmartFolder {
    pub id: u64,
    pub name: String,
    /// Search text, including `from:`, `to:`, and `subject:` terms.
    pub query: String,
    pub flags: FlagFilter,
    pub has_attachments: bool,
    /// Only include messages from the last N days when set.
    pub within_days: Option<u32>,
}

impl Default for SmartFolder {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            query: String::new(),
            flags: FlagFilter::All,
            has_attachments: false,
            within_days: None,
        }
    }
}

impl SmartFolder {
    /// Returns a short human-readable summary of this folder's query and filters.
    pub fn summary(&self) -> crate::i18n::Text {
        let mut parts: Vec<crate::i18n::Text> = Vec::new();
        if !self.query.trim().is_empty() {
            parts.push(format!("“{}”", self.query.trim()).into());
        }
        match self.flags {
            FlagFilter::All => {}
            FlagFilter::Unread => parts.push(crate::i18n::Text::key("smart.filter.unread")),
            FlagFilter::Read => parts.push(crate::i18n::Text::key("smart.filter.read")),
            FlagFilter::Flagged => parts.push(crate::i18n::Text::key("smart.filter.flagged")),
            FlagFilter::Unflagged => parts.push(crate::i18n::Text::key("smart.filter.unflagged")),
        }
        if self.has_attachments {
            parts.push(crate::i18n::Text::key("smart.filter.attachments"));
        }
        if let Some(days) = self.within_days {
            parts.push(crate::i18n::Text::key("smart.filter.days").arg("days", days));
        }
        if parts.is_empty() {
            crate::i18n::Text::key("smart.filter.all")
        } else {
            crate::i18n::Text::list(parts)
        }
    }
}

/// Preferences for the sidebar's saved local views.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarSettings {
    /// Saved virtual folders listed in the sidebar.
    pub smart_folders: Vec<SmartFolder>,
}

impl SidebarSettings {
    /// Returns smart folder `id`, if present.
    pub fn smart(&self, id: u64) -> Option<&SmartFolder> {
        self.smart_folders.iter().find(|folder| folder.id == id)
    }

    /// Appends a smart folder and returns its new id.
    pub fn add_smart(&mut self, mut folder: SmartFolder) -> u64 {
        let id = self.smart_folders.iter().map(|f| f.id).max().unwrap_or(0) + 1;
        folder.id = id;
        self.smart_folders.push(folder);
        id
    }

    /// Updates smart folder `id`; returns whether it existed.
    pub fn update_smart(&mut self, id: u64, mut folder: SmartFolder) -> bool {
        let Some(slot) = self.smart_folders.iter_mut().find(|f| f.id == id) else {
            return false;
        };
        folder.id = id;
        *slot = folder;
        true
    }

    /// Removes smart folder `id`; returns whether it existed.
    pub fn remove_smart(&mut self, id: u64) -> bool {
        let before = self.smart_folders.len();
        self.smart_folders.retain(|f| f.id != id);
        self.smart_folders.len() != before
    }
}
