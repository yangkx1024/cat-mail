//! Settings › Rules: the drafts AI agents proposed, waiting for a review; each account's
//! rules in the order they run, turned on and off, edited, moved and deleted; and the
//! senders blocked in every account. The rules are the window's (`crate::windows::rules`), read
//! again as the engine says they changed; their wording is `catmail_frontend::mailbox::rules`'; a
//! rule opens in `crate::windows::rules::dialog`.

use catmail_core::{AccountId, BlockedSender, Rule, RuleId};
use catmail_frontend::format;
use catmail_frontend::login::Submission;
use catmail_frontend::mailbox::AccountEntry;
use catmail_frontend::mailbox::rules::{self, RuleForm};
use nsh_base::theme;
use nsh_core::element::desktop::{MenuItem, popup_menu};
use nsh_core::prelude::*;

use crate::accounts::{Accounts, with_accounts};
use crate::buttons::{Size, icon_button, labelled_button, menu_button, text_button};
use crate::clock::clock;
use crate::engine::client;
use crate::form::{confirm_then, error, submit, text_input};
use crate::icons::{Icon, icon};
use crate::shell::Window;
use crate::shell::i18n::{self, Label};
use crate::shell::theme::SelectableText as _;
use crate::toast::report;
use crate::windows::rules::dialog::{self as rule, Request};
use crate::windows::rules::{Blocked, Rules, review, unblock};

use super::{bare_toggle, help, section_title};

pub fn rules(w: Window) -> impl IntoElement {
    let listed = w.local::<Rules>();
    let drafts = move || -> Vec<Rule> {
        listed.with(|r| rules::split(&r.0).1.into_iter().cloned().collect())
    };
    let any_drafts = move || listed.with(|r| rules::waiting(&r.0) > 0);
    // The accounts that have rules, in the sidebar's order.
    let accounts = move || -> Vec<AccountId> {
        let have = |id| listed.with(|r| rules::split(&r.0).0.iter().any(|r| r.account_id == id));
        w.local::<Accounts>().with(|a| {
            let ids = a.list().iter().map(|e| e.account.id);
            ids.filter(|&id| have(id)).collect()
        })
    };
    view()
        .gap(px(16.0))
        .child(section_title(i18n::key("settings.nav.rules")))
        .child(when(any_drafts, move || {
            part(i18n::key("settings.rules.drafts")).child(view().child(each(
                drafts,
                |draft: &Rule| draft.id,
                move |draft, _| dynamic(move || draft.with(|draft| draft_row(w, draft))),
            )))
        }))
        .child(view().gap(px(16.0)).child(each(
            accounts,
            |id| *id,
            move |account, _| account_rules(w, account.get_untracked()),
        )))
        .child(view().flex_row().child(labelled_button(
            Icon::Plus,
            i18n::key("settings.rules.new"),
            true,
            move || crate::accounts::has_accounts(w),
            move || {
                let first = with_accounts(w, |a| a.first().map(|e| e.account.id));
                if let Some(account) = first {
                    rule::open(w, Request::new(account, RuleForm::default()));
                }
            },
        )))
        .child(part(i18n::key("settings.rules.blocked")).child(blocked(w)))
}

/// A part of the section, with its heading.
fn part(heading: impl Label) -> View {
    view().gap(px(8.0)).pt(px(8.0)).child(
        text(heading.into_label())
            .text_sm()
            .font_weight(FontWeight::MEDIUM)
            .selectable_text()
            .text_color(move || theme().foreground),
    )
}

/// `f` with the rule's account, as the window has it.
fn with_entry<T>(w: Window, account: AccountId, f: impl FnOnce(Option<&AccountEntry>) -> T) -> T {
    w.local::<Accounts>()
        .with(|a| f(AccountEntry::find(a.list(), account)))
}

/// A row's two lines: what it is, over what is said of it.
fn lines(title: String, line: impl Label) -> View {
    view()
        .flex_1()
        .min_w(px(0.0))
        .gap(px(2.0))
        .child(
            text(title)
                .number_of_lines(1)
                .text_sm()
                .text_color(move || theme().foreground),
        )
        .child(help(line))
}

/// A draft, by what it would take and do: its name is its agent's.
fn draft_row(w: Window, draft: &Rule) -> AnyElement {
    let id = draft.id;
    let conditions = i18n::text_now(&rules::criteria_line(&draft.spec.criteria));
    let draft = draft.clone();
    view()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .py(px(6.0))
        .child(icon(|| Icon::Sparkles, 16.0).text_color(move || theme().muted_foreground))
        .child(lines(conditions, move || {
            with_entry(w, draft.account_id, |entry| {
                i18n::text(&rules::draft_line(&draft, entry))
            })
        }))
        .child(text_button(
            i18n::key("rule.review.review"),
            true,
            move || review(w, id),
        ))
        .into_element()
}

/// An account's rules under its address, in the order they run.
fn account_rules(w: Window, account: AccountId) -> impl IntoElement {
    let listed = w.local::<Rules>();
    let own = move || -> Vec<Rule> {
        listed.with(|r| {
            let (active, _) = rules::split(&r.0);
            let own = active.into_iter().filter(|r| r.account_id == account);
            own.cloned().collect()
        })
    };
    let email = move || with_entry(w, account, |e| e.map(|e| e.account.email.clone()));
    part(move || email().unwrap_or_default()).child(view().child(each(
        own,
        |rule: &Rule| rule.id,
        move |rule, _| dynamic(move || rule.with(|rule| rule_row(w, rule))),
    )))
}

fn rule_row(w: Window, rule: &Rule) -> AnyElement {
    let id = rule.id;
    let enabled = rule.enabled;
    let title = i18n::text_now(&rules::title(rule));
    let broken = {
        let rule = rule.clone();
        move || with_entry(w, rule.account_id, |entry| rules::cant_run(&rule, entry))
    };
    let line = {
        let rule = rule.clone();
        move || {
            let last_hit = format::date(rule.last_hit_at, &clock(w));
            with_entry(w, rule.account_id, |entry| {
                i18n::text(&rules::rule_line(&rule, entry, last_hit))
            })
        }
    };
    let edit = {
        let rule = rule.clone();
        move || rule::open(w, Request::edit(&rule))
    };
    let more = {
        let rule = rule.clone();
        move || more(w, &rule)
    };
    let broken_ = broken.clone();
    view()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .py(px(6.0))
        .child(
            icon(
                move || match broken() {
                    true => Icon::ExclamationTriangle,
                    false => Icon::Funnel,
                },
                16.0,
            )
            .text_color(move || match broken_() {
                true => theme().destructive,
                false => theme().muted_foreground,
            }),
        )
        .child(
            // The rule itself opens it, as a message's row opens the message.
            lines(title.clone(), line)
                .rounded(px(6.0))
                .label(title.clone())
                .on_press(edit),
        )
        .child(bare_toggle(
            i18n::key("settings.rules.enabled").arg("rule", &title),
            move || enabled,
            move |on| set_enabled(w, id, on),
        ))
        .child(menu_button(
            i18n::key("settings.rules.more").arg("rule", &title),
            Size::Row,
            more,
        ))
        .into_element()
}

/// A rule's menu: its place among its account's, and deleting it.
fn more(w: Window, rule: &Rule) {
    let id = rule.id;
    let order = |up| {
        w.local::<Rules>()
            .with_untracked(|r| rules::moved(&r.0, id, up))
    };
    let (account, confirm) = (rule.account_id, rules::delete_rule(rule));
    let move_ = |key, order: Option<Vec<RuleId>>| {
        MenuItem::new(i18n::t_now(key))
            .disabled(order.is_none())
            .on_select(move || {
                if let Some(order) = order.clone() {
                    reorder(w, account, order);
                }
            })
    };
    let items = vec![
        move_("settings.rules.move_up", order(true)),
        move_("settings.rules.move_down", order(false)),
        MenuItem::separator(),
        MenuItem::new(i18n::t_now("common.delete")).on_select(move || {
            confirm_then(w, confirm.clone(), move || delete(w, id));
        }),
    ];
    drop(popup_menu(items));
}

fn set_enabled(w: Window, id: RuleId, on: bool) {
    w.spawn(async move {
        if let Err(e) = client().set_rule_enabled(id, on).await {
            report(w, i18n::key("error.change_rule"), e);
        }
    });
}

fn reorder(w: Window, account: AccountId, order: Vec<RuleId>) {
    w.spawn(async move {
        if let Err(e) = client().reorder_rules(account, order).await {
            report(w, i18n::key("error.change_rule"), e);
        }
    });
}

fn delete(w: Window, id: RuleId) {
    w.spawn(async move {
        if let Err(e) = client().delete_rule(id).await {
            report(w, i18n::key("error.delete_rule"), e);
        }
    });
}

/// The senders blocked, and the field that blocks another: an address, or `@` and a
/// domain.
fn blocked(w: Window) -> impl IntoElement {
    let listed = move || w.local::<Blocked>().with(|b| b.0.clone());
    let typed = signal(String::new());
    let submission = signal(Submission::new("error.block_address"));
    let busy = move || submission.with(Submission::busy);
    let block = move || {
        let address = typed.get_untracked().trim().to_owned();
        if address.is_empty() {
            return;
        }
        let request: futures_util::future::LocalBoxFuture<'static, _> =
            Box::pin(async move { client().block_address(address).await });
        submit(w, submission, Ok(request), move |_| {
            typed.set(String::new())
        });
    };
    view()
        .gap(px(8.0))
        .child(view().child(each(
            listed,
            |entry: &BlockedSender| entry.address.clone(),
            move |entry, _| {
                let address = entry.with_untracked(|e| e.address.clone());
                let unblocked = address.clone();
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .py(px(4.0))
                    .child(
                        icon(|| Icon::BLOCKED, 16.0).text_color(move || theme().muted_foreground),
                    )
                    .child(
                        text(address.clone())
                            .flex_1()
                            .text_sm()
                            .selectable_text()
                            .text_color(move || theme().foreground),
                    )
                    .child(icon_button(
                        || Icon::XMark,
                        i18n::key("rule.block.unblock_one").arg("address", &address),
                        || true,
                        Size::Row,
                        move || unblock(w, vec![unblocked.clone()]),
                    ))
            },
        )))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    text_input()
                        .flex_1()
                        .label(|| i18n::t("settings.rules.block_address"))
                        .placeholder(|| i18n::t("settings.rules.block_placeholder"))
                        .value(move || typed.get())
                        .on_change(move |text: &str| typed.set(text.to_owned()))
                        .on_submit(move |_: &str| block()),
                )
                .child(labelled_button(
                    Icon::BLOCKED,
                    i18n::key("rule.block.action"),
                    true,
                    move || !busy() && !typed.with(|t| t.trim().is_empty()),
                    block,
                )),
        )
        .child(error(submission))
}
