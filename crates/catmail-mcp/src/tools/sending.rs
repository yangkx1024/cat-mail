//! Send-tier tool: sending drafts either after user confirmation via MCP elicitation,
//! or immediately for `SendUnasked` tokens.
//!
//! Confirmation uses stateless multi-round-trip requests (`input_required`): the first
//! call returns an elicitation request with an opaque `requestState` handle, and the
//! client re-invokes with the user's answer and that handle. Because clients echo
//! `requestState` unchecked, it serves only as a random lookup key into [`Asked`].

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use catmail_core::{DraftId, DraftRevision, SendPreview, display, format_addresses};
use rmcp::RoleServer;
use rmcp::handler::server::tool::{InputResponses, RequestState};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResponse, CallToolResult, ElicitRequest, ElicitRequestParams, ElicitResult,
    ElicitationAction, ElicitationSchema, InputRequest, InputRequiredResult,
};
use rmcp::service::RequestContext;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{Failed, Mail, stateless, token_of};
use crate::output::{OutboxOut, cut};
use crate::tokens::Tier;

/// Expiration window for pending send-confirmation prompts.
const ANSWER_WITHIN: Duration = Duration::from_secs(15 * 60);
/// Input request key for the send-confirmation elicitation.
const QUESTION: &str = "send";
/// Maximum characters of the draft body shown in the confirmation prompt.
const SHOWN_CHARS: usize = 2_000;

#[derive(Deserialize, JsonSchema)]
pub(crate) struct SendDraftParams {
    /// Draft ID.
    pub draft: i64,
}

/// Pending send-confirmation prompts keyed by opaque `requestState` handle, storing the
/// shown draft revision `R`.
pub(crate) struct Asked<R = DraftRevision>(Mutex<HashMap<String, Question<R>>>);

impl<R> Default for Asked<R> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

struct Question<R> {
    /// Name of the token that initiated the send.
    token: String,
    draft: DraftId,
    /// Draft revision displayed to the user when asking for confirmation.
    revision: R,
    asked_at: Instant,
}

impl<R: Copy> Asked<R> {
    /// Records a pending confirmation prompt and returns its opaque handle.
    fn ask(&self, token: &str, draft: DraftId, revision: R, now: Instant) -> String {
        let handle = crate::random_handle();
        let mut asked = self.0.lock().expect("asked");
        // Prune expired unanswered prompts.
        asked.retain(|_, q| now.duration_since(q.asked_at) < ANSWER_WITHIN);
        asked.insert(
            handle.clone(),
            Question {
                token: token.to_owned(),
                draft,
                revision,
                asked_at: now,
            },
        );
        handle
    }

    /// Consumes and returns the shown revision if `handle` matches `token`, `draft`, and
    /// has not expired.
    fn take(&self, handle: &str, token: &str, draft: DraftId, now: Instant) -> Option<R> {
        let question = self.0.lock().expect("asked").remove(handle)?;
        (question.token == token
            && question.draft == draft
            && now.duration_since(question.asked_at) < ANSWER_WITHIN)
            .then_some(question.revision)
    }
}

/// Returns `true` if the client supports form-based MCP elicitation on a stateless
/// multi-round-trip protocol version.
fn can_ask(context: &RequestContext<RoleServer>) -> bool {
    let elicitation = context
        .client_capabilities()
        .and_then(|c| c.elicitation)
        // Empty `{}` elicitation capability indicates form mode from before URL mode was added.
        .is_some_and(|e| e.form.is_some() || e.url.is_none());
    elicitation && stateless(context)
}

/// Formats the confirmation prompt showing sender, recipients, subject, attachments, and
/// body excerpt.
fn question(preview: &SendPreview, token: &str) -> String {
    let draft = &preview.draft;
    let content = &draft.content;
    let mut text = format!(
        "The agent with the token \"{token}\" asks to send this message:\n\nFrom: {}\n",
        preview.from
    );
    for (field, list) in [
        ("To", &content.to),
        ("Cc", &content.cc),
        ("Bcc", &content.bcc),
    ] {
        if !list.is_empty() {
            text.push_str(&format!("{field}: {}\n", format_addresses(list)));
        }
    }
    text.push_str(&format!("Subject: {}\n", content.subject));
    if !draft.attachments.is_empty() {
        let files: Vec<_> = draft
            .attachments
            .iter()
            .map(|a| format!("{} ({})", a.filename, display::size(a.size)))
            .collect();
        text.push_str(&format!("Attachments: {}\n", files.join(", ")));
    }
    let sent = content.text_as_sent();
    let body = sent.trim_end();
    if !body.is_empty() {
        text.push('\n');
        let (shown, cut_off) = cut(body, SHOWN_CHARS);
        text.push_str(&shown);
        if cut_off {
            let more = body.chars().count() - SHOWN_CHARS;
            text.push_str(&format!("\n… ({more} more characters)"));
        }
    }
    text
}

/// Builds an `input_required` response carrying the confirmation prompt and opaque
/// `requestState` handle.
fn asking(message: String, handle: String) -> CallToolResponse {
    let request = ElicitRequest::new(ElicitRequestParams::FormElicitationParams {
        meta: None,
        message,
        // Empty schema: accepting or declining the prompt is the user's only input.
        requested_schema: ElicitationSchema::new(BTreeMap::new()),
    });
    let requests = BTreeMap::from([(QUESTION.to_owned(), InputRequest::Elicitation(request))]);
    InputRequiredResult::new(Some(requests), Some(handle)).into()
}

#[tool_router(router = send_tools, vis = "pub(super)")]
impl Mail {
    #[tool(
        description = "Sends a draft. First the user is asked, in this client, to confirm \
                       it as it would go out (unless they let this token send without \
                       asking); declined, it stays in Drafts. Confirmed, it goes to the \
                       outbox, which sends it in the background: `list_outbox` shows how \
                       it went. A draft changed after it was shown is asked about again.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        ),
        output_schema = rmcp::handler::server::tool::schema_for_output::<OutboxOut>()
    )]
    async fn send_draft(
        &self,
        Parameters(p): Parameters<SendDraftParams>,
        RequestState(state): RequestState,
        InputResponses(answers): InputResponses,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, Failed> {
        // Reject drafts outside the calling token's account scope.
        let id = self.draft(p.draft).await?.id;
        let now = Instant::now();
        let shown = state.and_then(|handle| self.asked.take(&handle, &self.caller, id, now));
        let answer = answers
            .as_ref()
            .and_then(|a| a.get(QUESTION))
            .and_then(|a| ElicitResult::deserialize(a).ok())
            .map(|a| a.action);
        if answer
            .as_ref()
            .is_some_and(|a| *a != ElicitationAction::Accept)
        {
            return Err(Failed::declined(format!(
                "the user didn't send draft {}; it stays in Drafts",
                id.0
            )));
        }
        let unasked = token_of(&context).is_some_and(|t| t.access.tier >= Tier::SendUnasked);
        let confirmed = shown.filter(|_| answer.is_some());
        let entry = match confirmed {
            Some(revision) => self.client.send_previewed(id, revision).await?,
            None if unasked => self.client.send_draft(id).await?,
            None if !can_ask(&context) => {
                return Err(Failed::cannot_ask(
                    "this client can't ask the user to confirm sending (MCP \
                     elicitation). The draft stays in Drafts for the user to send, or they \
                     can give this agent a token that sends without asking",
                ));
            }
            // Not yet asked, expired, or handle lost across a host restart.
            None => {
                let preview = self.client.preview_send(id).await?;
                let handle = self.asked.ask(&self.caller, id, preview.revision, now);
                return Ok(asking(question(&preview, &self.caller), handle));
            }
        };
        tracing::info!(
            token = %self.caller,
            draft = id.0,
            recipients = ?entry.recipients,
            asked = confirmed.is_some(),
            "MCP send queued"
        );
        let out = serde_json::to_value(OutboxOut::from(&entry)).expect("outbox entry serializes");
        Ok(CallToolResult::structured(out).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_answered_once_by_the_token_that_asked_it_in_time() {
        let asked = Asked::<u8>::default();
        let (draft, start) = (DraftId(1), Instant::now());
        let revision = 7;
        let handle = asked.ask("laptop", draft, revision, start);
        assert_eq!(asked.take(&handle, "laptop", draft, start), Some(revision));
        assert_eq!(asked.take(&handle, "laptop", draft, start), None);

        let handle = asked.ask("laptop", draft, revision, start);
        assert_eq!(asked.take(&handle, "phone", draft, start), None);
        let handle = asked.ask("laptop", draft, revision, start);
        assert_eq!(asked.take(&handle, "laptop", DraftId(2), start), None);
        let handle = asked.ask("laptop", draft, revision, start);
        assert_eq!(
            asked.take(&handle, "laptop", draft, start + ANSWER_WITHIN),
            None
        );
        assert_eq!(asked.take("made up", "laptop", draft, start), None);
    }

    #[test]
    fn unanswered_questions_are_forgotten() {
        let asked = Asked::<u8>::default();
        let start = Instant::now();
        asked.ask("laptop", DraftId(1), 1, start);
        asked.ask("laptop", DraftId(2), 1, start + ANSWER_WITHIN);
        assert_eq!(asked.0.lock().unwrap().len(), 1);
    }
}
