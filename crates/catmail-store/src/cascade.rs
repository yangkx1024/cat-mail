//! Cross-repository operations implemented as methods on [`Db`].
//!
//! Each repository only modifies its own tables and reads only rows its tables reference
//! (such as a draft's identity and folder, an operation's folder, or a message's folders
//! and attachments). A repository never calls into another repository whose rows depend on
//! its own. Cross-cutting changes run here in sequence within the single transaction bound
//! to `Db`, such as deleting queued ops and draft copies when a folder disappears, or
//! removing a draft when its outbox send completes.

use catmail_types::{
    Account, AccountAuth, AccountId, DeleteMode, Flags, FolderId, IdentityId, MessageId,
    NewAccount, NewIdentity, OutboxEntry, OutboxId,
};

use crate::drafts::{DraftOriginal, DraftUpload, OriginalCopy};
use crate::folders::RemoteFolder;
use crate::touched::Touched;
use crate::{Db, Result};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reconciled {
    pub changed: bool,
    /// Affected folders, rules, and accounts (for example, local moves into a deleted folder
    /// are reverted).
    pub touched: Touched,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedIdentity {
    pub account: AccountId,
    /// The deleted identity's own keyring entry, if it had one.
    pub secret_key: Option<String>,
    /// Number of drafts reassigned from this identity to the account's default.
    pub drafts: usize,
}

/// Account and identity operations.
impl Db<'_> {
    /// Inserts a new account and creates its default identity using `new.email` and `new.smtp`.
    /// `secret_key` must name an existing keyring entry holding the account's secret for `auth`.
    pub fn insert_account(
        &self,
        new: &NewAccount,
        auth: AccountAuth,
        secret_key: &str,
    ) -> Result<Account> {
        let account = self.accounts().insert(new, auth, secret_key)?;
        let identity = NewIdentity {
            email: new.email.clone(),
            display_name: new.display_name.clone(),
            username: new.username.clone(),
            smtp: new.smtp.clone(),
        };
        self.identities().insert_default(account.id, &identity)?;
        Ok(account)
    }

    /// Updates the display name that identity `id` sends as (`None` uses the address alone).
    /// Re-queues uploads for drafts using this identity so their server copies reflect the new
    /// name. Returns the account ID and updated draft count, or `None` if `id` does not exist.
    pub fn set_identity_name(
        &self,
        id: IdentityId,
        name: Option<&str>,
    ) -> Result<Option<(AccountId, usize)>> {
        let Some((account, changed)) = self.identities().set_display_name(id, name)? else {
            return Ok(None);
        };
        let drafts = if changed {
            self.drafts().reupload_identity(id)?
        } else {
            0
        };
        Ok(Some((account, drafts)))
    }

    /// Deletes identity `id` and reassigns its drafts to the account's default identity. Fails
    /// if `id` is the default identity or still has entries in the outbox (which would lose their
    /// SMTP server). Returns `None` if `id` does not exist.
    pub fn delete_identity(&self, id: IdentityId, now: i64) -> Result<Option<DeletedIdentity>> {
        let identities = self.identities();
        let Some((account, default)) = identities.successor(id)? else {
            return Ok(None);
        };
        let drafts = self.drafts().reassign_identity(id, default, now)?;
        let secret_key = identities.delete(id)?;
        Ok(Some(DeletedIdentity {
            account,
            secret_key,
            drafts,
        }))
    }
}

/// Folder operations and dependent state (messages, queued ops, and draft copies).
impl Db<'_> {
    /// Reconciles the account's stored folders with `remote`: inserts new folders, updates
    /// changed attributes, and deletes folders (and their messages) no longer listed by the
    /// server. Labels still attached to messages remain stored as unlisted folders, because
    /// Gmail omits hidden labels from `LIST` even while `X-GM-LABELS` still returns them.
    pub fn reconcile_folders(
        &self,
        account: AccountId,
        remote: &[RemoteFolder],
    ) -> Result<Reconciled> {
        let folders = self.folders();
        let listing = folders.store_listing(account, remote)?;
        let mut changed = listing.changed;
        let mut touched = Touched::new();
        for folder in listing.gone {
            touched.merge(self.remove_folder(folder)?);
        }
        for folder in listing.renamed {
            // The same role doesn't make it the same mailbox: its UIDs may be others under an
            // equal UIDVALIDITY, so find draft copies again rather than delete by UID.
            touched.merge(self.ops().end_generation(folder, None)?);
            self.drafts().find_copies_again(folder, None)?;
        }
        for folder in folders.emptied(account)? {
            touched.merge(self.end_generation(folder, None)?);
            changed = true;
        }
        if listing.recount {
            folders.recount(account)?;
        }
        Ok(Reconciled { changed, touched })
    }

    /// Deletes `folder` and all messages inside it (for example, when removed from the server).
    /// Removing a label strips it from messages and marks their lists dirty. Messages moved out
    /// locally are deleted with the folder; messages moved into it are reverted, and rules
    /// targeting it lose the folder (`rules_folder_deleted`). Returns affected folders and
    /// accounts.
    pub fn remove_folder(&self, folder: FolderId) -> Result<Touched> {
        let folders = self.folders();
        // Collect affected lists before any rows are deleted.
        let mut touched = folders.lists_of(folder)?;
        touched.rules.extend(self.rules().naming(folder)?);
        touched.merge(self.ops().forget_folder(folder)?);
        self.drafts().end_generation(folder, None)?;
        folders.delete(folder)?;
        Ok(touched)
    }

    /// Starts a new `UIDVALIDITY` generation (or the first one) for `folder`. Drops all stored
    /// message rows with a UID and the folder's sync cursor, marks pending ops for old UIDs as
    /// conflicts, and forgets draft copies tied to old UIDs. Returns affected folders and
    /// accounts (including reverted local moves out of `folder`).
    pub fn reset_uidvalidity(&self, folder: FolderId, uidvalidity: u32) -> Result<Touched> {
        self.end_generation(folder, Some(uidvalidity))
    }

    /// Ends the `UIDVALIDITY` generation of every location in `account`, for example when the
    /// account mode changes and the next sync must re-fetch every message. Returns the combined
    /// [`Touched`] summary.
    pub fn end_generations(&self, account: AccountId) -> Result<Touched> {
        let mut touched = Touched::new();
        for folder in self.folders().sync_states(account)? {
            if folder.uidvalidity.is_some() {
                touched.merge(self.end_generation(folder.id, None)?);
            }
        }
        Ok(touched)
    }

    /// Drops all state tied to `folder`'s UIDs outside generation `next` (`None` clears the
    /// folder completely): stored messages, sync cursors, pending ops, and draft server copies.
    fn end_generation(&self, folder: FolderId, next: Option<u32>) -> Result<Touched> {
        self.folders().end_generation(folder, next)?;
        let touched = self.ops().end_generation(folder, next)?;
        self.drafts().end_generation(folder, next)?;
        Ok(touched)
    }
}

/// Draft and outbox operations.
impl Db<'_> {
    /// Settles a draft upload after the server reports `uids` under `uidvalidity` (found by
    /// `Message-ID`; empty if `APPEND` did not succeed). Keeps the newest UID as the draft's
    /// server copy and queues older UIDs and any replaced copy for deletion (see
    /// `Drafts::uploaded`). Returns the affected folders and ops.
    ///
    /// Queuing a deletion takes the message off the local list at once, except on Gmail:
    /// there the UID is one of the Drafts label, and the message stays in `All Mail` until a
    /// sync finds it gone. Taking the label off meanwhile keeps an old copy from being listed
    /// as a draft of another client.
    pub fn settle_draft_upload(
        &self,
        upload: &DraftUpload,
        uidvalidity: u32,
        uids: &[u32],
        now: i64,
    ) -> Result<Touched> {
        let ops = self.ops();
        let mut touched = Touched::new();
        let superseded = self.drafts().uploaded(upload, uidvalidity, uids)?;
        for (folder, uidvalidity, uid) in superseded.copies {
            touched.merge(ops.delete_on_server(upload.account, folder, uidvalidity, uid, now)?);
        }
        for message_id in superseded.message_ids {
            self.messages()
                .take_label_off(upload.account, upload.folder, &message_id)?;
        }
        Ok(touched)
    }

    /// Lets go of `original`, a message a draft was taken from
    /// ([`Drafts::originals_due`](crate::Drafts::originals_due)), and queues its deletion:
    /// the draft has a copy of its own, or is gone. `labelled` is where the Drafts label's
    /// mailbox has it on Gmail, `(UIDVALIDITY, UID)`, or `None` if it isn't there any more.
    /// Returns the affected folders and ops; nothing if `original` was let go of meanwhile.
    ///
    /// On Gmail the message stays in `All Mail` until a sync finds it gone, as an old copy
    /// does (see [`settle_draft_upload`](Self::settle_draft_upload)): its label is taken off.
    pub fn delete_draft_original(
        &self,
        original: &DraftOriginal,
        labelled: Option<(u32, u32)>,
        now: i64,
    ) -> Result<Touched> {
        // Read again in this transaction: since `original` was read the user may have moved
        // the message out of Drafts, and deleting it would take a message they kept.
        let due = self.drafts().originals_due(original.account)?;
        let Some(current) = due.into_iter().find(|o| o.message == original.message) else {
            return Ok(Touched::new());
        };
        self.drafts().let_go(original.message)?;
        // `labelled` was looked up for the copy `original` named.
        let labelled = labelled.filter(|_| current.copy == original.copy);
        match (&current.copy, labelled) {
            (OriginalCopy::Stored, _) => {
                (self.ops()).delete_messages(&[original.message], DeleteMode::Permanent, now)
            }
            (OriginalCopy::Labelled { folder, .. }, Some((uidvalidity, uid))) => {
                let touched = (self.ops()).delete_on_server(
                    original.account,
                    *folder,
                    uidvalidity,
                    uid,
                    now,
                )?;
                (self.ops()).set_label(original.message, *folder, false)?;
                Ok(touched)
            }
            (OriginalCopy::Labelled { .. } | OriginalCopy::Left, _) => Ok(Touched::new()),
        }
    }

    /// Marks an outbox entry as accepted by SMTP before saving it to Sent. If the entry is a
    /// reply and the original message still exists, marks the original `\Answered` locally and
    /// in the queue. Returns `None` if the entry was not actively sending.
    pub fn mark_outbox_accepted(&self, id: OutboxId, now: i64) -> Result<Option<Touched>> {
        match self.outbox().mark_accepted(id, now)? {
            Some(original) => Ok(Some(self.answered(original, now)?)),
            None => Ok(None),
        }
    }

    /// Marks an entry with an unknown outcome as sent after user confirmation, queuing the save
    /// to Sent just like [`mark_outbox_accepted`](Self::mark_outbox_accepted).
    pub fn mark_outbox_sent(
        &self,
        id: OutboxId,
        now: i64,
    ) -> Result<Option<(OutboxEntry, Touched)>> {
        let outbox = self.outbox();
        let Some(original) = outbox.mark_sent(id, now)? else {
            return Ok(None);
        };
        let touched = self.answered(original, now)?;
        Ok(outbox.get(id)?.map(|entry| (entry, touched)))
    }

    /// Deletes an outbox entry and its source draft after sending and saving to Sent succeed
    /// (the draft's server copy is deleted on the next upload pass). Returns `false` if the
    /// entry was already cancelled.
    pub fn finish_outbox(&self, id: OutboxId) -> Result<bool> {
        let Some(draft) = self.outbox().finish(id)? else {
            return Ok(false);
        };
        if let Some(draft) = draft {
            self.drafts().remove(draft)?;
        }
        Ok(true)
    }

    /// Removes an outbox entry. Entries that never left return their draft for editing;
    /// accepted entries give up saving to Sent and delete their draft. Sending entries cannot
    /// be cancelled until the active send finishes.
    pub fn cancel_outbox(&self, id: OutboxId) -> Result<Option<OutboxEntry>> {
        let Some((entry, draft)) = self.outbox().cancel(id)? else {
            return Ok(None);
        };
        if let Some(draft) = draft {
            self.drafts().remove(draft)?;
        }
        Ok(Some(entry))
    }

    /// Calls [`cancel_outbox`](Self::cancel_outbox) only if no send attempt can be active (the
    /// entry is `queued` or `failed`). Send permits are unnecessary here because attempts only
    /// start on `queued` entries atomically ([`Outbox::begin_send`](crate::Outbox::begin_send)).
    /// Returns `None` if the entry is missing or in another state.
    pub fn withdraw_outbox(&self, id: OutboxId) -> Result<Option<OutboxEntry>> {
        if !self.outbox().withdrawable(id)? {
            return Ok(None);
        }
        self.cancel_outbox(id)
    }

    /// Marks the message a reply answers as `\Answered` locally and in the queue.
    fn answered(&self, original: Option<MessageId>, now: i64) -> Result<Touched> {
        match original {
            Some(message) => self
                .ops()
                .set_flags(&[message], Flags::ANSWERED, Flags::empty(), now),
            None => Ok(Touched::new()),
        }
    }
}
