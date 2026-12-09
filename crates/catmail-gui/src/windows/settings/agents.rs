//! Settings › Agents section for configuring the local MCP server and bearer tokens.
//!
//! - Enables or disables the loopback MCP server managed by `shell` and updates its port.
//! - Lists, creates, and revokes bearer tokens scoped by permission tier and account.
//! - Displays copyable Claude Code and Codex setup commands using the newest token or a
//!   placeholder.
//!
//! Copy and command formatting come from `catmail_frontend::settings::mcp` and
//! `catmail_mcp` (shared with `catmail mcp token add`).

use std::time::Duration;

use catmail_frontend::format;
use catmail_frontend::login::{Submission, parse_port};
use catmail_frontend::settings::mcp::connect::{self, Example};
use catmail_frontend::settings::mcp::{self, Access, NewToken, Status, Tier, Token, Tokens};
use futures_util::StreamExt as _;
use nsh_base::theme;
use nsh_core::element::desktop::MenuItem;
use nsh_core::prelude::*;

use crate::accounts::with_accounts;
use crate::buttons::{Size, icon_button, labelled_button};
use crate::clock::clock;
use crate::form::{confirm_then, error, menu_field, submit, text_input};
use crate::icons::{Icon, icon};
use crate::shell;
use crate::shell::i18n;
use crate::shell::tasks::off_thread;
use crate::shell::theme::SelectableText as _;
use crate::shell::{Scope, Window};
use crate::toast::report;

use super::{help, part, prefs, section_title, toggle};

/// Signal holding the newly created `(name, secret)` pair for one-time display.
type Made = Signal<Option<(String, String)>>;

pub fn agents(w: Window) -> impl IntoElement {
    let made: Made = signal(None);
    view()
        .gap(px(16.0))
        .child(section_title(i18n::key("settings.nav.agents")))
        .child(server(w))
        .child(
            part(i18n::key("settings.agents.tokens")).child(match shell::tokens() {
                Some(tokens) => tokens_list(w, tokens, made).into_element(),
                None => help(i18n::key("settings.agents.no_config_dir")).into_element(),
            }),
        )
        .child(part(i18n::key("settings.agents.connect")).child(connecting(w, made)))
}

fn server(w: Window) -> impl IntoElement {
    let (now, mut changes) = shell::follow_mcp();
    let status = signal(now);
    spawn(async move {
        while let Some(now) = changes.next().await {
            status.set(now);
        }
    });
    let enabled = move || prefs(w, |s| s.mcp.enabled);
    view()
        .gap(px(16.0))
        .child(
            view()
                .gap(px(6.0))
                .child(toggle(i18n::key("settings.agents.enable"), enabled, |on| {
                    shell::update_settings(|s| s.mcp.enabled = on)
                }))
                .child(when(enabled, move || status_line(status))),
        )
        .child(port_field(w))
}

/// Displays the server's listening URL or startup error beneath the toggle while enabled.
fn status_line(status: Signal<Status>) -> impl IntoElement {
    text(move || status.with(|s| i18n::text(&s.line())))
        .text_xs()
        .selectable_text()
        // Align horizontally with the toggle switch's label text.
        .pl(px(46.0))
        .text_color(move || {
            if status.with(|s| matches!(s, Status::Failed(_))) {
                theme().destructive
            } else {
                theme().muted_foreground
            }
        })
}

/// Renders the MCP server port input, committing changes on Enter or blur to avoid restarting per keystroke.
fn port_field(w: Window) -> impl IntoElement {
    let typed = signal(prefs(w, |s| s.mcp.port).to_string());
    let error = signal(None::<i18n::Text>);
    let take = move || match parse_port(&typed.get_untracked()) {
        Ok(port) => {
            error.set(None);
            shell::update_settings(|s| s.mcp.port = port);
        }
        Err(why) => error.set(Some(why)),
    };
    // Place the label beside the short numeric field on a single row.
    view()
        .gap(px(6.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .child(
                    text(|| i18n::t("login.port"))
                        .text_sm()
                        .text_color(move || theme().foreground),
                )
                .child(
                    text_input()
                        .w(px(120.0))
                        .label(|| i18n::t("login.port"))
                        .default_value(typed.get_untracked())
                        .on_change(move |text: &str| typed.set(text.to_owned()))
                        .on_submit(move |_: &str| take())
                        .on_blur(take),
                ),
        )
        .child(when(
            move || error.with(Option::is_some),
            move || {
                text(move || error.with(|e| e.as_ref().map(i18n::text).unwrap_or_default()))
                    .text_xs()
                    .text_color(move || theme().destructive)
            },
        ))
}

fn tokens_list(w: Window, tokens: Tokens, made: Made) -> impl IntoElement {
    let list = signal(Vec::<Token>::new());
    // Reload tokens on mount (the CLI may modify them externally) and after add/remove
    // actions; the effect cancels automatically when the section unmounts.
    let reads = signal(0_u32);
    {
        let tokens = tokens.clone();
        effect(move || {
            reads.get();
            let tokens = tokens.clone();
            spawn(async move {
                match off_thread(move || tokens.list()).await {
                    Some(Ok(read)) => list.set(read),
                    Some(Err(e)) => report(w, i18n::key("error.read_tokens"), e),
                    None => {}
                }
            });
        });
    }
    let name = signal(String::new());
    // Permissions for the new token; defaults to read-only across all accounts.
    let access = signal(Access::default());
    // Scope for popup menus that update `access`.
    let scope = Scope::current();
    let submission = signal(Submission::new("error.add_token"));
    let busy = move || submission.with(Submission::busy);
    let add = {
        let tokens = tokens.clone();
        move || {
            let wanted = name.get_untracked();
            if wanted.trim().is_empty() {
                return;
            }
            let may = access.get_untracked();
            let tokens = tokens.clone();
            let request = async move {
                off_thread(move || tokens.add(&wanted, may).map_err(|e| e.to_string()))
                    .await
                    .unwrap_or_else(|| Err("its thread stopped".to_owned()))
            };
            submit(
                w,
                submission,
                Ok(Box::pin(request)),
                move |NewToken { token, secret }| {
                    name.set(String::new());
                    access.set(Access::default());
                    made.set(Some((token.name, secret)));
                    reads.update(|n| *n += 1);
                },
            );
        }
    };
    let add_on_enter = add.clone();
    let rows = each(
        move || list.get(),
        |token| token.name.clone(),
        move |token, _| token_row(w, token.get_untracked(), tokens.clone(), made, reads),
    );
    view()
        .gap(px(12.0))
        .child(view().child(rows))
        .child(when(move || made.get().is_some(), move || made_token(made)))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    text_input()
                        .flex_1()
                        .label(|| i18n::t("settings.agents.token_name"))
                        .placeholder(|| i18n::t("settings.agents.token_name_placeholder"))
                        .value(move || name.get())
                        .on_change(move |text: &str| name.set(text.to_owned()))
                        .on_submit(move |_: &str| add_on_enter()),
                )
                .child(labelled_button(
                    Icon::Plus,
                    i18n::key("settings.agents.add_token"),
                    true,
                    move || !busy() && !name.with(|n| n.trim().is_empty()),
                    add,
                )),
        )
        // Place tier and account pickers on their own row so long option labels fit on one line.
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    menu_field(
                        i18n::key("settings.agents.tier_label"),
                        move || i18n::text(&mcp::tier_label(access.with(|a| a.tier))),
                        move || choose_tier(scope, access),
                    )
                    .flex_1(),
                )
                .child(
                    menu_field(
                        i18n::key("settings.nav.accounts"),
                        move || {
                            access.with(|a| i18n::text(&mcp::accounts_label(a.accounts.as_deref())))
                        },
                        move || choose_account(w, scope, access),
                    )
                    .flex_1(),
                ),
        )
        .child(error(submission))
}

fn choose_tier(scope: Scope, access: Signal<Access>) {
    let current = access.with_untracked(|a| a.tier);
    let items = Tier::ALL
        .into_iter()
        .map(|t| {
            MenuItem::new(i18n::text_now(&mcp::tier_label(t)))
                .checked(t == current)
                .on_select(move || access.update(|a| a.tier = t))
        })
        .collect();
    scope.open_menu(items);
}

/// Opens a picker for all accounts or a single account (multi-account subsets use the CLI).
fn choose_account(w: Window, scope: Scope, access: Signal<Access>) {
    let current = access.with_untracked(|a| a.accounts.clone());
    let emails: Vec<String> = with_accounts(w, |list| {
        list.iter().map(|e| e.account.email.clone()).collect()
    });
    let all = MenuItem::new(i18n::text_now(&mcp::accounts_label(None)))
        .checked(current.is_none())
        .on_select(move || access.update(|a| a.accounts = None));
    let items = std::iter::once(all)
        .chain(emails.into_iter().map(|email| {
            let chosen = current.as_deref() == Some(std::slice::from_ref(&email));
            MenuItem::new(email.clone())
                .checked(chosen)
                .on_select(move || access.update(|a| a.accounts = Some(vec![email.clone()])))
        }))
        .collect();
    scope.open_menu(items);
}

fn token_row(
    w: Window,
    token: Token,
    tokens: Tokens,
    made: Made,
    reads: Signal<u32>,
) -> AnyElement {
    let name = token.name.clone();
    let remove = move || {
        let (name, tokens) = (name.clone(), tokens.clone());
        confirm_then(w, mcp::remove_token(&name), move || {
            // Spawn on the window so removal completes even if the user closes this tab
            // while waiting on the token file lock.
            w.spawn(async move {
                let gone = name.clone();
                if let Some(Err(e)) = off_thread(move || tokens.remove(&gone)).await {
                    report(w, i18n::key("error.remove_token"), e);
                    return;
                }
                if reads.try_get().is_none() {
                    return;
                }
                // Clear the one-time secret banner if the user just revoked that token.
                if made.with_untracked(|m| m.as_ref().is_some_and(|(n, _)| *n == name)) {
                    made.set(None);
                }
                reads.update(|n| *n += 1);
            });
        });
    };
    view()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .py(px(6.0))
        .child(icon(|| Icon::Key, 16.0).text_color(move || theme().muted_foreground))
        .child(
            view()
                .flex_1()
                .gap(px(2.0))
                .child(
                    text(token.name.clone())
                        .text_sm()
                        .selectable_text()
                        .text_color(move || theme().foreground),
                )
                .child(help(move || {
                    let made = format::date(Some(token.created_at), &clock(w)).unwrap_or_default();
                    i18n::text(&mcp::token_line(&token.access, made))
                })),
        )
        .child(icon_button(
            || Icon::Trash,
            i18n::key("settings.agents.remove_token"),
            || true,
            Size::Row,
            remove,
        ))
        .into_element()
}

/// Displays a newly created bearer secret once so the user can copy it.
fn made_token(made: Made) -> impl IntoElement {
    let secret = move || made.with(|m| m.as_ref().map(|(_, s)| s.clone()).unwrap_or_default());
    view()
        .gap(px(6.0))
        .p(px(12.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().muted)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    text(secret)
                        .flex_1()
                        .text_sm()
                        .font_family("monospace")
                        .selectable_text()
                        .text_color(move || theme().foreground),
                )
                .child(copy_button(move || untracked(secret))),
        )
        .child(help(i18n::key("settings.agents.bearer_help")))
}

/// Renders a copy button that briefly shows a check icon on success (Linux always reports success).
fn copy_button(text_: impl Fn() -> String + 'static) -> impl IntoElement {
    let copied = signal(false);
    // Track press count so only the latest timer clears the copied indicator.
    let presses = signal(0_u32);
    icon_button(
        move || {
            if copied.get() {
                Icon::Check
            } else {
                Icon::ClipboardDocument
            }
        },
        move || {
            i18n::t(if copied.get() {
                "common.copied"
            } else {
                "common.copy"
            })
            .to_owned()
        },
        || true,
        Size::Row,
        move || {
            let written = set_clipboard_text(text_());
            presses.update(|n| *n += 1);
            let this = presses.get_untracked();
            spawn(async move {
                if written.await == ClipboardWrite::Failed {
                    copied.try_set(false);
                    return;
                }
                copied.try_set(true);
                timer(COPIED_SHOWN).await;
                if presses.try_get() == Some(this) {
                    copied.try_set(false);
                }
            });
        },
    )
}

const COPIED_SHOWN: Duration = Duration::from_millis(1500);

/// Renders copyable agent setup commands using the newly created token or a placeholder.
fn connecting(w: Window, made: Made) -> impl IntoElement {
    // Rebuild setup examples only when the port or created secret changes.
    let port = computed(move || prefs(w, |s| s.mcp.port));
    let secret = computed(move || made.with(|m| m.as_ref().map(|(_, secret)| secret.clone())));
    dynamic(move || {
        let url = connect::local_url(port.get());
        let secret = secret.get();
        let token = secret.as_deref().unwrap_or(connect::TOKEN_PLACEHOLDER);
        view()
            .gap(px(16.0))
            .children(connect::examples(&url, token).map(|e| example(e).into_element()))
            .children(
                secret.is_none().then(|| {
                    help(i18n::key("settings.agents.token_placeholder_help")).into_element()
                }),
            )
            .child(help(i18n::key("settings.agents.remote_note")))
            .into_element()
    })
}

fn example(example: Example) -> impl IntoElement {
    let commands = example.commands.clone();
    let has_codex_note = example.note.is_some();
    view()
        .gap(px(6.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .child(
                    text(example.agent)
                        .flex_1()
                        .text_sm()
                        .text_color(move || theme().foreground),
                )
                .child(copy_button(move || commands.clone())),
        )
        .child(
            view()
                .p(px(10.0))
                .rounded(px(8.0))
                .bg(move || theme().muted)
                .child(
                    text(example.commands)
                        .text_xs()
                        .font_family("monospace")
                        .selectable_text()
                        .text_color(move || theme().foreground),
                ),
        )
        .children(
            has_codex_note.then(|| help(i18n::key("settings.agents.codex_note")).into_element()),
        )
}
