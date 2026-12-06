//! The login forms: the sign-in page, which takes the window's place while there is no
//! account (and from Settings › Accounts' "Add account"), the form for another address
//! an account sends as, in a dialog over Settings, and the dialogs that sign an account in
//! again: to its provider, or with a password given again. The page first asks how: with
//! Google or Microsoft in the browser (docs/architecture/oauth.md), or with a password in
//! the IMAP and SMTP form. All try the login before anything is stored; their steps,
//! fields and wording are `catmail_frontend::login`'s.

use std::rc::Rc;

use catmail_core::{AccountAuth, AccountId, OAuthGrant, OAuthProvider, Security, Verify};
use catmail_frontend::login::{
    self, AccountValues, AddressChoice, IdentityValues, LoginValues, PasswordOf, SECURITIES,
    ServerValues, SignInPage, Step, Submission, sign_in_with,
};
use catmail_frontend::mailbox::AccountEntry;
use catmail_frontend::settings::accounts;
use nsh_base::theme;
use nsh_core::Checked;
use nsh_core::element::{Spawned, open_url};
use nsh_core::prelude::*;

use crate::accounts::with_account;
use crate::buttons::{Size, busy_note, icon_button, text_button};
use crate::engine::client;
use crate::form::{self, change, field, modal, text_input};
use crate::icons::{Icon, icon};
use crate::shell::chrome;
use crate::shell::i18n::{self, Label};
use crate::shell::theme::SelectableText as _;
use crate::shell::{Scope, Window};
use crate::windows::backup;

#[derive(Clone, Copy)]
struct LoginFields {
    email: Signal<String>,
    password: Signal<String>,
    name: Signal<String>,
    username: Signal<String>,
}

impl LoginFields {
    fn new(name: Option<String>) -> Self {
        Self {
            email: signal(String::new()),
            password: signal(String::new()),
            name: signal(name.unwrap_or_default()),
            username: signal(String::new()),
        }
    }

    fn values(self) -> LoginValues {
        LoginValues {
            email: self.email.get_untracked(),
            password: self.password.get_untracked().into(),
            name: self.name.get_untracked(),
            username: self.username.get_untracked(),
        }
    }

    /// The fields; Enter in any of them submits the form.
    fn view(self, submit: Rc<dyn Fn()>) -> View {
        let input = move |value: Signal<String>| {
            let submit = submit.clone();
            text_input()
                .default_value(value.get_untracked())
                .on_change(move |text: &str| value.set(text.to_owned()))
                .on_submit(move |_: &str| submit())
        };
        view()
            .gap(px(14.0))
            .child(field(
                i18n::key("login.email"),
                None,
                input(self.email)
                    .placeholder("you@example.com".to_owned())
                    .auto_focus(true),
            ))
            .child(field(
                i18n::key("login.password"),
                None,
                input(self.password).masked(true),
            ))
            .child(field(
                i18n::key("login.name"),
                Some(i18n::key("login.name_help")),
                input(self.name).placeholder(|| i18n::t("common.optional")),
            ))
            .child(field(
                i18n::key("login.username"),
                None,
                input(self.username).placeholder(|| i18n::t("login.username_placeholder")),
            ))
    }
}

/// The fields of one server, IMAP or SMTP.
#[derive(Clone, Copy)]
struct ServerFields {
    title_key: &'static str,
    example_host: &'static str,
    default_port: fn(Security) -> u16,
    host: Signal<String>,
    port: Signal<String>,
    security: Signal<Security>,
}

impl ServerFields {
    fn new(
        title_key: &'static str,
        example_host: &'static str,
        default_port: fn(Security) -> u16,
    ) -> Self {
        Self {
            title_key,
            example_host,
            default_port,
            host: signal(String::new()),
            port: signal(String::new()),
            security: signal(Security::Tls),
        }
    }

    fn values(self) -> ServerValues {
        ServerValues {
            host: self.host.get_untracked(),
            port: self.port.get_untracked(),
            security: self.security.get_untracked(),
        }
    }

    fn view(self, submit: Rc<dyn Fn()>) -> View {
        let input = move |value: Signal<String>| {
            let submit = submit.clone();
            text_input()
                .on_change(move |text: &str| value.set(text.to_owned()))
                .on_submit(move |_: &str| submit())
        };
        let Self {
            title_key,
            default_port,
            security,
            ..
        } = self;
        view()
            .gap(px(10.0))
            .child(
                text(move || i18n::t(title_key))
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || theme().foreground),
            )
            .child(
                view()
                    .flex_row()
                    .gap(px(12.0))
                    .child(
                        field(
                            i18n::key("login.server"),
                            None,
                            input(self.host).placeholder(self.example_host.to_owned()),
                        )
                        .flex_grow(2.0),
                    )
                    .child(
                        field(
                            i18n::key("login.port"),
                            None,
                            // The new mode's usual port, when it changes.
                            input(self.port)
                                .placeholder(move || default_port(security.get()).to_string()),
                        )
                        .flex_grow(1.0),
                    ),
            )
            .child(
                view()
                    .gap(px(6.0))
                    .child(
                        text(|| i18n::t("login.security"))
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme().foreground),
                    )
                    .child(
                        view()
                            .flex_row()
                            .gap(px(16.0))
                            .children(SECURITIES.map(|mode| {
                                radio(
                                    login::security_label(mode),
                                    move || security.get() == mode,
                                    move || security.set(mode),
                                )
                            })),
                    )
                    .child(when(
                        move || security.get() == Security::Plain,
                        || {
                            text(|| i18n::t("login.plain_warning"))
                                .text_xs()
                                .text_color(move || theme().muted_foreground)
                        },
                    )),
            )
    }
}

/// One of a choice's options: a dot, filled while `on` (checked, to screen readers), and
/// its label.
fn radio(
    label: impl Label,
    on: impl Fn() -> bool + Copy + 'static,
    press: impl Fn() + 'static,
) -> AnyElement {
    let label = label.into_label();
    view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .role(AccessibilityRole::Radio)
        .label(label.clone())
        // Which is chosen, for screen readers too, not only the dot.
        .accessibility_state(move || AccessibilityState {
            checked: Some(if on() { Checked::True } else { Checked::False }),
            ..AccessibilityState::default()
        })
        .on_press(press)
        .child(
            view()
                .w(px(16.0))
                .h(px(16.0))
                .rounded(px(8.0))
                .border_1()
                .items_center()
                .justify_center()
                .border_color(move || if on() { theme().primary } else { theme().input })
                .child(when(on, || {
                    view()
                        .w(px(8.0))
                        .h(px(8.0))
                        .rounded(px(4.0))
                        .bg(move || theme().primary)
                })),
        )
        .child(text(label).text_sm().text_color(move || theme().foreground))
        .into_element()
}

/// The sign-in page in the window's place: `Some(cancellable)`, false for the first
/// account (there is nothing to go back to).
#[derive(Clone, Copy, Default, PartialEq)]
pub struct SignIn(pub Option<bool>);

pub fn add_account(w: Window, cancellable: bool) {
    w.local::<SignIn>().set(SignIn(Some(cancellable)));
}

fn leave_sign_in_page(w: Window) {
    w.local::<SignIn>().set(SignIn(None));
}

/// Signing in with a provider, from the page: its model, and the work it runs.
#[derive(Clone, Copy)]
struct Flow {
    w: Window,
    page: Signal<SignInPage>,
    /// The browser waited for, or the account being added.
    running: Stored<Option<Spawned<()>>>,
    /// What signing in handed out, while the address to send as is chosen.
    grant: Stored<Option<OAuthGrant>>,
    /// The page's, which the work runs in: leaving the page stops it (the engine stops
    /// waiting for the browser), while a step's buttons, which go with the step they
    /// change, don't.
    scope: Scope,
}

impl Flow {
    fn new(w: Window) -> Self {
        Self {
            w,
            page: signal(SignInPage::new(client().oauth_providers())),
            running: stored(None),
            grant: stored(None),
            scope: Scope::current(),
        }
    }

    fn page(self) -> Signal<SignInPage> {
        self.page
    }

    /// Opens `provider`'s page in the browser and waits for it to come back; then the
    /// address to send as, unless there is only one, and the account added.
    fn sign_in_with(self, provider: OAuthProvider) {
        self.run(async move {
            let signed_in = async {
                let sign_in = client()
                    .oauth_sign_in(provider, None)
                    .await
                    .map_err(|e| e.to_string())?;
                self.page
                    .update(|p| p.in_browser(provider, sign_in.url().to_owned()));
                in_the_browser(&sign_in).await
            };
            let grant = match signed_in.await {
                Ok(grant) => grant,
                Err(e) => return self.failed(e),
            };
            let address = change(self.page, |p| {
                p.signed_in(grant.username(), grant.addresses())
            });
            match address {
                Some(address) => self.add(grant, address).await,
                None => self.grant.with(|g| *g = Some(grant)),
            }
        });
    }

    /// The address chosen, `other` if it is another: the account added with it.
    fn address_chosen(self, other: &str) {
        let Some(address) = change(self.page, |p| p.address_chosen(other)) else {
            return;
        };
        let Some(grant) = self.grant.with(Option::take) else {
            return;
        };
        self.run(self.add(grant, address));
    }

    async fn add(self, grant: OAuthGrant, address: String) {
        match client()
            .add_oauth_account(grant, Some(address), Verify::Login)
            .await
        {
            // Background sync syncs it, as one added with a password.
            Ok(_) => leave_sign_in_page(self.w),
            Err(e) => self.failed(e),
        }
    }

    /// Back to the choice, what was going on stopped.
    fn back(self) {
        self.stop();
        self.page.update(SignInPage::back);
    }

    fn failed(self, e: impl std::fmt::Display) {
        self.grant.with(Option::take);
        self.page.update(|p| p.failed(e));
    }

    fn run(self, work: impl Future<Output = ()> + 'static) {
        self.stop();
        let task = self.scope.spawn(work);
        self.running.with(|r| *r = Some(task));
    }

    fn stop(self) {
        if let Some(task) = self.running.with(Option::take) {
            task.cancel();
        }
        self.grant.with(Option::take);
    }
}

/// Opens the provider's page in the browser, and waits for it to come back.
async fn in_the_browser(sign_in: &catmail_core::SignIn) -> Result<OAuthGrant, String> {
    if !open_url(sign_in.url().to_owned()).await {
        return Err(i18n::t_now("error.open_browser"));
    }
    sign_in.finish().await.map_err(|e| e.to_string())
}

/// Where the button in the page's top left corner goes, at the step the page is at.
#[derive(Clone, Copy, PartialEq)]
enum Out {
    /// Back to the choice of how to sign in.
    Back,
    /// Off the page, back to the mailbox: an account added from Settings. The first
    /// account's page has nothing to go back to (the window's own button closes it).
    Leave,
}

pub fn sign_in_page(w: Window, cancellable: bool) -> impl IntoElement {
    let flow = Flow::new(w);
    let page = flow.page();
    // A step's view is built again only when the step changes, not when the address
    // chosen does, say.
    let step = computed(move || page.with(|p| std::mem::discriminant(p.step())));
    // The password form's, which the corner's button waits for: the request is the
    // engine's (`form::submit`).
    let submission = signal(Submission::new("error.sign_in"));
    let has_choice = page.with_untracked(SignInPage::has_choice);
    let first = cancellable.then_some(Out::Leave);
    // None while the account is added, which can't be stopped.
    let out = computed(move || {
        page.with(|p| match p.step() {
            Step::Choose => first,
            Step::Password if !has_choice => first,
            Step::Password | Step::Browser { .. } | Step::Address(_) => Some(Out::Back),
            Step::Adding => None,
        })
    });
    // Where signing in starts, while there is no account: a backup has them.
    let restores = computed(move || {
        !cancellable
            && page.with(|p| match p.step() {
                Step::Choose => true,
                Step::Password => !has_choice,
                Step::Browser { .. } | Step::Address(_) | Step::Adding => false,
            })
    });
    let corner = move || {
        icon_button(
            || Icon::ArrowLeft,
            i18n::key("common.back"),
            move || !submission.with(Submission::busy),
            Size::Bar,
            move || match out.get_untracked() {
                Some(Out::Back) => flow.back(),
                Some(Out::Leave) => leave_sign_in_page(w),
                None => {}
            },
        )
    };
    view()
        .flex_1()
        .bg(move || theme().background)
        .child(chrome::page_bar(when(
            move || out.with(Option::is_some),
            corner,
        )))
        .child(
            // In the middle of the window: as tall as what it shows, scrolling once that is
            // taller than the window.
            view().flex_1().min_h(px(0.0)).justify_center().child(
                scroll().flex_shrink(1.0).child(
                    view().items_center().child(
                        view()
                            .w_full()
                            .max_w(px(480.0))
                            .p(px(24.0))
                            .gap(px(24.0))
                            .child(dynamic(move || {
                                let _ = step.get();
                                match page.with_untracked(|p| p.step().clone()) {
                                    Step::Choose => ways(flow).into_element(),
                                    Step::Browser { provider, url } => {
                                        in_browser(provider, url).into_element()
                                    }
                                    Step::Address(choice) => {
                                        address_choice(flow, choice).into_element()
                                    }
                                    // The account's login checked before it is stored, as with
                                    // a password.
                                    Step::Adding => view()
                                        .items_center()
                                        .child(busy_note(i18n::key("login.signing_in_servers")))
                                        .into_element(),
                                    Step::Password => password_form(w, submission).into_element(),
                                }
                            }))
                            .child(when(
                                move || restores.get(),
                                move || {
                                    view().items_center().child(text_button(
                                        i18n::key("login.restore_backup"),
                                        false,
                                        move || {
                                            if !submission.with_untracked(Submission::busy) {
                                                backup::restore(w, || {});
                                            }
                                        },
                                    ))
                                },
                            )),
                    ),
                ),
            ),
        )
}

/// The ways to sign in, one button each, the same width; why the last try failed over
/// them.
fn ways(flow: Flow) -> impl IntoElement {
    let page = flow.page();
    view()
        .gap(px(12.0))
        .child(page_error(page))
        .children(
            page.with_untracked(|p| p.providers().to_vec())
                .into_iter()
                .map(|provider| {
                    let logo = match provider {
                        OAuthProvider::Google => Icon::Google,
                        OAuthProvider::Microsoft => Icon::Microsoft,
                    };
                    way_button(logo, sign_in_with(provider), move || {
                        flow.sign_in_with(provider);
                    })
                    .into_element()
                }),
        )
        .child(way_button(
            Icon::Key,
            i18n::key("login.sign_in_with_password"),
            move || page.update(SignInPage::with_password),
        ))
}

/// A way to sign in: a wide button, round as the forms' buttons are, its icon (the
/// provider's logo, in its own colors) and its label together in the middle.
fn way_button(icon_of: Icon, label: impl Label, press: impl Fn() + 'static) -> impl IntoElement {
    let label = label.into_label();
    view()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .h(px(40.0))
        .px(px(16.0))
        // Half its height, as `form::form_button`'s.
        .rounded(px(20.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .hover(|s| s.bg(move || theme().accent))
        .role(AccessibilityRole::Button)
        .label(label.clone())
        .on_press(press)
        .child(icon(move || icon_of, 18.0).text_color(move || theme().foreground))
        .child(
            text(label)
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().foreground),
        )
}

/// While the provider's page at `url` is in the browser: it can be opened again (closed
/// by mistake, say); the corner's button gives the sign-in up.
fn in_browser(provider: OAuthProvider, url: String) -> impl IntoElement {
    view()
        .items_center()
        .gap(px(20.0))
        .child(busy_note(login::in_browser(provider)))
        .child(form::form_button(
            i18n::key("login.open_page_again"),
            false,
            || false,
            move || {
                drop(open_url(url.clone()));
            },
        ))
}

/// The addresses the account was found to send as, one to choose, or another to type.
fn address_choice(flow: Flow, choice: AddressChoice) -> impl IntoElement {
    let page = flow.page();
    let chosen = move || {
        page.with(|p| match p.step() {
            Step::Address(choice) => choice.chosen(),
            _ => None,
        })
    };
    let choose = move |n: Option<usize>| page.update(|p| p.choose_address(n));
    let other = signal(String::new());
    let confirm = move || flow.address_chosen(&other.get_untracked());
    let another = text_input()
        .placeholder("you@example.com".to_owned())
        .on_change(move |text: &str| {
            other.set(text.to_owned());
            choose(None);
        })
        .on_submit(move |_: &str| confirm());
    let found = choice.found();
    let choices = view()
        .gap(px(10.0))
        .children(found.iter().enumerate().map(|(n, address)| {
            let address = address.clone();
            radio(
                move || address.clone(),
                move || chosen() == Some(n),
                move || choose(Some(n)),
            )
        }));
    let another = if found.is_empty() {
        field(
            i18n::key("login.address.label"),
            None,
            another.auto_focus(true),
        )
        .into_element()
    } else {
        view()
            .gap(px(6.0))
            .child(radio(
                i18n::key("login.address.another"),
                move || chosen().is_none(),
                move || choose(None),
            ))
            .child(
                another
                    .label(|| i18n::t("login.address.another"))
                    .ml(px(22.0)),
            )
            .into_element()
    };
    view()
        .gap(px(16.0))
        .child(
            text(move || i18n::text(&choice.note()))
                .text_center()
                .text_sm()
                .text_color(move || theme().muted_foreground),
        )
        .child(choices)
        .child(another)
        .child(page_error(page))
        .child(main_button(form::form_button(
            i18n::key("common.continue"),
            true,
            || false,
            confirm,
        )))
}

fn page_error(page: Signal<SignInPage>) -> impl IntoElement {
    error_text(move || page.with(|p| p.error().map(i18n::text)))
}

/// Why the page's last try failed, while `message` says: in its middle, as its other
/// text.
fn error_text(message: impl Fn() -> Option<String> + 'static) -> impl IntoElement {
    let message = computed(message);
    when(
        move || message.with(Option::is_some),
        move || {
            text(move || message.get().unwrap_or_default())
                .text_center()
                .text_sm()
                .selectable_text()
                .text_color(move || theme().destructive)
        },
    )
}

/// A step's button, in the middle under it.
fn main_button(button: impl IntoElement) -> View {
    view().items_center().child(button)
}

/// The IMAP and SMTP form; `submission` its request.
fn password_form(w: Window, submission: Signal<Submission>) -> impl IntoElement {
    let login = LoginFields::new(None);
    let imap = ServerFields::new(
        "login.imap_title",
        "imap.example.com",
        Security::default_imap_port,
    );
    let smtp = ServerFields::new(
        "login.smtp_title",
        "smtp.example.com",
        Security::default_smtp_port,
    );
    let busy = move || submission.with(Submission::busy);
    let sign_in: Rc<dyn Fn()> = Rc::new(move || {
        let values = AccountValues {
            login: login.values(),
            imap: imap.values(),
            smtp: smtp.values(),
        };
        let request = values.new_account().map(|new| {
            let password = values.login.password;
            Box::pin(async move { client().add_account(new, password, Verify::Login).await })
                as futures_util::future::LocalBoxFuture<'static, _>
        });
        // Background sync syncs it: its folders and messages appear through the engine's
        // events, and how that goes in its status.
        form::submit(w, submission, request, move |_| leave_sign_in_page(w));
    });
    let submit = sign_in.clone();
    view()
        .gap(px(24.0))
        .child(login.view(sign_in.clone()))
        .child(imap.view(sign_in.clone()))
        .child(smtp.view(sign_in.clone()))
        .child(error_text(form::failure(submission)))
        .child(form::form_button(
            i18n::key("login.sign_in"),
            true,
            busy,
            move || submit(),
        ))
}

/// The form for another address of the account, while it is open.
#[derive(Clone, Copy, Default, PartialEq)]
struct AddIdentity(Option<AccountId>);

pub fn add_identity(w: Window, account: AccountId) {
    w.local::<AddIdentity>().set(AddIdentity(Some(account)));
}

fn close_identity_form(w: Window) {
    w.local::<AddIdentity>().set(AddIdentity(None));
}

/// The form, over Settings, while it is open. The login is tried before the address is
/// stored, as for an account; once it is, the form closes and the address is listed with
/// the account when the sidebar reads it again.
pub fn identity_dialog(w: Window) -> impl IntoElement {
    dynamic(move || {
        let Some(account) = w.local::<AddIdentity>().get().0 else {
            return view().into_element();
        };
        let entry = with_account(w, account, Clone::clone);
        match entry {
            Some(entry) => identity_form(w, account, entry).into_element(),
            None => view().into_element(),
        }
    })
}

fn identity_form(w: Window, account: AccountId, entry: AccountEntry) -> impl IntoElement {
    let login = LoginFields::new(accounts::new_identity_name(&entry));
    let smtp = ServerFields::new(
        "login.smtp_title",
        "smtp.example.com",
        Security::default_smtp_port,
    );
    let submission = signal(Submission::new("error.sign_in"));
    let busy = move || submission.with(Submission::busy);
    let add: Rc<dyn Fn()> = Rc::new(move || {
        let values = IdentityValues {
            login: login.values(),
            smtp: smtp.values(),
        };
        let request = values.new_identity().map(|new| {
            let password = values.login.password;
            Box::pin(async move {
                client()
                    .add_identity(account, new, password, Verify::Login)
                    .await
            }) as futures_util::future::LocalBoxFuture<'static, _>
        });
        form::submit(w, submission, request, move |_| close_identity_form(w));
    });
    let cancel = move || {
        if !untracked(busy) {
            close_identity_form(w);
        }
    };
    let submit = add.clone();
    modal(
        w,
        512.0,
        cancel,
        view()
            .gap(px(20.0))
            .child(form::title(move || {
                i18n::text(&accounts::new_identity_title(&entry))
            }))
            .child(
                scroll().max_h(px(520.0)).child(
                    view()
                        .gap(px(20.0))
                        .child(login.view(add.clone()))
                        .child(smtp.view(add.clone())),
                ),
            )
            .child(form::error(submission))
            .child(form::actions(
                Some(Rc::new(cancel)),
                i18n::key("common.add"),
                busy,
                move || submit(),
            )),
    )
}

/// The dialog that signs an account in to its provider again, while it is open.
#[derive(Clone, Copy, Default, PartialEq)]
struct SignInAgain(Option<AccountId>);

/// Signs `account` in to its provider again, in the browser, from a dialog that waits
/// for it: its sign-in ended (`ServerProblem::needs_sign_in`).
pub fn sign_in_again(w: Window, account: AccountId) {
    w.local::<SignInAgain>().set(SignInAgain(Some(account)));
}

fn close_sign_in_again(w: Window) {
    w.local::<SignInAgain>().set(SignInAgain(None));
}

pub fn sign_in_again_dialog(w: Window) -> impl IntoElement {
    dynamic(move || {
        let Some(account) = w.local::<SignInAgain>().get().0 else {
            return view().into_element();
        };
        let found = with_account(w, account, |entry| {
            (entry.account.email.clone(), entry.account.auth)
        });
        match found {
            Some((email, AccountAuth::OAuth(provider))) => {
                again_form(w, account, email, provider).into_element()
            }
            _ => view().into_element(),
        }
    })
}

/// Opens the provider's page at once, and waits; failing, says why and can try again.
/// Cancel, closing the dialog, stops waiting: the work is the dialog's.
fn again_form(
    w: Window,
    account: AccountId,
    email: String,
    provider: OAuthProvider,
) -> impl IntoElement {
    let submission = signal(Submission::new("error.sign_in"));
    let busy = move || submission.with(Submission::busy);
    let dialog = Scope::current();
    let start = move || {
        if change(submission, |s| s.begin(Ok(()))).is_none() {
            return;
        }
        let work = async move {
            let result = signed_in_again(account).await;
            if change(submission, |s| s.ended(result)).is_some() {
                close_sign_in_again(w);
            }
        };
        dialog.spawn(work);
    };
    start();
    modal(
        w,
        448.0,
        move || close_sign_in_again(w),
        view()
            .gap(px(20.0))
            .child(form::title(move || {
                i18n::text(&login::sign_in_again_title(&email))
            }))
            .child(when(busy, move || busy_note(login::in_browser(provider))))
            .child(form::error(submission))
            .child(form::buttons(
                Some(
                    form::form_button(
                        i18n::key("common.cancel"),
                        false,
                        || false,
                        move || close_sign_in_again(w),
                    )
                    .into_element(),
                ),
                Some(
                    form::form_button(i18n::key("login.sign_in"), true, busy, start).into_element(),
                ),
            )),
    )
}

/// Asks for a password again, of an account or of an address with a login of its own:
/// the server rejects the one stored, none is, or the user changed it at the provider.
/// The login is tried with what is typed before it is stored: the dialog stays open
/// until the server took it, and says why if it didn't.
pub fn enter_password(w: Window, of: PasswordOf) {
    let email = with_account(w, of.account(), |entry| {
        let email = of.email(&entry.account, &entry.identities);
        email.map(str::to_owned)
    });
    let Some(email) = email.flatten() else {
        return;
    };
    form::ask_name(
        w,
        form::NameRequest {
            title: login::password_title(&email),
            name: String::new(),
            placeholder_key: None,
            ok_key: "common.save",
            failure_key: "error.sign_in",
            may_be_empty: false,
            masked: true,
            request: Rc::new(move |password| {
                Box::pin(async move {
                    let password = password.into();
                    client().set_password(of, password, Verify::Login).await
                })
            }),
        },
    );
}

async fn signed_in_again(account: AccountId) -> Result<(), String> {
    let client = client();
    let sign_in = client
        .oauth_sign_in_again(account)
        .await
        .map_err(|e| e.to_string())?;
    let grant = in_the_browser(&sign_in).await?;
    client
        .reauthorize(account, grant)
        .await
        .map_err(|e| e.to_string())
}
