//! The Settings dialog: appearance (light or dark, the theme for each, importing a terminal
//! color scheme), accounts and the addresses they send as, reading (with the cache of
//! remote images), the rules that sort arriving mail and the blocked senders, agents (the
//! MCP server, its tokens), and what this build is. The
//! settings are `shell`'s, shared by every window; the themes and their import are
//! `catmail_frontend::settings::theme`'s, the wording of Accounts `catmail_frontend::settings::accounts`'.
//!
//! General: opening at login (the system's, `catmail_frontend::system::autostart`), running in the
//! background, new mail notifications, and backing up and restoring (`windows::backup`).

mod about;
mod accounts;
mod agents;
mod appearance;
mod reading;
mod rules;

use catmail_frontend::settings::Settings;
use catmail_frontend::system::autostart::{self, State};
use futures_util::StreamExt as _;
use nsh_base::{SwitchElement, switch, theme};
use nsh_core::element::desktop::MenuItem;
use nsh_core::prelude::*;

use crate::buttons::{Size, icon_button, labelled_button, menu_item};
use crate::form::{self, modal};
use crate::icons::Icon;
use crate::shell;
use crate::shell::Window;
use crate::shell::i18n::{self, Label, Language};
use crate::shell::tasks::off_thread;
use crate::toast::report;
use crate::windows::backup;

use accounts::accounts_section;

/// The settings, as this view last heard of them.
#[derive(Clone, Default, PartialEq)]
pub struct Prefs(pub Settings);

/// Follows the settings in this window, for what shows them (the app's root sets the
/// appearance). For every window's root.
pub fn follow(w: Window) {
    // Read and followed at once: a change from another window meanwhile isn't missed.
    let (now, mut changes) = shell::follow_settings();
    w.local::<Prefs>().set(Prefs(now));
    spawn(async move {
        while let Some(settings) = changes.next().await {
            w.local::<Prefs>().set(Prefs(settings));
        }
    });
}

fn prefs<R>(w: Window, f: impl FnOnce(&Settings) -> R) -> R {
    w.local::<Prefs>().with(|p| f(&p.0))
}

/// In the mailbox, Ctrl+, opens the dialog.
pub fn bind_keys(w: Window) {
    on_key("mod+,", move |_| open(w));
}

#[derive(Clone, Copy, Default, PartialEq)]
struct SettingsOpen(bool);

/// The section shown, while the dialog is open.
#[derive(Clone, Copy, PartialEq)]
struct Shown(Section);

impl Default for Shown {
    fn default() -> Self {
        Self(Section::General)
    }
}

pub fn open(w: Window) {
    // `CATMAIL_GUI_SETTINGS=appearance` (or `accounts`, `reading`, `rules`, `agents`,
    // `about`) shows that section first, for looking at it without a mouse (screenshots).
    let first = match std::env::var("CATMAIL_GUI_SETTINGS").as_deref() {
        Ok("appearance") => Section::Appearance,
        Ok("accounts") => Section::Accounts,
        Ok("reading") => Section::Reading,
        Ok("rules") => Section::Rules,
        Ok("agents") => Section::Agents,
        Ok("about") => Section::About,
        _ => Section::General,
    };
    w.local::<Shown>().set(Shown(first));
    w.local::<SettingsOpen>().set(SettingsOpen(true));
}

pub fn close(w: Window) {
    w.local::<SettingsOpen>().set(SettingsOpen(false));
}

/// Opens the dialog at the rules, where the drafts AI agents proposed wait.
pub fn open_rules(w: Window) {
    open(w);
    w.local::<Shown>().set(Shown(Section::Rules));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    General,
    Appearance,
    Accounts,
    Reading,
    Rules,
    Agents,
    About,
}

impl Section {
    const ALL: [(Section, &'static str, Icon); 7] = [
        (Section::General, "settings.nav.general", Icon::Cog6Tooth),
        (Section::Appearance, "settings.nav.appearance", Icon::Swatch),
        (Section::Accounts, "settings.nav.accounts", Icon::UserCircle),
        (Section::Reading, "settings.nav.reading", Icon::EnvelopeOpen),
        (Section::Rules, "settings.nav.rules", Icon::Funnel),
        (Section::Agents, "settings.nav.agents", Icon::Sparkles),
        (
            Section::About,
            "settings.nav.about",
            Icon::InformationCircle,
        ),
    ];
}

pub fn dialog(w: Window) -> impl IntoElement {
    when(
        move || w.local::<SettingsOpen>().get().0,
        move || settings_dialog(w),
    )
}

fn settings_dialog(w: Window) -> impl IntoElement {
    let shown = w.local::<Shown>();
    let section = computed(move || shown.get().0);
    // The sections' menu down the left, 160 px wide.
    let nav = view()
        .w(px(160.0))
        .flex_shrink_0()
        .gap(px(8.0))
        .pr(px(12.0))
        .border_r_1()
        .border_color(move || theme().border)
        .children(Section::ALL.map(|(which, key, glyph)| {
            let selected = move || section.get() == which;
            menu_item(move || glyph, move || i18n::t(key), selected)
                .label(move || SharedString::from(i18n::t(key)))
                .on_press(move || shown.set(Shown(which)))
                .into_element()
        }));
    // Made again only when another section is chosen: what a section reads as it is
    // built (the settings, say) doesn't remake it, which would drop what it holds (a
    // token just made, a name being typed).
    let content = dynamic(move || {
        let which = section.get();
        untracked(|| match which {
            Section::General => general(w).into_element(),
            Section::Appearance => appearance::appearance(w).into_element(),
            Section::Accounts => accounts_section(w).into_element(),
            Section::Reading => reading::reading(w).into_element(),
            Section::Rules => rules::rules(w).into_element(),
            Section::Agents => agents::agents(w).into_element(),
            Section::About => about::about().into_element(),
        })
    });
    modal(
        w,
        800.0,
        move || close(w),
        view()
            .gap(px(16.0))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .child(form::title(i18n::key("settings.title")).flex_1())
                    // Taller than the title: it overhangs the row, so the title sits
                    // as far below the dialog's top as the content ends above its bottom.
                    .child(
                        icon_button(
                            || Icon::XMark,
                            i18n::key("common.close"),
                            || true,
                            Size::Bar,
                            move || close(w),
                        )
                        .my(px(-8.0)),
                    ),
            )
            .child(
                view().flex_row().h(px(512.0)).child(nav).child(
                    // Out to the dialog's right edge, so the scroll bar runs along it; the
                    // content keeps the dialog's padding, clear of the bar that overlays it.
                    scroll()
                        .flex_1()
                        .mr(px(-form::PADDING))
                        .child(view().pl(px(20.0)).pr(px(form::PADDING)).child(content)),
                ),
            ),
    )
}

fn section_title(title: impl Label) -> Text {
    text(title.into_label())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(move || theme().foreground)
}

fn help(text_: impl Label) -> Text {
    text(text_.into_label())
        .text_xs()
        .text_color(move || theme().muted_foreground)
}

/// A part of a section, with its heading: set apart by the space above it, more than
/// what is inside a part has between its rows.
fn part(heading: impl Label) -> View {
    view().gap(px(12.0)).pt(px(8.0)).child(
        text(heading.into_label())
            .text_sm()
            .font_weight(FontWeight::MEDIUM)
            .text_color(move || theme().foreground),
    )
}

/// The switch every setting that is on or off has.
fn switch_(
    checked: impl Fn() -> bool + Copy + 'static,
    change: impl Fn(bool) + 'static,
) -> SwitchElement {
    switch()
        .checked(checked)
        .on_change(move |on: &bool| change(*on))
        .track_class("w-9 h-5 rounded-full p-0.5 bg-input checked:bg-primary")
        .thumb_class("size-4 rounded-full bg-background checked:translate-x-4")
}

fn toggle(
    label: impl Label,
    checked: impl Fn() -> bool + Copy + 'static,
    change: impl Fn(bool) + 'static,
) -> SwitchElement {
    switch_(checked, change)
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(
            text(label.into_label())
                .text_sm()
                .text_color(move || theme().foreground),
        )
}

/// A [`toggle`] with nothing beside it, in a row that says what it turns on: `name` is
/// for screen readers.
fn bare_toggle(
    name: impl Label,
    checked: impl Fn() -> bool + Copy + 'static,
    change: impl Fn(bool) + 'static,
) -> SwitchElement {
    let name = name.into_label();
    switch_(checked, change).accessibility_label(move || Some(SharedString::from(name())))
}

/// Language, opening at login, keeping running once its windows are closed, and telling
/// about new mail.
fn general(w: Window) -> impl IntoElement {
    let at_login = autostart::available(shell::config_dir().as_deref());
    view()
        .gap(px(16.0))
        .child(section_title(i18n::key("settings.nav.general")))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(16.0))
                .child(
                    text(|| i18n::t("settings.general.language"))
                        .flex_1()
                        .text_sm()
                        .text_color(move || theme().foreground),
                )
                .child(
                    form::menu_field(
                        i18n::key("settings.general.language"),
                        move || i18n::text(&prefs(w, |s| s.language).label()),
                        move || choose_language(w),
                    )
                    .w(px(160.0)),
                ),
        )
        .child(when(move || at_login, move || open_at_login(w)))
        .child(toggle(
            i18n::key("settings.general.keep_running"),
            move || prefs(w, |s| s.keep_running),
            |on| shell::update_settings(|s| s.keep_running = on),
        ))
        .child(toggle(
            i18n::key("settings.general.notify_new_mail"),
            move || prefs(w, |s| s.notify_new_mail),
            |on| shell::update_settings(|s| s.notify_new_mail = on),
        ))
        .child(backup_row(w))
}

/// Saving what no server has to a file, and putting such a file back.
fn backup_row(w: Window) -> impl IntoElement {
    view()
        .gap(px(12.0))
        .pt(px(16.0))
        .border_t_1()
        .border_color(move || theme().border)
        .child(
            view()
                .gap(px(2.0))
                .child(
                    text(|| i18n::t("settings.general.backup"))
                        .text_sm()
                        .text_color(move || theme().foreground),
                )
                .child(help(i18n::key("settings.general.backup_help"))),
        )
        .child(
            view()
                .flex_row()
                .gap(px(8.0))
                .child(labelled_button(
                    Icon::ArrowDownTray,
                    i18n::key("settings.general.back_up"),
                    true,
                    move || backup::idle(w),
                    // The dialog covers what the window says once a file is picked.
                    move || backup::back_up(w, move || close(w)),
                ))
                .child(labelled_button(
                    Icon::ArrowPath,
                    i18n::key("settings.general.restore"),
                    true,
                    move || backup::idle(w),
                    move || backup::restore(w, move || close(w)),
                )),
        )
}

fn choose_language(w: Window) {
    let current = untracked(|| prefs(w, |s| s.language));
    let items = Language::all()
        .map(|language| {
            MenuItem::new(i18n::text_now(&language.label()))
                .checked(language == current)
                .on_select(move || shell::update_settings(|s| s.language = language))
        })
        .collect();
    w.open_menu(items);
}

/// The system's login item, read again as the section opens: System Settings may have
/// changed it since. The switch takes no presses while the system answers: its answer
/// can't be foretold (it may need approval), and two presses could finish in either
/// order.
fn open_at_login(w: Window) -> impl IntoElement {
    let config = shell::config_dir();
    let on = signal(false);
    let busy = signal(true);
    let read = config.clone();
    spawn(async move {
        if let Some(now) = off_thread(move || autostart::state(read.as_deref())).await {
            on.set(now == State::On);
        }
        busy.set(false);
    });
    toggle(
        i18n::key("settings.general.open_at_login"),
        move || on.get(),
        move |want| {
            on.set(want);
            busy.set(true);
            let config = config.clone();
            spawn(async move {
                let change = move || autostart::set(config.as_deref(), want);
                if let Some((now, done)) = off_thread(change).await {
                    on.set(now == State::On);
                    if let Err(e) = done {
                        report(w, i18n::key("error.change_autostart"), e);
                    }
                }
                busy.set(false);
            });
        },
    )
    .disabled(move || busy.get())
}
