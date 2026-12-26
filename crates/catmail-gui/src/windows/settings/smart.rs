//! Settings › Smart folders: manage saved local searches shown as sidebar folders.

use catmail_core::FlagFilter;
use catmail_frontend::settings::sidebar::SmartFolder;
use nsh_base::theme;
use nsh_core::element::desktop::MenuItem;
use nsh_core::prelude::*;

use crate::buttons::{Size, icon_button, labelled_button};
use crate::form::{self, menu_field};
use crate::icons::{Icon, icon};
use crate::shell;
use crate::shell::Window;
use crate::shell::i18n;

use super::{help, section_title};

#[derive(Clone, Default, PartialEq)]
struct Editing(Option<EditState>);

#[derive(Clone, PartialEq)]
struct EditState {
    id: Option<u64>,
    name: String,
    query: String,
    flags: FlagFilter,
    has_attachments: bool,
    within_days: Option<u32>,
}

pub fn smart_folders(w: Window) -> impl IntoElement {
    let listed = computed(move || {
        w.local::<crate::windows::settings::Prefs>()
            .with(|p| p.0.sidebar.smart_folders.clone())
    });
    let content = view()
        .gap(px(12.0))
        .child(section_title(i18n::key("settings.nav.smart")))
        .child(help(i18n::key("settings.smart.help")))
        .child(each(
            listed,
            |folder| folder.id,
            move |folder, _| dynamic(move || row(w, &folder.get())),
        ))
        .child(view().flex_row().child(labelled_button(
            Icon::Plus,
            i18n::key("settings.smart.add"),
            true,
            || true,
            move || {
                w.local::<Editing>().set(Editing(Some(EditState {
                    id: None,
                    name: String::new(),
                    query: String::new(),
                    flags: FlagFilter::All,
                    has_attachments: false,
                    within_days: None,
                })));
            },
        )));
    let editing = computed(move || w.local::<Editing>().with(|e| e.0.clone()));
    view()
        .gap(px(16.0))
        .child(content)
        .child(dynamic(move || match editing.get() {
            Some(state) => edit_dialog(w, state).into_element(),
            None => view().into_element(),
        }))
}

fn row(w: Window, folder: &SmartFolder) -> AnyElement {
    let id = folder.id;
    let name = &folder.name;
    let summary = i18n::text_now(&folder.summary());
    let state = EditState {
        id: Some(id),
        name: folder.name.clone(),
        query: folder.query.clone(),
        flags: folder.flags,
        has_attachments: folder.has_attachments,
        within_days: folder.within_days,
    };
    view()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .py(px(6.0))
        .border_b_1()
        .border_color(move || theme().border)
        .child(icon(|| Icon::Funnel, 16.0).text_color(move || theme().muted_foreground))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    text(name.clone())
                        .number_of_lines(1)
                        .text_sm()
                        .text_color(move || theme().foreground),
                )
                .child(
                    text(summary)
                        .number_of_lines(1)
                        .text_xs()
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(icon_button(
            || Icon::PencilSquare,
            i18n::key("settings.smart.edit").arg("name", name),
            || true,
            Size::Row,
            move || w.local::<Editing>().set(Editing(Some(state.clone()))),
        ))
        .child(icon_button(
            || Icon::Trash,
            i18n::key("settings.smart.delete").arg("name", name),
            || true,
            Size::Row,
            move || {
                shell::update_settings(|settings| {
                    settings.sidebar.remove_smart(id);
                });
            },
        ))
        .into_element()
}

fn filter_label(flags: FlagFilter) -> i18n::Text {
    match flags {
        FlagFilter::All => i18n::Text::key("smart.filter.all"),
        FlagFilter::Unread => i18n::Text::key("smart.filter.unread"),
        FlagFilter::Read => i18n::Text::key("smart.filter.read"),
        FlagFilter::Flagged => i18n::Text::key("smart.filter.flagged"),
        FlagFilter::Unflagged => i18n::Text::key("smart.filter.unflagged"),
    }
}

fn period_label(days: Option<u32>) -> i18n::Text {
    match days {
        None => i18n::Text::key("smart.period.any"),
        Some(days) => i18n::Text::key("smart.period.days").arg("days", days),
    }
}

fn edit_dialog(w: Window, state: EditState) -> impl IntoElement {
    let name = signal(state.name.clone());
    let query = signal(state.query.clone());
    let flags = signal(state.flags);
    let attachments = signal(state.has_attachments);
    let days = signal(state.within_days);
    let id = state.id;
    let valid = move || !name.get().trim().is_empty();
    let close = move || {
        w.local::<Editing>().set(Editing(None));
    };
    let save = move || {
        if !valid() {
            return;
        }
        let folder = SmartFolder {
            id: id.unwrap_or(0),
            name: name.get_untracked().trim().to_owned(),
            query: query.get_untracked().trim().to_owned(),
            flags: flags.get_untracked(),
            has_attachments: attachments.get_untracked(),
            within_days: days.get_untracked(),
        };
        shell::update_settings(|settings| match id {
            Some(id) => {
                settings.sidebar.update_smart(id, folder);
            }
            None => {
                settings.sidebar.add_smart(folder);
            }
        });
        close();
    };
    form::modal(
        w,
        520.0,
        close,
        view()
            .test_id("smart-folder-editor")
            .gap(px(12.0))
            .child(form::title(i18n::key(if id.is_some() {
                "settings.smart.edit_title"
            } else {
                "settings.smart.add_title"
            })))
            .child(
                form::text_input()
                    .label(|| i18n::t("settings.smart.name"))
                    .placeholder(|| i18n::t("settings.smart.name"))
                    .value(move || name.get())
                    .auto_focus(true)
                    .on_change(move |t: &str| name.set(t.to_owned())),
            )
            .child(
                form::text_input()
                    .label(|| i18n::t("settings.smart.query"))
                    .placeholder(|| i18n::t("settings.smart.query_placeholder"))
                    .value(move || query.get())
                    .on_change(move |t: &str| query.set(t.to_owned())),
            )
            .child(
                view()
                    .flex_row()
                    .gap(px(8.0))
                    .child(
                        menu_field(
                            i18n::key("settings.smart.flags"),
                            move || i18n::text(&filter_label(flags.get())),
                            move || {
                                let items = [
                                    FlagFilter::All,
                                    FlagFilter::Unread,
                                    FlagFilter::Read,
                                    FlagFilter::Flagged,
                                    FlagFilter::Unflagged,
                                ]
                                .into_iter()
                                .map(|which| {
                                    MenuItem::new(i18n::text_now(&filter_label(which)))
                                        .checked(flags.get_untracked() == which)
                                        .on_select(move || flags.set(which))
                                })
                                .collect();
                                w.open_menu(items);
                            },
                        )
                        .flex_1(),
                    )
                    .child(
                        menu_field(
                            i18n::key("settings.smart.period"),
                            move || i18n::text(&period_label(days.get())),
                            move || {
                                let items = [None, Some(7), Some(30), Some(90)]
                                    .into_iter()
                                    .map(|which| {
                                        MenuItem::new(i18n::text_now(&period_label(which)))
                                            .checked(days.get_untracked() == which)
                                            .on_select(move || days.set(which))
                                    })
                                    .collect();
                                w.open_menu(items);
                            },
                        )
                        .flex_1(),
                    ),
            )
            .child(super::toggle(
                i18n::key("settings.smart.attachments"),
                move || attachments.get(),
                move |on| attachments.set(on),
            ))
            .child(form::actions(
                Some(std::rc::Rc::new(close)),
                i18n::key("common.save"),
                || false,
                save,
            )),
    )
}
