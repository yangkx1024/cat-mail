//! Server download helpers that charge against each token's daily download budget
//! ([`Limits`](crate::limits::Limits)).

use std::future::{Future, ready};
use std::time::Instant;

use catmail_core::{Answer, Attachment, Message, MessageId};

use super::{Failed, Mail};
use crate::limits::OverLimit;

impl Mail {
    /// Returns `message` with its body, downloading it within the token's budget if
    /// needed. Always goes through the engine so legacy cached bodies are rebuilt.
    pub(super) async fn with_body(&self, message: Message) -> Result<Message, Failed> {
        let cost = body_cost(&message);
        let download = self.client.download_message(message.summary.id);
        // Failed downloads store nothing.
        self.downloading(cost, download, ready(cost)).await
    }

    /// Runs `work` (estimated to download `bytes`) within the token's daily budget.
    /// On failure, refunds only what `left` reports as un-downloaded so partial progress
    /// still counts against the budget (preventing free downloads on post-fetch errors).
    pub(super) async fn downloading<T>(
        &self,
        bytes: u64,
        work: impl Future<Output = catmail_core::Result<T>>,
        left: impl Future<Output = u64>,
    ) -> Result<T, Failed> {
        if bytes == 0 {
            return Ok(work.await?);
        }
        self.limits
            .download(&self.caller, bytes, Instant::now())
            .map_err(over_limit)?;
        let result = work.await;
        if result.is_err() {
            let left = left.await.min(bytes);
            self.limits.refund(&self.caller, left, Instant::now());
        }
        Ok(result?)
    }

    /// Estimates remaining download bytes needed to construct `answer` for message `id`
    /// (falling back to `u64::MAX` so all charged bytes are refunded if unknown).
    pub(super) async fn left_of(&self, id: MessageId, answer: Answer) -> u64 {
        self.client
            .answer_download_size(id, answer)
            .await
            .unwrap_or(u64::MAX)
    }
}

pub(super) fn over_limit(e: OverLimit) -> Failed {
    Failed::over_limit(format!("{e}"))
}

/// Estimated bytes to download `message`'s body (0 if already cached locally).
pub(super) fn body_cost(message: &Message) -> u64 {
    match message.body {
        Some(_) => 0,
        None => message.size.map_or(0, u64::from),
    }
}

/// Estimated bytes to download `attachment` (0 if already cached locally).
pub(super) fn attachment_cost(attachment: &Attachment) -> u64 {
    if attachment.downloaded {
        0
    } else {
        attachment.size.map_or(0, u64::from)
    }
}
