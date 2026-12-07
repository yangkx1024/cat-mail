//! Rule tools: listing and previewing rules (any tier) and drafting rule changes
//! (organize tier).
//!
//! Drafted rules remain inactive until the user reviews and applies them in catmail, so
//! an agent misled by untrusted message content cannot silently install inbox rules (see
//! `docs/architecture/rules.md`).

use catmail_core::{AccountId, FolderId, Rule, RuleActions, RuleCriteria, RuleId, RuleSpec};
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{Failed, Mail, not_found};
use crate::output::{Discarded, Drafted, MessageOut, RuleOut, RulePreviewOut, Rules};

/// Maximum messages returned by a rule preview.
const MAX_PREVIEW: u32 = 50;
const DEFAULT_PREVIEW: u32 = 20;

#[derive(Deserialize, JsonSchema)]
pub(crate) struct ListRulesParams {
    /// Account ID from `list_accounts`; omit to list rules across all accounts.
    pub account: Option<i64>,
}

/// Conditions a message must satisfy (all specified criteria must match). Word fields
/// match like `search`: whole words, case-insensitive, in any order.
#[derive(Deserialize, JsonSchema, Default)]
#[serde(default)]
pub(crate) struct CriteriaIn {
    /// Sender addresses, display names, or domains, comma-separated.
    pub from: String,
    /// Recipient (`To` or `Cc`) addresses, display names, or domains, comma-separated.
    pub to: String,
    /// Words that must appear in the subject.
    pub subject: String,
    /// Words that must appear anywhere in the message, including the body.
    pub has_words: String,
    /// Exclusion words: any match anywhere disqualifies the message.
    pub not_words: String,
    pub has_attachment: bool,
    /// Minimum message size in bytes.
    pub larger_than: Option<u64>,
    /// Maximum message size in bytes.
    pub smaller_than: Option<u64>,
}

/// Actions to apply when a rule matches a message. Specify at most one of `archive` (or
/// `folder`, except on Gmail where both may be combined), `junk`, or `trash`.
#[derive(Deserialize, JsonSchema, Default)]
#[serde(default)]
pub(crate) struct ActionsIn {
    /// Archive the message (move to Archive, or remove from Inbox on Gmail).
    pub archive: bool,
    pub mark_read: bool,
    pub star: bool,
    /// Move to this folder ID from `list_folders` (on Gmail: apply this label).
    pub folder: Option<i64>,
    /// Move to Junk (Spam).
    pub junk: bool,
    /// Move to Trash.
    pub trash: bool,
}

#[derive(Deserialize, JsonSchema)]
pub(crate) struct PreviewRuleParams {
    /// Account whose inbox to preview; optional when `rule` is given (defaults to the
    /// rule's account).
    pub account: Option<i64>,
    /// Criteria to test; provide either `criteria` or `rule`.
    pub criteria: Option<CriteriaIn>,
    /// ID of an existing rule or draft whose criteria to test.
    pub rule: Option<i64>,
    /// Maximum matching messages to return, newest first (default: 20, max: 50).
    pub limit: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
pub(crate) struct DraftRuleParams {
    /// Account ID from `list_accounts`.
    pub account: i64,
    /// Short display name for the user (e.g. `"Receipts to Shopping"`).
    pub name: String,
    pub criteria: CriteriaIn,
    pub actions: ActionsIn,
    /// Active rule ID (from `list_rules`) that this draft would replace, if updating an
    /// existing rule.
    pub replaces: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
pub(crate) struct UpdateRuleDraftParams {
    /// ID of a rule draft created by this token.
    pub rule: i64,
    pub name: String,
    pub criteria: CriteriaIn,
    pub actions: ActionsIn,
}

#[derive(Deserialize, JsonSchema)]
pub(crate) struct DiscardRuleDraftParams {
    /// ID of a rule draft created by this token.
    pub rule: i64,
}

impl CriteriaIn {
    fn criteria(self) -> RuleCriteria {
        RuleCriteria {
            from: self.from,
            to: self.to,
            subject: self.subject,
            has_words: self.has_words,
            not_words: self.not_words,
            has_attachment: self.has_attachment,
            larger_than: self.larger_than,
            smaller_than: self.smaller_than,
        }
    }
}

impl ActionsIn {
    fn actions(self) -> RuleActions {
        RuleActions {
            archive: self.archive,
            mark_read: self.mark_read,
            flag: self.star,
            folder: self.folder.map(FolderId),
            junk: self.junk,
            trash: self.trash,
        }
    }
}

/// Builds a [`RuleSpec`]; the engine validates criteria, actions, target folder
/// ownership, and token draft ownership.
fn spec(name: String, criteria: CriteriaIn, actions: ActionsIn) -> RuleSpec {
    RuleSpec {
        name,
        criteria: criteria.criteria(),
        actions: actions.actions(),
    }
}

impl Mail {
    /// Returns rule or draft `id` if it belongs to an account in `self.scope`.
    async fn rule(&self, id: i64) -> Result<Rule, Failed> {
        match self.client.rule(RuleId(id)).await {
            Ok(rule) if self.scope.allows(rule.account_id) => Ok(rule),
            Ok(_) | Err(catmail_core::Error::RuleNotFound(_)) => Err(not_found("rule", id)),
            Err(e) => Err(e.into()),
        }
    }
}

#[tool_router(router = rule_read_tools, vis = "pub(super)")]
impl Mail {
    #[tool(
        description = "Lists the rules that sort the mail arriving in each inbox, in the \
                       order they run, and the drafts of rules waiting for the user to \
                       apply them in catmail.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn list_rules(
        &self,
        Parameters(p): Parameters<ListRulesParams>,
    ) -> Result<Json<Rules>, Failed> {
        let scope = self.narrowed(p.account).await?;
        let mut rules = self.client.rules(p.account.map(AccountId)).await?;
        rules.retain(|r| scope.allows(r.account_id));
        let names = self
            .folder_names(rules.iter().map(|r| r.account_id).collect())
            .await?;
        Ok(Json(Rules {
            rules: rules.iter().map(|r| RuleOut::new(r, &names)).collect(),
        }))
    }

    #[tool(
        description = "The messages in an account's inbox that a rule's conditions take, \
                       newest first, and how many: to try conditions before drafting a \
                       rule. The server is asked about words in bodies not downloaded.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn preview_rule(
        &self,
        Parameters(p): Parameters<PreviewRuleParams>,
    ) -> Result<Json<RulePreviewOut>, Failed> {
        let (account, criteria) = match (p.criteria, p.rule) {
            (Some(criteria), None) => {
                let Some(account) = p.account else {
                    return Err(Failed::invalid("give `account` with `criteria`"));
                };
                let account = self.accounts(Some(account)).await?[0].id;
                (account, criteria.criteria())
            }
            (None, Some(id)) => {
                let rule = self.rule(id).await?;
                // When `account` is also passed with `rule`, verify both are in scope and match.
                if let Some(account) = p.account {
                    let account = self.accounts(Some(account)).await?[0].id;
                    if account != rule.account_id {
                        return Err(Failed::invalid(format!(
                            "rule {id} is of account {}, not {account}",
                            rule.account_id
                        )));
                    }
                }
                (rule.account_id, rule.spec.criteria)
            }
            _ => return Err(Failed::invalid("give `criteria` or `rule`")),
        };
        let limit = p.limit.unwrap_or(DEFAULT_PREVIEW).clamp(1, MAX_PREVIEW);
        let preview = self
            .client
            .preview_rule(account, criteria, limit, true)
            .await?;
        let names = self.folder_names(vec![account]).await?;
        Ok(Json(RulePreviewOut {
            total: preview.total,
            messages: preview
                .messages
                .iter()
                .map(|m| MessageOut::new(m, &names))
                .collect(),
        }))
    }
}

/// Note returned with rule drafts telling the user where to review and apply them
/// (Settings › Rules in the app, or `catmail rules apply <id>` in the CLI).
const WAITS: &str = "A draft: it does nothing until the user reviews and applies it \
                     in catmail, with `catmail rules apply <id>`.";

#[tool_router(router = rule_draft_tools, vis = "pub(super)")]
impl Mail {
    #[tool(
        description = "Drafts a rule for an account's arriving mail, or a change to one \
                       of its rules (`replaces`). The draft does nothing until the user \
                       reviews and applies it in catmail; tell them so. Try the conditions \
                       with `preview_rule` first. You keep at most 20 drafts in an \
                       account: discard one you no longer need to make room.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn draft_rule(
        &self,
        Parameters(p): Parameters<DraftRuleParams>,
    ) -> Result<Json<Drafted>, Failed> {
        let account = self.accounts(Some(p.account)).await?[0].id;
        // Engine restricts `replaces` to active rules on this account.
        let spec = spec(p.name, p.criteria, p.actions);
        let replaces = p.replaces.map(RuleId);
        let rule = self
            .client
            .draft_rule(account, spec, self.caller.clone(), replaces)
            .await?;
        let names = self.folder_names(vec![account]).await?;
        Ok(Json(Drafted {
            rule: RuleOut::new(&rule, &names),
            note: WAITS,
        }))
    }

    #[tool(
        description = "Rewrites a draft this token wrote that the user hasn't applied yet.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn update_rule_draft(
        &self,
        Parameters(p): Parameters<UpdateRuleDraftParams>,
    ) -> Result<Json<Drafted>, Failed> {
        // Engine restricts updates to drafts proposed by this token.
        let draft = self.rule(p.rule).await?;
        let spec = spec(p.name, p.criteria, p.actions);
        let rule = self
            .client
            .update_rule_draft(draft.id, self.caller.clone(), spec)
            .await?;
        let names = self.folder_names(vec![rule.account_id]).await?;
        Ok(Json(Drafted {
            rule: RuleOut::new(&rule, &names),
            note: WAITS,
        }))
    }

    #[tool(
        description = "Deletes a draft this token wrote that the user hasn't applied.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn discard_rule_draft(
        &self,
        Parameters(p): Parameters<DiscardRuleDraftParams>,
    ) -> Result<Json<Discarded>, Failed> {
        let draft = self.rule(p.rule).await?;
        self.client
            .discard_rule_draft(draft.id, self.caller.clone())
            .await?;
        Ok(Json(Discarded {
            discarded: draft.id.0,
        }))
    }
}
