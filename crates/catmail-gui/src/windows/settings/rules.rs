//! Settings › Rules section: agent rule drafts, active sorting rules, and blocked senders.
//!
//! Reads cached lists from `crate::windows::rules`, formats text with
//! `catmail_frontend::mailbox::rules`, and opens rules in `crate::windows::rules::dialog`.

use std::collections::HashSet;
use std::rc::Rc;

use catmail_core::{AccountId, BlockedSender, Rule};
use catmail_frontend::format;
use catmail_frontend::login::Submission;
use catmail_frontend::mailbox::rules::{self, RuleForm};
use nsh_base::theme;
use nsh_core::element::desktop::MenuItem;
use nsh_core::prelude::*;

use crate::accounts::{Accounts, first_account, with_entry};
use crate::buttons::{Size, icon_button, labelled_button, menu_button, text_button};
use crate::clock::clock;
use crate::engine::client;
use crate::form::{confirm_then, error, submit, text_input};
use crate::icons::{Icon, icon};
use crate::shell::Window;
use crate::shell::i18n::{self, Label};
use crate::shell::theme::SelectableText as _;
use crate::windows::rules::dialog::{self as rule, Request};
use crate::windows::rules::{Blocked, Rules, attempt, review, unblock};

use super::{bare_toggle, folding_part, help, part, section_title};

pub fn rules(w: Window) -> impl IntoElement {
    let listed = w.local::<Rules>();
    let drafts = move || -> Vec<Rule> { listed.with(|r| rules::drafts(&r.0).cloned().collect()) };
    let any_drafts = move || listed.with(|r| rules::waiting(&r.0) > 0);
    // Accounts that have active rules, ordered to match the sidebar.
    let accounts = move || -> Vec<AccountId> {
        let have = |id| listed.with(|r| rules::active(&r.0).any(|r| r.account_id == id));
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
                if let Some(account) = first_account(w) {
                    rule::open(w, Request::new(account, RuleForm::default()));
                }
            },
        )))
        .child(part(i18n::key("settings.rules.blocked")).child(blocked(w)))
}

/// Renders a two-line row with a primary title above secondary help text.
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

/// Renders an agent-proposed draft rule row with a review button.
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

/// Accounts whose rules are folded away in Settings › Rules; every account starts open.
#[derive(Clone, Default, PartialEq)]
struct Folded(HashSet<AccountId>);

/// Renders all active rules for `account` in execution order, in a part that folds them away.
fn account_rules(w: Window, account: AccountId) -> impl IntoElement {
    let listed = w.local::<Rules>();
    let own = move || -> Vec<Rule> {
        listed.with(|r| {
            let own = rules::active(&r.0).filter(|r| r.account_id == account);
            own.cloned().collect()
        })
    };
    let email =
        move || with_entry(w, account, |e| e.map(|e| e.account.email.clone())).unwrap_or_default();
    let folded = w.local::<Folded>();
    let open = move || folded.with(|f| !f.0.contains(&account));
    let toggle = move || {
        folded.update(|f| {
            if !f.0.remove(&account) {
                f.0.insert(account);
            }
        })
    };
    let rows = each(
        own,
        |rule: &Rule| rule.id,
        move |rule, _| dynamic(move || rule.with(|rule| rule_row(w, rule))),
    );
    let count = move || {
        listed.with(|r| {
            rules::active(&r.0)
                .filter(|r| r.account_id == account)
                .count()
        })
    };
    folding_part(email, count, open, toggle, rows)
}

fn rule_row(w: Window, rule: &Rule) -> AnyElement {
    let id = rule.id;
    let enabled = rule.enabled;
    let title = i18n::text_now(&rules::title(rule));
    // Share the rule across the row's action closures.
    let rule = Rc::new(rule.clone());
    let of = |f: fn(Window, &Rule)| {
        let rule = rule.clone();
        move || f(w, &rule)
    };
    let (edit, more) = (of(|w, rule| rule::open(w, Request::edit(rule))), of(more));
    let broken = {
        let rule = rule.clone();
        computed(move || with_entry(w, rule.account_id, |entry| rules::cant_run(&rule, entry)))
    };
    let line = move || {
        let last_hit = format::date(rule.last_hit_at, &clock(w));
        with_entry(w, rule.account_id, |entry| {
            i18n::text(&rules::rule_line(&rule, entry, last_hit))
        })
    };
    view()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .py(px(6.0))
        .child(
            icon(
                move || match broken.get() {
                    true => Icon::ExclamationTriangle,
                    false => Icon::Funnel,
                },
                16.0,
            )
            .text_color(move || match broken.get() {
                true => theme().destructive,
                false => theme().muted_foreground,
            }),
        )
        .child(lines(title.clone(), line))
        .child(icon_button(
            || Icon::PencilSquare,
            i18n::key("settings.rules.edit").arg("rule", &title),
            || true,
            Size::Row,
            edit,
        ))
        .child(bare_toggle(
            i18n::key("settings.rules.enabled").arg("rule", &title),
            move || enabled,
            move |on| {
                let change = async move { client().set_rule_enabled(id, on).await };
                attempt(w, "error.change_rule", change);
            },
        ))
        .child(menu_button(
            i18n::key("settings.rules.more").arg("rule", &title),
            Size::Row,
            more,
        ))
        .into_element()
}

/// Opens the rule context menu to reorder or delete `rule`.
fn more(w: Window, rule: &Rule) {
    let id = rule.id;
    let order = |up| {
        w.local::<Rules>()
            .with_untracked(|r| rules::moved(&r.0, id, up))
    };
    let confirm = rules::delete_rule(rule);
    let move_ = |key, to: Option<usize>| {
        MenuItem::new(i18n::t_now(key))
            .disabled(to.is_none())
            .on_select(move || {
                if let Some(to) = to {
                    let change = async move { client().move_rule(id, to).await };
                    attempt(w, "error.change_rule", change);
                }
            })
    };
    let items = vec![
        move_("settings.rules.move_up", order(true)),
        move_("settings.rules.move_down", order(false)),
        MenuItem::separator(),
        MenuItem::new(i18n::t_now("common.delete")).on_select(move || {
            confirm_then(w, confirm.clone(), move || {
                attempt(w, "error.delete_rule", async move {
                    client().delete_rule(id).await
                });
            });
        }),
    ];
    // Anchor the popup menu to the window rather than the row so background rule reloads
    // do not rebuild and dismiss it; it closes only if the rule itself is deleted.
    let present = move || w.local::<Rules>().with(|r| r.0.iter().any(|r| r.id == id));
    w.open_menu_while(present, items);
}

/// Renders the blocked senders list and an input to block an address or `@domain`.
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
        let request = Box::pin(async move { client().block_address(address).await });
        let request = Ok(request as futures_util::future::LocalBoxFuture<'static, _>);
        submit(w, submission, request, move |_| typed.set(String::new()));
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
