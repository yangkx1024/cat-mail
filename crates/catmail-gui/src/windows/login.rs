//! Account sign-in, identity, and reauthorization forms.
//!
//! All forms verify credentials against the server before saving changes, using the step
//! machine, validation, and copy from `catmail_frontend::login`:
//!
//! - [`sign_in_page`]: Full-window setup or "Add account" flow supporting browser OAuth
//!   (`docs/architecture/oauth.md`) and manual IMAP/SMTP credentials.
//! - [`identity_dialog`]: Modal dialog over Settings to add another sending address.
//! - [`sign_in_again_dialog`]: Modal OAuth reauthorization flow in the browser.
//! - [`enter_password`]: Modal password prompt when an account or identity needs a new password.

use std::rc::Rc;

use catmail_core::{AccountAuth, AccountId, OAuthGrant, OAuthProvider, Security, Verify};
use catmail_frontend::login::{
    self, AccountValues, AddressChoice, IdentityValues, LoginValues, PasswordOf, SECURITIES,
    ServerValues, SignInPage, Step, Submission, sign_in_with,
};
use catmail_frontend::mailbox::AccountEntry;
use catmail_frontend::mailbox::accounts;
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

    /// Renders credential inputs; pressing Enter in any field invokes `submit`.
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

/// Input fields for one mail server (IMAP or SMTP).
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
                            // Update the port placeholder to the default for the selected security mode.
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

/// Renders a radio option with its label and screen-reader checked state.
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
        // Expose selection state to screen readers in addition to the visual indicator.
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

/// Tracks whether the full-window sign-in page is shown (`Some(cancellable)`).
#[derive(Clone, Copy, Default, PartialEq)]
pub struct SignIn(pub Option<bool>);

pub fn add_account(w: Window, cancellable: bool) {
    w.local::<SignIn>().set(SignIn(Some(cancellable)));
}

fn leave_sign_in_page(w: Window) {
    w.local::<SignIn>().set(SignIn(None));
}

/// Coordinates OAuth sign-in state and background tasks on the sign-in page.
#[derive(Clone, Copy)]
struct Flow {
    w: Window,
    page: Signal<SignInPage>,
    /// Active browser OAuth or account-creation task.
    running: Stored<Option<Spawned<()>>>,
    /// OAuth grant held while the user selects a sending address.
    grant: Stored<Option<OAuthGrant>>,
    /// Page-level scope so async tasks survive step transitions and cancel when leaving the page.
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

    /// Starts browser OAuth for `provider`, prompts for a sending address if multiple exist,
    /// and adds the account.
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

    /// Completes OAuth account creation using the selected address or custom `other` input.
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
            // Background sync populates folders and messages via engine events.
            Ok(_) => leave_sign_in_page(self.w),
            Err(e) => self.failed(e),
        }
    }

    /// Cancels active OAuth work and returns to the provider selection step.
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

/// Launches `sign_in` in the system browser and awaits the resulting OAuth grant.
async fn in_the_browser(sign_in: &catmail_core::SignIn) -> Result<OAuthGrant, String> {
    if !open_url(sign_in.url().to_owned()).await {
        return Err(i18n::t_now("error.open_browser"));
    }
    sign_in.finish().await.map_err(|e| e.to_string())
}

/// Destination of the sign-in page's top-left back button.
#[derive(Clone, Copy, PartialEq)]
enum Out {
    /// Returns to the previous sign-in step.
    Back,
    /// Closes the sign-in page and returns to the mailbox (only available when cancellable).
    Leave,
}

pub fn sign_in_page(w: Window, cancellable: bool) -> impl IntoElement {
    let flow = Flow::new(w);
    let page = flow.page();
    // Rebuild the step subtree only when the active step variant changes.
    let step = computed(move || page.with(|p| std::mem::discriminant(p.step())));
    // Shared submission state so the top-left back button disables while `form::submit` runs.
    let submission = signal(Submission::new("error.sign_in"));
    let has_choice = page.with_untracked(SignInPage::has_choice);
    let first = cancellable.then_some(Out::Leave);
    // Hide navigation while the engine verifies and saves the new account.
    let out = computed(move || {
        page.with(|p| match p.step() {
            Step::Choose => first,
            Step::Password if !has_choice => first,
            Step::Password | Step::Browser { .. } | Step::Address(_) => Some(Out::Back),
            Step::Adding => None,
        })
    });
    // Offer backup restore on initial setup screens when no accounts exist yet.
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
            // Vertically center the form when it fits, and scroll when the window is shorter.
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
                                    // Show progress while verifying the OAuth account with the mail servers.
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
                                                backup::restore(w);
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

/// Renders provider OAuth buttons, the password option, and any prior sign-in error.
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

/// Full-width pill button displaying an icon and label for a sign-in method.
fn way_button(icon_of: Icon, label: impl Label, press: impl Fn() + 'static) -> impl IntoElement {
    let label = label.into_label();
    view()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .h(px(40.0))
        .px(px(16.0))
        // Match `form::form_button` pill radius (half the 40 px height).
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

/// Waiting view shown while OAuth runs in the browser, with a button to reopen `url`.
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

/// Lets the user choose a discovered sending address or enter a custom one.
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

/// Displays a centered, selectable error message while `message` returns `Some`.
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

/// Centers a primary action button horizontally beneath a sign-in step.
fn main_button(button: impl IntoElement) -> View {
    view().items_center().child(button)
}

/// Renders the manual IMAP/SMTP credential form driven by `submission`.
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
        // Background sync populates folders and messages via engine events.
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

/// Account ID for which the add-identity modal dialog is currently open.
#[derive(Clone, Copy, Default, PartialEq)]
struct AddIdentity(Option<AccountId>);

pub fn add_identity(w: Window, account: AccountId) {
    w.local::<AddIdentity>().set(AddIdentity(Some(account)));
}

fn close_identity_form(w: Window) {
    w.local::<AddIdentity>().set(AddIdentity(None));
}

/// Modal dialog over Settings for adding and verifying a new sending identity.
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

/// Account ID for which the OAuth reauthorization dialog is currently open.
#[derive(Clone, Copy, Default, PartialEq)]
struct SignInAgain(Option<AccountId>);

/// Opens the browser OAuth reauthorization dialog for `account`.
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

/// Launches OAuth reauthorization immediately on open and cancels waiting if the user closes the dialog.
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
    // Opening the dialog is what starts it: a step of its own in the dialog being built.
    untracked(start);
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

/// Prompts for a new password for an account or identity and verifies it against the server.
///
/// Keeps the dialog open on authentication failure so the user can see the error and retry.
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
