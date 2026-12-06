//! Settings › Accounts: each account, the addresses it sends as and which is the default,
//! adding and removing them. Their wording is `catmail_frontend::settings::accounts`'.

use std::rc::Rc;

use catmail_core::{Account, AccountId, Identity, IdentityId};
use catmail_frontend::login::PasswordOf;
use catmail_frontend::settings::accounts;
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::accounts::{Accounts, with_account};
use crate::buttons::{Size, icon_button};
use crate::engine::client;
use crate::form::{NameRequest, ask_name, confirm_then};
use crate::icons::{Icon, icon};
use crate::shell::i18n;
use crate::toast::report;
use crate::windows::login;

use crate::buttons::labelled_button;

use super::{close, help, section_title, toggle};
use crate::shell::Window;
use crate::shell::theme::SelectableText as _;

pub fn accounts_section(w: Window) -> impl IntoElement {
    let accounts = move || {
        w.local::<Accounts>()
            .with(|a| a.0.clone().unwrap_or_default())
    };
    view()
        .gap(px(16.0))
        .child(section_title(i18n::key("settings.nav.accounts")))
        .child(view().child(each(
            accounts,
            |entry| entry.account.id,
            move |entry, _| {
                // Built again when what it shows changes (a name, which address is the
                // default), not when the account's counts or status do.
                let shown =
                    computed(move || entry.with(|e| (e.account.clone(), e.identities.clone())));
                dynamic(move || {
                    shown.with(|(account, identities)| account_rows(w, account, identities))
                })
            },
        )))
        .child(view().flex_row().child(labelled_button(
            Icon::Plus,
            i18n::key("settings.accounts.add_account"),
            true,
            || true,
            move || {
                login::add_account(w, true);
                close(w);
            },
        )))
}

fn account_rows(w: Window, account: &Account, identities: &[Identity]) -> AnyElement {
    let account_id = account.id;
    let account_for_signs_in = account.clone();
    let muted = move || theme().muted_foreground;
    let identities = identities
        .iter()
        .map(|identity| {
            let id = identity.id;
            let default = identity.is_default;
            let saves_sent = identity.server_saves_sent(account);
            view()
                .flex_row()
                .items_start()
                .gap(px(12.0))
                .py(px(6.0))
                // Under the account's email, past its icon.
                .pl(px(32.0))
                .child(
                    icon(|| Icon::PaperAirplane, 16.0)
                        .mt(px(2.0))
                        .text_color(muted),
                )
                .child(
                    view()
                        .flex_1()
                        .gap(px(2.0))
                        // As the From line has it: with its name.
                        .child(
                            text(identity.address().to_string())
                                .text_sm()
                                .selectable_text()
                                .text_color(move || theme().foreground),
                        )
                        .child(help(identity.smtp.host.clone()))
                        .child(view().pt(px(4.0)).child(toggle(
                            i18n::key("settings.accounts.server_saves_sent"),
                            move || saves_sent,
                            move |on| set_saves_sent(w, id, on),
                        ))),
                )
                .child(
                    view()
                        .flex_row()
                        .gap(px(2.0))
                        .child(icon_button(
                            || Icon::PencilSquare,
                            i18n::key("common.rename"),
                            || true,
                            Size::Row,
                            move || rename_identity(w, account_id, id),
                        ))
                        // Its own login's, when it has one.
                        .children(
                            PasswordOf::of_identity(identity).map(|of| change_password(w, of)),
                        )
                        // Filled for the default, which stays so until another is made it.
                        .child(icon_button(
                            move || if default { Icon::StarSolid } else { Icon::Star },
                            move || {
                                i18n::t(if default {
                                    "settings.accounts.default"
                                } else {
                                    "settings.accounts.make_default"
                                })
                                .to_owned()
                            },
                            || true,
                            Size::Row,
                            move || {
                                if !default {
                                    make_default(w, id);
                                }
                            },
                        ))
                        .children((!default).then(|| {
                            icon_button(
                                || Icon::Trash,
                                i18n::key("settings.accounts.remove_address"),
                                || true,
                                Size::Row,
                                move || remove_identity(w, account_id, id),
                            )
                            .into_element()
                        })),
                )
                .into_element()
        })
        .collect::<Vec<_>>();
    view()
        .py(px(10.0))
        .border_b_1()
        .border_color(move || theme().border)
        .child(
            view()
                .flex_row()
                .items_start()
                .gap(px(12.0))
                .child(icon(|| Icon::UserCircle, 20.0).text_color(muted))
                .child(
                    view()
                        .flex_1()
                        .gap(px(2.0))
                        .child(
                            text(account.email.clone())
                                .text_sm()
                                .selectable_text()
                                .text_color(move || theme().foreground),
                        )
                        .child(help(move || {
                            i18n::text(&accounts::signs_in(&account_for_signs_in))
                        })),
                )
                .children(PasswordOf::of_account(account).map(|of| change_password(w, of)))
                // The confirmation says what goes, and that the server keeps it all.
                .child(icon_button(
                    || Icon::Trash,
                    i18n::key("settings.accounts.remove_account"),
                    || true,
                    Size::Row,
                    move || remove_account(w, account_id),
                )),
        )
        .children(identities)
        .child(
            view()
                .flex_row()
                .pl(px(28.0))
                .pt(px(4.0))
                .child(labelled_button(
                    Icon::Plus,
                    i18n::key("settings.accounts.add_address"),
                    false,
                    || true,
                    move || login::add_identity(w, account_id),
                )),
        )
        .into_element()
}

/// Opens the dialog that takes the password again: changed at the provider, say.
fn change_password(w: Window, of: PasswordOf) -> AnyElement {
    icon_button(
        || Icon::Key,
        i18n::key("settings.accounts.change_password"),
        || true,
        Size::Row,
        move || login::enter_password(w, of),
    )
    .into_element()
}

fn entry(w: Window, id: AccountId) -> Option<catmail_frontend::mailbox::AccountEntry> {
    with_account(w, id, Clone::clone)
}

fn remove_account(w: Window, id: AccountId) {
    let Some(entry) = entry(w, id) else {
        return;
    };
    confirm_then(w, accounts::remove_account(&entry), move || {
        w.spawn(async move {
            if let Err(e) = client().remove_account(id).await {
                report(w, i18n::key("error.remove_account"), e);
            }
        });
    });
}

fn remove_identity(w: Window, account: AccountId, id: IdentityId) {
    let Some(confirm) = entry(w, account).and_then(|e| accounts::remove_identity(&e, id)) else {
        return;
    };
    confirm_then(w, confirm, move || {
        w.spawn(async move {
            if let Err(e) = client().remove_identity(id).await {
                report(w, i18n::key("error.remove_address"), e);
            }
        });
    });
}

fn make_default(w: Window, id: IdentityId) {
    w.spawn(async move {
        if let Err(e) = client().set_default_identity(id).await {
            report(w, i18n::key("error.make_default_address"), e);
        }
    });
}

/// Whether its server saves what it sends to Sent itself, as the user says now: the
/// guess is not made again.
fn set_saves_sent(w: Window, id: IdentityId, saves: bool) {
    w.spawn(async move {
        if let Err(e) = client().set_identity_saves_sent(id, Some(saves)).await {
            report(w, i18n::key("error.change_saves_sent"), e);
        }
    });
}

fn rename_identity(w: Window, account: AccountId, id: IdentityId) {
    let Some(entry) = entry(w, account) else {
        return;
    };
    let Some(identity) = accounts::identity(&entry, id) else {
        return;
    };
    ask_name(
        w,
        NameRequest {
            title: accounts::rename_title(identity),
            // Empty, the address goes alone.
            name: identity.display_name.clone().unwrap_or_default(),
            placeholder_key: Some("common.optional"),
            ok_key: "common.save",
            failure_key: "error.change_name",
            may_be_empty: true,
            masked: false,
            request: Rc::new(move |name| {
                Box::pin(async move { client().set_identity_name(id, Some(&name)).await.map(drop) })
            }),
        },
    );
}
