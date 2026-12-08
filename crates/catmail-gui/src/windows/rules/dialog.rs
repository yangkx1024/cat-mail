//! Modal dialog for creating, editing, or reviewing mail sorting rules.
//!
//! Uses a shared form for all three modes. When reviewing an AI agent proposal, it
//! highlights proposed changes, names the proposing agent, and reloads the draft if the
//! agent edits it before the user applies it. Form state, account capabilities, and
//! localized text come from `catmail_frontend::mailbox::rules`.

use std::rc::Rc;
use std::time::Duration;

use catmail_core::{
    AccountId, ErrorKind, FolderId, Rule, RuleApplied, RuleId, RulePreview, RuleSpec, RuleState,
};
use catmail_frontend::login::Submission;
use catmail_frontend::mailbox::AccountEntry;
use catmail_frontend::mailbox::rules::{self, Action, Check, Field, Offers, Review, RuleForm};
use nsh_base::{checkbox, theme};
use nsh_core::element::desktop::MenuItem;
use nsh_core::prelude::*;

use crate::accounts::{with_account, with_accounts, with_entry};
use crate::engine::client;
use crate::form::{self, error, form_button, menu_field, modal, submit, text_input};
use crate::icons::{Icon, icon};
use crate::shell::i18n::{self, Label};
use crate::shell::{Scope, Window};
use crate::toast::{Level, notify, report};
use crate::windows::rules::{Rules, attempt};

/// Number of newest matching messages shown in the rule preview.
const SHOWN: u32 = 3;

/// Debounce delay before querying the server to count matching INBOX messages.
const PREVIEW_DELAY: Duration = Duration::from_millis(500);

/// Fixed width in pixels for the left label column.
const NAMES: f32 = 104.0;

#[derive(Clone)]
enum Kind {
    New,
    Edit(RuleId),
    /// Agent-proposed draft rule at the revision currently shown.
    Review {
        id: RuleId,
        revision: u32,
        review: Rc<Review>,
    },
}

/// Parameters for opening the rule dialog.
#[derive(Clone)]
pub struct Request {
    kind: Kind,
    account: AccountId,
    form: RuleForm,
    /// Set to `true` when the agent updated the draft while the user was reviewing it.
    changed: bool,
}

impl Request {
    /// Opens the dialog for a new rule on `account` pre-filled with `form`.
    pub fn new(account: AccountId, form: RuleForm) -> Self {
        Self {
            kind: Kind::New,
            account,
            form,
            changed: false,
        }
    }

    pub fn edit(rule: &Rule) -> Self {
        Self {
            kind: Kind::Edit(rule.id),
            account: rule.account_id,
            form: RuleForm::of(&rule.spec),
            changed: false,
        }
    }

    /// Opens the review dialog for draft `rule` within the window's `rules` list.
    pub fn review(rule: &Rule, rules: &[Rule]) -> Self {
        Self {
            kind: Kind::Review {
                id: rule.id,
                revision: rule.revision,
                review: Rc::new(Review::of(rule, rules)),
            },
            account: rule.account_id,
            form: RuleForm::of(&rule.spec),
            changed: false,
        }
    }
}

/// Active rule dialog request while the modal is open.
#[derive(Clone, Default)]
struct Open(Option<Request>);

/// A review asked for while another rule was open: it opens once that one closes, so a rule
/// being edited is never replaced under the user.
#[derive(Clone, Copy, Default)]
struct Next(Option<RuleId>);

pub fn open(w: Window, request: Request) {
    w.local::<Open>().set(Open(Some(request)));
}

/// Opens the review of draft `id` now, or after the rule open in the dialog closes.
pub fn review(w: Window, id: RuleId) {
    let open = w.local::<Open>().with_untracked(|o| match &o.0 {
        None => None,
        Some(Request {
            kind: Kind::Review { id: shown, .. },
            ..
        }) => Some(*shown == id),
        Some(_) => Some(false),
    });
    match open {
        None => super::open_review(w, id),
        // Already under review.
        Some(true) => {}
        Some(false) => w.local::<Next>().set(Next(Some(id))),
    }
}

fn close(w: Window) {
    w.local::<Open>().set(Open(None));
    let next = w.local::<Next>();
    if let Some(id) = next.with_untracked(|n| n.0) {
        next.set(Next(None));
        super::open_review(w, id);
    }
}

pub fn dialog(w: Window) -> impl IntoElement {
    dynamic(move || match w.local::<Open>().get().0 {
        Some(request) => rule_form(w, request).into_element(),
        None => view().into_element(),
    })
}

/// Outcome of submitting the rule dialog.
enum Saved {
    /// Rule was saved, with the optional INBOX application result.
    Done(Option<catmail_core::Result<RuleApplied>>),
    /// Agent modified the draft while the dialog was open; reload the new revision.
    Changed(Box<Rule>),
    /// Agent withdrew or deleted the draft before the user applied it.
    Gone,
}

async fn save(
    kind: Kind,
    account: AccountId,
    spec: RuleSpec,
    apply: bool,
) -> catmail_core::Result<Saved> {
    let client = client();
    let rule = match kind {
        Kind::New => client.create_rule(account, spec).await?,
        Kind::Edit(id) => client.update_rule(id, spec).await?,
        Kind::Review {
            id,
            revision,
            review,
        } => {
            let edited = review.edited(spec);
            let failed = match client.activate_rule(id, revision, edited, apply).await {
                Ok((_, applied)) => return Ok(Saved::Done(applied)),
                Err(e) => e,
            };
            // Activation failed: check whether the agent modified or deleted the draft.
            return match client.rule(id).await {
                Ok(now) if now.state == RuleState::Draft && now.revision != revision => {
                    Ok(Saved::Changed(Box::new(now)))
                }
                Err(_) if failed.kind() == ErrorKind::NotFound => Ok(Saved::Gone),
                Ok(_) | Err(_) => Err(failed),
            };
        }
    };
    Ok(Saved::Done(match apply {
        true => Some(client.apply_rule(rule.id).await),
        false => None,
    }))
}

fn rule_form(w: Window, request: Request) -> impl IntoElement {
    let Request {
        kind,
        account,
        form,
        changed,
    } = request;
    let (title_key, ok_key, review, draft) = match &kind {
        Kind::New => ("rule.title.new", "common.save", None, None),
        Kind::Edit(_) => ("rule.title.edit", "common.save", None, None),
        Kind::Review { id, review, .. } => (
            "rule.title.review",
            "rule.review.apply",
            Some(review.clone()),
            Some(*id),
        ),
    };
    let new = matches!(kind, Kind::New);
    let account = signal(account);
    let form = signal(form);
    // Scope for popup menus that mutate `form` signals.
    let scope = Scope::current();
    let offers = computed(move || {
        with_entry(w, account.get(), |entry| {
            entry.map(Offers::of).unwrap_or_default()
        })
    });
    let (preview, current) = preview_of(account, form);
    // True only when the preview reflects the current conditions and matches at least one message.
    let matched =
        move || current.get() && preview.with(|p| p.as_ref().is_some_and(|p| p.total > 0));
    let apply = signal(false);
    // Reset the "apply to INBOX" checkbox whenever conditions change.
    effect(move || {
        if !current.get() {
            apply.set(false);
        }
    });
    let submission = signal(Submission::new("error.save_rule"));
    let busy = move || submission.with(Submission::busy);

    let submit_ = {
        let kind = kind.clone();
        move || {
            // Check whether the draft changed or disappeared before validating the form;
            // otherwise a missing target folder would fail validation instead of refreshing
            // the review.
            if let Kind::Review { id, revision, .. } = &kind {
                let moved_on = w.local::<Rules>().with_untracked(|r| {
                    rules::draft_moved_on(&r.0, *id, *revision).map(|now| now.cloned())
                });
                match moved_on {
                    Some(Some(now)) => return saved_(w, Saved::Changed(Box::new(now))),
                    Some(None) => return saved_(w, Saved::Gone),
                    None => {}
                }
            }
            let id = account.get_untracked();
            let spec = with_account(w, id, |entry| form.with_untracked(|f| f.spec(entry)));
            // Close the dialog if its account was removed while the form was open.
            let Some(spec) = spec else {
                return close(w);
            };
            let apply = apply.get_untracked() && untracked(matched);
            let kind = kind.clone();
            let request = spec.map(|spec| {
                Box::pin(save(kind, id, spec, apply))
                    as futures_util::future::LocalBoxFuture<'static, _>
            });
            submit(w, submission, request, move |saved| saved_(w, saved));
        }
    };
    let cancel = move || {
        if !untracked(busy) {
            close(w);
        }
    };
    let discard = move || {
        let Some(id) = draft else { return };
        close(w);
        attempt(w, "error.delete_rule", async move {
            client().delete_rule(id).await
        });
    };

    // Builds a text input bound to `field` in the rule form.
    let input = move |field: Field| {
        text_input()
            .label(i18n::live(field.label()))
            .default_value(form.with_untracked(|f| f.text(field).to_owned()))
            .on_change(move |text: &str| form.update(|f| f.type_in(field, text.to_owned())))
    };
    // Auto-focus the first condition when empty; only the rule name is optional.
    let empty = form.with_untracked(|f| f.text(Field::From).is_empty());
    let text_row = {
        let review = review.clone();
        move |field: Field| {
            let was = review.as_ref().and_then(|r| r.was(field));
            let input = input(field)
                .placeholder(move || match field {
                    Field::Name => i18n::t("common.optional"),
                    _ => String::new(),
                })
                .auto_focus(field == Field::From && empty);
            row(
                field.label(),
                view()
                    .flex_1()
                    .gap(px(4.0))
                    .child(input)
                    .children(was.map(was_text)),
            )
        }
    };
    let sizes = {
        let review = review.clone();
        let size = move |field: Field| {
            let was = review.as_ref().and_then(|r| r.was(field));
            view()
                .gap(px(4.0))
                .child(input(field).w(px(96.0)).placeholder("5 MB"))
                .children(was.map(was_text))
        };
        row(
            Field::LargerThan.label(),
            view()
                .flex_row()
                .items_start()
                .gap(px(12.0))
                .child(size(Field::LargerThan))
                .child(name(Field::SmallerThan.label()))
                .child(size(Field::SmallerThan)),
        )
    };
    // Renders a condition or action checkbox, highlighting edits or destructive actions during review.
    let boxed = {
        let review = review.clone();
        move |which: Check, label: i18n::Text| {
            let changes = review.as_ref().is_some_and(|r| r.changes(which));
            let warns = review.is_some() && matches!(which, Check::Does(a) if a.takes_away());
            let on = move || form.with(|f| f.checked(which));
            check(
                label,
                on,
                move || offers.with(|o| form.with(|f| f.offered(which, o))),
                move || tone(changes, warns && on()),
                move |on| offers.with_untracked(|o| form.update(|f| f.check(which, on, o))),
            )
        }
    };
    let attachment = boxed(Check::HasAttachment, i18n::key("rule.field.has_attachment"));
    let actions =
        Action::ALL.map(|action| boxed(Check::Does(action), action.label()).into_element());
    let folder = {
        let changes = review.as_ref().is_some_and(|r| r.changes_folder());
        let folder_label = move || offers.with(|o| i18n::text(&o.folder_label()));
        view()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .child(
                text(folder_label)
                    .text_sm()
                    .text_color(move || tone(changes, false)),
            )
            .child(
                menu_field(
                    folder_label,
                    move || {
                        let chosen = form.with(RuleForm::moves_to);
                        offers.with(|o| i18n::text(&o.folder_name(chosen)))
                    },
                    move || choose_folder(scope, form, offers),
                )
                .w(px(220.0)),
            )
    };
    let heading = review.as_ref().map(|r| r.heading());
    modal(
        w,
        560.0,
        cancel,
        view()
            .flex_shrink(1.0)
            .min_h(px(0.0))
            .gap(px(12.0))
            .child(form::title(i18n::key(title_key)))
            // Keep the action buttons pinned below a scrollable form body for short windows.
            .child(
                scroll().flex_shrink(1.0).child(
                    view()
                        .gap(px(12.0))
                        .children(
                            changed.then(|| {
                                note(i18n::key("rule.review.changed"), true).into_element()
                            }),
                        )
                        .children(heading.map(|heading| note(heading, false).into_element()))
                        .child(account_row(w, scope, account, form, new))
                        .child(
                            view()
                                .gap(px(8.0))
                                .child(text_row(Field::From))
                                .child(text_row(Field::To))
                                .child(text_row(Field::Subject))
                                .child(text_row(Field::HasWords))
                                .child(text_row(Field::NotWords))
                                .child(sizes)
                                .child(row(String::new(), attachment))
                                .child(text_row(Field::Name)),
                        )
                        .child(divider())
                        .child(
                            view()
                                .flex_row()
                                .flex_wrap()
                                .gap_x(px(20.0))
                                .gap_y(px(10.0))
                                .children(actions),
                        )
                        .child(folder)
                        .child(when(
                            move || preview.with(Option::is_some),
                            move || {
                                view()
                                    .gap(px(10.0))
                                    .child(divider())
                                    .child(matches(preview))
                                    .child(when(matched, move || {
                                        check(
                                            i18n::key("rule.apply_to_inbox"),
                                            move || apply.get(),
                                            || true,
                                            || theme().foreground,
                                            move |on| apply.set(on),
                                        )
                                    }))
                            },
                        )),
                ),
            )
            .child(error(submission))
            .child(
                view()
                    .flex_row()
                    .gap(px(8.0))
                    .children(draft.map(|_| {
                        form_button(i18n::key("common.discard"), false, busy, discard)
                            .into_element()
                    }))
                    .child(view().flex_1())
                    .child(form_button(i18n::key("common.cancel"), false, busy, cancel))
                    .child(form_button(i18n::key(ok_key), true, busy, submit_)),
            ),
    )
}

/// Handles save completion: closes on success or deletion, or reloads a modified draft.
fn saved_(w: Window, saved: Saved) {
    match saved {
        Saved::Done(applied) => {
            close(w);
            match applied {
                Some(Ok(applied)) => notify(w, Level::Info, rules::applied(applied.messages)),
                Some(Err(e)) => report(w, i18n::key("error.apply_rule"), e),
                None => {}
            }
        }
        Saved::Changed(draft) => {
            let mut request = w
                .local::<Rules>()
                .with_untracked(|rules| Request::review(&draft, &rules.0));
            request.changed = true;
            open(w, request);
        }
        Saved::Gone => {
            close(w);
            notify(w, Level::Warning, i18n::key("rule.review.gone"));
        }
    }
}

/// Debounces and fetches an INBOX preview of messages that match the current conditions.
///
/// Returns `(preview, is_current)` signals; `preview` stays `None` when conditions match
/// nothing or everything, and `is_current` turns `false` until the latest query returns.
fn preview_of(
    account: Signal<AccountId>,
    form: Signal<RuleForm>,
) -> (Signal<Option<RulePreview>>, Signal<bool>) {
    let criteria = computed(move || form.with(RuleForm::criteria));
    let preview = signal(None::<RulePreview>);
    let current = signal(false);
    effect(move || {
        let account = account.get();
        current.set(false);
        let Some(criteria) = criteria.get() else {
            return preview.set(None);
        };
        // Spawn in the effect scope so changing conditions cancels any pending query.
        spawn(async move {
            timer(PREVIEW_DELAY).await;
            let found = client().preview_rule(account, criteria, SHOWN, true).await;
            if let Err(e) = &found {
                tracing::warn!(error = %e, "couldn't count what a rule takes");
            }
            preview.set(found.ok());
            current.set(true);
        });
    });
    (preview, current)
}

/// Displays the match count and up to [`SHOWN`] recent matching message lines.
fn matches(preview: Signal<Option<RulePreview>>) -> impl IntoElement {
    let total = move || preview.with(|p| p.as_ref().map_or(0, |p| p.total));
    let lines = move || {
        preview.with(|p| {
            let messages = p
                .as_ref()
                .map(|p| p.messages.as_slice())
                .unwrap_or_default();
            messages
                .iter()
                .map(|m| (m.id, i18n::text(&rules::preview_line(m))))
                .collect::<Vec<_>>()
        })
    };
    view()
        .gap(px(4.0))
        .child(
            text(move || i18n::text(&rules::matches(total())))
                .text_sm()
                .text_color(move || theme().foreground),
        )
        .child(each(
            lines,
            |(id, _)| *id,
            |line, _| {
                text(move || line.get().1)
                    .number_of_lines(1)
                    .text_xs()
                    .text_color(move || theme().muted_foreground)
            },
        ))
}

/// Renders an account picker for new rules (when multiple accounts exist) or a static email label.
fn account_row(
    w: Window,
    scope: Scope,
    account: Signal<AccountId>,
    form: Signal<RuleForm>,
    new: bool,
) -> impl IntoElement {
    let email = move || {
        with_entry(w, account.get(), |entry| {
            entry.map(|e| e.account.email.clone()).unwrap_or_default()
        })
    };
    let several = with_accounts(w, |a| a.len() > 1);
    let choose = move || {
        let current = account.get_untracked();
        let items = with_accounts(w, |accounts| {
            let item = |entry: &AccountEntry| {
                let entry = entry.clone();
                MenuItem::new(entry.account.email.clone())
                    .checked(entry.account.id == current)
                    .on_select(move || {
                        if entry.account.id != account.get_untracked() {
                            account.set(entry.account.id);
                            form.update(|f| f.for_account(&entry));
                        }
                    })
            };
            accounts.iter().map(item).collect()
        });
        scope.open_menu(items);
    };
    let shown = match (several, new) {
        (false, _) => None,
        (true, true) => {
            Some(menu_field(i18n::key("rule.field.account"), email, choose).into_element())
        }
        (true, false) => Some(
            text(email)
                .text_sm()
                .text_color(move || theme().foreground)
                .into_element(),
        ),
    };
    view().children(shown.map(|shown| {
        row(
            i18n::key("rule.field.account"),
            view().flex_1().child(shown),
        )
    }))
}

fn choose_folder(scope: Scope, form: Signal<RuleForm>, offers: Memo<Offers>) {
    let choices = offers.with_untracked(|o| o.choices(form.with_untracked(RuleForm::moves_to)));
    let item = |(folder, name, chosen): (Option<FolderId>, i18n::Text, bool)| {
        MenuItem::new(i18n::text_now(&name))
            .checked(chosen)
            .on_select(move || {
                offers.with_untracked(|o| form.update(|f| f.move_to(folder, o)));
            })
    };
    scope.open_menu(choices.into_iter().map(item).collect());
}

/// Renders a form row with a fixed-width label column on the left.
fn row(label: impl Label, content: impl IntoElement) -> View {
    view()
        .flex_row()
        .items_start()
        .gap(px(12.0))
        .child(name(label).w(px(NAMES)).flex_shrink_0())
        .child(content)
}

/// Renders a field label aligned vertically with single-line input text.
fn name(label: impl Label) -> Text {
    text(label.into_label())
        .text_sm()
        .line_height(px(34.0))
        .text_color(move || theme().foreground)
}

/// Shows the rule's previous value beneath a field modified by a draft proposal.
fn was_text(was: i18n::Text) -> AnyElement {
    text(i18n::live(was))
        .text_xs()
        .text_color(move || theme().primary)
        .into_element()
}

/// Renders a status banner at the top of the review form for agent info or change warnings.
fn note(said: i18n::Text, warns: bool) -> View {
    let color = move || match warns {
        true => theme().destructive,
        false => theme().muted_foreground,
    };
    view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(
            icon(
                move || match warns {
                    true => Icon::ExclamationTriangle,
                    false => Icon::Sparkles,
                },
                15.0,
            )
            .text_color(color),
        )
        .child(text(i18n::live(said)).flex_1().text_sm().text_color(color))
}

fn divider() -> View {
    view().h(px(1.0)).bg(move || theme().border)
}

/// Returns the label color for a review item, highlighting edits or destructive actions.
fn tone(changes: bool, warns: bool) -> AdaptiveColor {
    match (warns, changes) {
        (true, _) => theme().destructive,
        (false, true) => theme().primary,
        (false, false) => theme().foreground,
    }
}

/// Renders a labeled checkbox that appears dimmed and disabled when `offered` returns `false`.
fn check(
    label: impl Label,
    checked: impl Fn() -> bool + Copy + 'static,
    offered: impl Fn() -> bool + Copy + 'static,
    color: impl Fn() -> AdaptiveColor + 'static,
    change: impl Fn(bool) + 'static,
) -> impl IntoElement {
    checkbox()
        .checked(checked)
        .disabled(move || !offered())
        .on_change(move |on: &bool| change(*on))
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .opacity(move || if offered() { 1.0_f32 } else { 0.5 })
        .indicator_style(|s| {
            s.size(px(16.0))
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .border_1()
                .border_color(move || theme().input)
                .checked(|s| {
                    s.bg(move || theme().primary)
                        .border_color(move || theme().primary)
                })
        })
        .indicator(
            icon(|| Icon::Check, 12.0)
                .opacity(move || if checked() { 1.0_f32 } else { 0.0 })
                .text_color(move || theme().primary_foreground),
        )
        .child(text(label.into_label()).text_sm().text_color(color))
}
