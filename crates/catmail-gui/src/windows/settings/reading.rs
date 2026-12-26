//! Settings › Reading section: list preview lines, conversation grouping, always-visible
//! reading pane, and remote image cache.

use catmail_frontend::settings::{PREVIEW_LINES, image_cache_help};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::engine::client;
use crate::icons::Icon;
use crate::shell;
use crate::shell::i18n;
use crate::toast::report;

use crate::buttons::labelled_button;

use super::{help, prefs, section_title, toggle};
use crate::shell::Window;

pub fn reading(w: Window) -> impl IntoElement {
    // Measure the cache whenever this section mounts; the task cancels when it unmounts.
    let size = signal(None::<u64>);
    let clearing = signal(false);
    spawn(async move {
        match client().image_cache_size().await {
            Ok(bytes) => size.set(Some(bytes)),
            Err(e) => tracing::warn!(error = %e, "couldn't measure the image cache"),
        }
    });
    let clear = move || {
        if clearing.get_untracked() {
            return;
        }
        clearing.set(true);
        // Run cache deletion on the window so closing this tab mid-clear does not cancel it.
        w.spawn(async move {
            let cleared = client().clear_image_cache().await;
            if let Err(e) = cleared {
                report(w, i18n::key("error.clear_image_cache"), e);
            }
            let measured = client().image_cache_size().await.ok();
            if size.try_set(measured) {
                clearing.set(false);
            }
        });
    };
    view()
        .gap(px(16.0))
        .child(section_title(i18n::key("settings.nav.reading")))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .child(
                    text(|| i18n::t("settings.reading.preview_lines"))
                        .flex_1()
                        .text_sm()
                        .text_color(move || theme().foreground),
                )
                .child(
                    view()
                        .flex_row()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .children(PREVIEW_LINES.map(|lines| {
                            let selected =
                                move || prefs(w, |settings| settings.preview_line_count() == lines);
                            view()
                                .h(px(28.0))
                                .px(px(12.0))
                                .justify_center()
                                .rounded(px(7.0))
                                .bg(move || {
                                    if selected() {
                                        crate::shell::theme::tint(theme().primary)
                                    } else {
                                        AdaptiveColor::TRANSPARENT
                                    }
                                })
                                .label(move || {
                                    SharedString::from(i18n::t(match lines {
                                        1 => "settings.reading.preview_lines.1",
                                        2 => "settings.reading.preview_lines.2",
                                        _ => "settings.reading.preview_lines.3",
                                    }))
                                })
                                .on_press(move || {
                                    shell::update_settings(|settings| {
                                        settings.preview_lines = lines;
                                    });
                                })
                                .child(
                                    text(move || lines.to_string())
                                        .text_sm()
                                        .text_color(move || theme().foreground),
                                )
                                .into_element()
                        })),
                ),
        )
        .child(toggle(
            i18n::key("settings.reading.group_conversations"),
            move || prefs(w, |s| s.group_conversations),
            |on| shell::update_settings(|s| s.group_conversations = on),
        ))
        .child(toggle(
            i18n::key("settings.reading.always_show_reading_pane"),
            move || prefs(w, |s| s.always_show_reading_pane),
            |on| shell::update_settings(|s| s.always_show_reading_pane = on),
        ))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .pt(px(16.0))
                .border_t_1()
                .border_color(move || theme().border)
                .child(
                    view()
                        .flex_1()
                        .gap(px(2.0))
                        .child(
                            text(|| i18n::t("settings.reading.remote_images"))
                                .text_sm()
                                .text_color(move || theme().foreground),
                        )
                        .child(help(move || i18n::text(&image_cache_help(size.get())))),
                )
                .child(labelled_button(
                    Icon::Trash,
                    i18n::key("settings.reading.clear_cache"),
                    true,
                    move || !clearing.get() && size.get().is_some_and(|bytes| bytes > 0),
                    clear,
                )),
        )
}
