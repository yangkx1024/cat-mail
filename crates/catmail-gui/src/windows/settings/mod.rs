//! Modal Settings dialog and shared preferences subscription.
//!
//! Shared settings live in `shell` across all windows. Sections cover:
//!
//! - General: language, open at login (`catmail_frontend::system::autostart`), background
//!   residency, notifications, and backup/restore (`crate::windows::backup`).
//! - `appearance`: light/dark mode, built-in themes, terminal palette import, and text size.
//! - `accounts`: connected accounts, sending identities, and default sender selection.
//! - `reading`: mark-read behavior, always-visible reading pane, and remote image cache.
//! - `rules`: agent-proposed rule drafts, active sorting rules, and blocked senders.
//! - `smart`: saved local searches shown as sidebar folders.
//! - `templates`: saved message templates.
//! - `agents`: local MCP server toggle, port, bearer tokens, and client setup commands.
//! - `about`: version, build commit, links, and copyright notice.

mod about;
mod accounts;
mod agents;
mod appearance;
mod reading;
mod rule_order;
mod rules;
mod smart;
mod templates;

use catmail_frontend::settings::{DEFAULT_TEXT_SIZE, Settings};
use catmail_frontend::system::autostart::{self, State};
use futures_util::StreamExt as _;
use nsh_base::{SwitchElement, theme};
use nsh_core::element::desktop::MenuItem;
use nsh_core::prelude::*;

use crate::buttons::{Size, fold_button, fold_label, icon_button, labelled_button, menu_item};
use crate::form::{self, modal, switch_, toggle};
use crate::icons::Icon;
use crate::motion;
use crate::shell;
use crate::shell::Window;
use crate::shell::i18n::{self, Label, Language};
use crate::shell::tasks::off_thread;
use crate::toast::report;
use crate::windows::backup;

use accounts::accounts_section;

/// Latest [`Settings`] snapshot observed by this window.
#[derive(Clone, Default, PartialEq)]
pub struct Prefs(pub Settings);

/// Subscribes this window to settings updates from `shell`; call once at each window root.
pub fn follow(w: Window) {
    // Read the current snapshot and subscribe atomically so cross-window edits are not missed.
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

/// Whether any message template is saved.
pub fn has_templates(w: Window) -> bool {
    prefs(w, |s| !s.templates.is_empty())
}

/// Returns whether lists have a row for each conversation instead of each message.
pub(crate) fn group_conversations(w: Window) -> bool {
    prefs(w, |s| s.group_conversations)
}

/// Returns whether the reading pane stays open beside the list in this window.
pub(crate) fn always_show_reading_pane(w: Window) -> bool {
    prefs(w, |s| s.always_show_reading_pane)
}

/// Binds the text size shortcuts (`Ctrl` `+` / `−` / `0`) on any window and, on the
/// mailbox window, the Settings shortcut (`Cmd+,` / `Ctrl+,`).
pub fn bind_keys(w: Window, mailbox: bool) {
    if mailbox {
        on_key("mod+,", move |_| open(w));
    }
    for key in ["mod+=", "mod+plus", "mod+shift+="] {
        on_key(key, |_| step_text_size(1));
    }
    on_key("mod+minus", |_| step_text_size(-1));
    on_key("mod+0", |_| {
        shell::update_settings(|s| s.text_size = DEFAULT_TEXT_SIZE);
    });
}

fn step_text_size(step: isize) {
    shell::update_settings(|s| s.text_size = s.stepped_text_size(step));
}

#[derive(Clone, Copy, Default, PartialEq)]
struct SettingsOpen(bool);

/// Currently active Settings tab while the dialog is open.
#[derive(Clone, Copy, PartialEq)]
struct Shown(Section);

impl Default for Shown {
    fn default() -> Self {
        Self(Section::General)
    }
}

/// Opens Settings on its first tab. If it is already open, leaves it as it is: switching tabs
/// would discard what the current one holds, such as a new token's secret, shown only once.
pub fn open(w: Window) {
    if w.local::<SettingsOpen>().with_untracked(|s| s.0) {
        return;
    }
    // Allow `CATMAIL_GUI_SETTINGS` to select the initial tab for automated screenshots.
    let first = match std::env::var("CATMAIL_GUI_SETTINGS").as_deref() {
        Ok("appearance") => Section::Appearance,
        Ok("accounts") => Section::Accounts,
        Ok("reading") => Section::Reading,
        Ok("rules") => Section::Rules,
        Ok("smart") => Section::Smart,
        Ok("templates") => Section::Templates,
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

/// Opens Settings directly to the Rules tab, where pending agent rule drafts appear.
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
    Smart,
    Templates,
    Agents,
    About,
}

impl Section {
    const ALL: [(Section, &'static str, Icon); 9] = [
        (Section::General, "settings.nav.general", Icon::Cog6Tooth),
        (Section::Appearance, "settings.nav.appearance", Icon::Swatch),
        (Section::Accounts, "settings.nav.accounts", Icon::UserCircle),
        (Section::Reading, "settings.nav.reading", Icon::EnvelopeOpen),
        (Section::Rules, "settings.nav.rules", Icon::Funnel),
        (Section::Smart, "settings.nav.smart", Icon::Funnel),
        (
            Section::Templates,
            "settings.nav.templates",
            Icon::DocumentText,
        ),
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
    // Render the 160 px left navigation sidebar for switching sections.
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
    // Rebuild the section subtree only when switching tabs so reactive reads do not reset
    // local form state (such as a generated token or partially typed name).
    let content = dynamic(move || {
        let which = section.get();
        untracked(|| match which {
            Section::General => general(w).into_element(),
            Section::Appearance => appearance::appearance(w).into_element(),
            Section::Accounts => accounts_section(w).into_element(),
            Section::Reading => reading::reading(w).into_element(),
            Section::Rules => rules::rules(w).into_element(),
            Section::Smart => smart::smart_folders(w).into_element(),
            Section::Templates => templates::templates(w).into_element(),
            Section::Agents => agents::agents(w).into_element(),
            Section::About => about::about().into_element(),
        })
    });
    modal(
        w,
        800.0,
        move || close(w),
        view()
            .test_id("settings")
            .gap(px(16.0))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .child(form::title(i18n::key("settings.title")).flex_1())
                    // Let the close button overhang vertically so the title aligns symmetrically
                    // with the dialog padding.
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
                    // Extend the scroll container to the dialog's right edge while keeping
                    // content inset from the scrollbar.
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

/// Renders a row's two lines: its title above a secondary `line` ([`help`]).
fn lines(title: String, line: Text) -> View {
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
        .child(line)
}

/// Renders a titled subsection with extra top spacing to separate it from preceding rows.
fn part(heading: impl Label) -> View {
    view()
        .gap(px(12.0))
        .pt(px(8.0))
        .child(part_heading(heading))
}

/// Renders a [`part`] whose `content` folds away under its heading, `name`, followed by how many
/// items it holds, `count`.
fn folding_part(
    name: impl Fn() -> String + Copy + 'static,
    count: impl Fn() -> usize + 'static,
    open: impl Fn() -> bool + Copy + 'static,
    toggle: impl Fn() + Copy + 'static,
    content: impl IntoElement,
) -> View {
    let heading = view()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        // The heading has nothing else to do, so pressing anywhere on it folds, as in the sidebar.
        // The keyboard reaches the fold button alone: one stop, named, with its expanded state.
        .on_press(toggle)
        .focusable(false)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(part_heading(name).min_w(px(0.0)).number_of_lines(1))
                .child(
                    text(move || count().to_string())
                        .flex_shrink_0()
                        .text_sm()
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(fold_button(
            open,
            move || fold_label(open(), &name()),
            Size::Row,
            toggle,
        ));
    // A fold's gap would stay while it is closed, so the content carries the part's 12 pt, less
    // the 2 pt the 24 pt fold button adds below the heading's 20 pt line.
    view().pt(px(8.0)).child(
        motion::fold(open)
            .child(heading)
            .content(view().pt(px(10.0)).child(content)),
    )
}

fn part_heading(heading: impl Label) -> Text {
    text(heading.into_label())
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || theme().foreground)
}

/// Renders a standalone switch with an accessible `name` label when the row provides its own text.
fn bare_toggle(
    name: impl Label,
    checked: impl Fn() -> bool + Copy + 'static,
    change: impl Fn(bool) + 'static,
) -> SwitchElement {
    let name = name.into_label();
    switch_(checked, change).accessibility_label(move || Some(SharedString::from(name())))
}

/// Renders the General section: language, autostart, background residency, notifications, and backups.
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

/// Renders backup and restore buttons for local mail data and settings.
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
                    move || backup::back_up(w),
                ))
                .child(labelled_button(
                    Icon::ArrowPath,
                    i18n::key("settings.general.restore"),
                    true,
                    move || backup::idle(w),
                    move || backup::restore(w),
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

/// Renders the "Open at login" toggle, querying current OS autostart state on open.
///
/// Disables the switch during OS calls because approval prompts and out-of-order responses
/// make rapid toggles unreliable.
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
