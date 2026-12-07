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
