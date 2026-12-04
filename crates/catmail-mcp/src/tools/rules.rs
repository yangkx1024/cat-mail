//! Rules: listing them and previewing what they take, with any token; drafting them with
//! one of the organize tier. A draft does nothing until the user applies it in catmail:
//! a rule acts on every message to come, so one written by an agent misled by a message
//! must not take effect unseen (see `docs/architecture/rules.md`).

use catmail_core::{AccountId, FolderId, Rule, RuleActions, RuleCriteria, RuleId, RuleSpec};
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{Failed, Mail, not_found};
use crate::output::{Discarded, Drafted, MessageOut, RuleOut, RulePreviewOut, Rules};

/// Messages a preview lists at most.
const MAX_PREVIEW: u32 = 50;
const DEFAULT_PREVIEW: u32 = 20;

#[derive(Deserialize, JsonSchema)]
pub(crate) struct ListRulesParams {
    /// Account id, from `list_accounts`; left out, every account.
    pub account: Option<i64>,
}

/// What a rule takes: every condition given must hold. Words match as `search` matches
/// them: whole words, any case, in any order.
#[derive(Deserialize, JsonSchema, Default)]
#[serde(default)]
pub(crate) struct CriteriaIn {
    /// Sent by one of these addresses, names or domains, comma-separated.
    pub from: String,
    /// Sent to (To or Cc) one of these, comma-separated.
    pub to: String,
    /// Words the subject has.
    pub subject: String,
    /// Words the message has anywhere, its body too.
    pub has_words: String,
    /// Words it must not have: one of them anywhere and it isn't taken.
    pub not_words: String,
    pub has_attachment: bool,
    /// In bytes.
    pub larger_than: Option<u64>,
    /// In bytes.
    pub smaller_than: Option<u64>,
}

/// What a rule does to a message it takes. At most one of `archive` (or `folder`, except
/// on Gmail where both go together), `junk` and `trash`.
#[derive(Deserialize, JsonSchema, Default)]
#[serde(default)]
pub(crate) struct ActionsIn {
    /// Archive it: to the Archive folder, or on Gmail out of the inbox.
    pub archive: bool,
    pub mark_read: bool,
    pub star: bool,
    /// Move it to this folder (on Gmail: put this label on it), from `list_folders`.
    pub folder: Option<i64>,
    /// Move it to Junk (Spam).
    pub junk: bool,
    /// Move it to Trash.
    pub trash: bool,
}

#[derive(Deserialize, JsonSchema)]
pub(crate) struct PreviewRuleParams {
    /// The account whose inbox to look in; left out with `rule`, the rule's.
    pub account: Option<i64>,
    /// The conditions to try; or give `rule`.
    pub criteria: Option<CriteriaIn>,
    /// A rule or draft whose conditions to try.
    pub rule: Option<i64>,
    /// Messages to list, newest first: 20 if left out, at most 50.
    pub limit: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
pub(crate) struct DraftRuleParams {
    /// Account id, from `list_accounts`.
    pub account: i64,
    /// A short name the user sees, e.g. "Receipts to Shopping".
    pub name: String,
    pub criteria: CriteriaIn,
    pub actions: ActionsIn,
    /// An active rule (from `list_rules`) the draft would change, if not a new one.
    pub replaces: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
pub(crate) struct UpdateRuleDraftParams {
    /// A draft this token wrote.
    pub rule: i64,
    pub name: String,
    pub criteria: CriteriaIn,
    pub actions: ActionsIn,
}

#[derive(Deserialize, JsonSchema)]
pub(crate) struct DiscardRuleDraftParams {
    /// A draft this token wrote.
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

/// The rule as asked. The engine checks it, its folder (one of the account's) too, and
/// what drafts the token may write and change.
fn spec(name: String, criteria: CriteriaIn, actions: ActionsIn) -> RuleSpec {
    RuleSpec {
        name,
        criteria: criteria.criteria(),
        actions: actions.actions(),
    }
}

impl Mail {
    /// Rule `id`, active or draft, if it is of one of the call's accounts.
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
                    return Err(Failed("invalid: give `account` with `criteria`".into()));
                };
                let account = self.accounts(Some(account)).await?[0].id;
                (account, criteria.criteria())
            }
            (None, Some(id)) => {
                let rule = self.rule(id).await?;
                // An account given too is one of the call's, and the rule's.
                if let Some(account) = p.account {
                    let account = self.accounts(Some(account)).await?[0].id;
                    if account != rule.account_id {
                        return Err(Failed(format!(
                            "invalid: rule {id} is of account {}, not {account}",
                            rule.account_id
                        )));
                    }
                }
                (rule.account_id, rule.spec.criteria)
            }
            _ => return Err(Failed("invalid: give `criteria` or `rule`".into())),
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

/// What a draft's answer tells the agent, to pass on to the user: where they review it.
/// The app's Settings › Rules comes with its window for rules; till then, the CLI.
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
        // The engine finds `replaces` only among the account's active rules.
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
        // The engine finds only the drafts this token wrote.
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
