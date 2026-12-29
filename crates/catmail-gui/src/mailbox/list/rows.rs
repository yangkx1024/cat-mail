//! Virtual list cell rendering for day headings, message rows, draft rows, and outbox rows.

use catmail_core::{ConversationRow, Flags, MessageId, MessageSummary};
use catmail_frontend::format;
use catmail_frontend::mailbox::list::{self, Line, Listing, ROW_LABELS, Row, RowId, Severity};
use nsh_base::theme;
use nsh_core::keymap::Modifiers;
use nsh_core::prelude::*;

use crate::buttons::Size;
use crate::clock::clock;
use crate::icons::{Icon, icon};
use crate::mailbox::commands;
use crate::shell::i18n;

use super::{AnchorRef, Anchored, edit_selected_draft, list_open};
use crate::mailbox::listing::{
    Checked, LabelNames, Selected, ShownIn, open, select_range_to, toggle_checked,
};
use crate::shell::Window;

/// Shared window signals and hover state captured once for all virtual list cells.
#[derive(Clone, Copy)]
pub struct Rows {
    w: Window,
    listing: Signal<Listing>,
    selected: Signal<Selected>,
    checked: Signal<Checked>,
    anchored: Signal<Anchored>,
    anchor: Stored<AnchorRef>,
    shown_in: Signal<ShownIn>,
    label_names: Signal<LabelNames>,
    /// Hover state keyed by [`RowId`] so scrolling recycled cells does not carry hover across rows.
    hovered: Signal<Option<RowId>>,
}

impl Rows {
    /// Captures list signals from `w` when creating the virtual list.
    pub fn new(w: Window) -> Self {
        Self {
            w,
            listing: w.local(),
            selected: w.local(),
            checked: w.local(),
            anchored: w.local(),
            anchor: w.kept(),
            shown_in: w.local(),
            label_names: w.local(),
            hovered: signal(None),
        }
    }

    /// Returns the [`Line`] (day heading or row) at `index`.
    fn line(self, index: usize) -> Option<Line> {
        self.listing.with(|l| l.line(index))
    }

    fn selected(self) -> Option<RowId> {
        self.selected.with(|s| s.0)
    }

    /// Returns the currently anchored [`RowId`], if any.
    fn anchored(self) -> Option<RowId> {
        self.anchored.with(|a| a.0)
    }

    /// Returns the [`ElementRef`] used by `follow_selection` to measure the anchored row.
    fn anchor(self) -> Option<ElementRef> {
        self.anchor.with(|r| r.0)
    }

    fn hovered(self) -> Option<RowId> {
        self.hovered.get()
    }

    /// Records pointer entry onto row `id`.
    fn enter(self, id: Option<RowId>) {
        self.hovered.set(id);
    }

    /// Clears hover if `id` is still the hovered row.
    fn leave(self, id: Option<RowId>) {
        if self.hovered.get_untracked() == id {
            self.hovered.set(None);
        }
    }

    fn checked(self, id: MessageId) -> bool {
        self.checked.with(|c| c.0.ids().contains(&id))
    }

    /// Returns display names for `message`'s user labels, excluding the folder currently viewed ([`ShownIn`]).
    fn label_names(self, message: &MessageSummary) -> Vec<String> {
        let shown_in = self
            .shown_in
            .with(|s| s.0.get(&message.account_id).copied());
        self.label_names
            .with(|l| list::label_names(&l.0, message, shown_in))
    }
}

/// Maps an optional row item through `f` into localized text, returning an empty string when absent.
fn field<T: 'static, R: Into<i18n::Text>>(
    item: Memo<Option<T>>,
    f: impl Fn(&T) -> R + 'static,
) -> impl Fn() -> String {
    move || {
        item.with(|i| {
            i.as_ref()
                .map(|i| i18n::text(&f(i).into()))
                .unwrap_or_default()
        })
    }
}

/// Renders a recycled virtual list cell at `at`, switching dynamically between day headers and row types.
pub fn item(rows: Rows, at: Position) -> impl IntoElement {
    let item = computed(move || rows.line(at.index()));
    let kind = computed(move || {
        item.with(|item| match item {
            Some(Line::Day(_)) | None => 0,
            Some(Line::Row(Row::Message(_) | Row::ServerDraft(_))) => 1,
            Some(Line::Row(Row::Draft(_))) => 2,
            Some(Line::Row(Row::Outbox(_))) => 3,
        })
    });
    dynamic(move || match kind.get() {
        1 => message_row(rows, item).into_element(),
        2 => draft_row(rows, item).into_element(),
        3 => outbox_row(rows, item).into_element(),
        _ => text(move || {
            item.with(|item| match item {
                Some(Line::Day(label)) => i18n::text(label),
                _ => String::new(),
            })
        })
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .px(px(8.0))
        .pt(px(12.0))
        .pb(px(4.0))
        .text_color(move || theme().muted_foreground)
        .into_element(),
    })
}

/// Vertical margin (in points) around each row box inside its cell, accounted for by `follow_selection`.
pub(super) const ROW_MARGIN_Y: f32 = 2.0;

/// Builds the interactive row container handling selection/hover backgrounds, anchoring, and click/double-click.
fn row_box(rows: Rows, item: Memo<Option<Line>>) -> View {
    let w = rows.w;
    // Extract only the lightweight `RowId` so hover changes do not clone full row summaries.
    let id = computed(move || {
        item.with(|item| match item {
            Some(Line::Row(row)) => Some(row.id()),
            _ => None,
        })
    });
    let id = move || id.get();
    // Returns `true` when `other` matches this cell's current row ID.
    let is = move |other: Option<RowId>| {
        let id = id();
        id.is_some() && other == id
    };
    let selected = move || is(rows.selected());
    let hovered = move || is(rows.hovered());
    let anchored = move || is(rows.anchored());
    // Add vertical margin so adjacent selected and hovered row highlights stay visually separated.
    view()
        // Attach the zero-size anchor overlay measured by `follow_selection` when this row is anchored.
        .child(when(anchored, move || {
            let marker = view().absolute().inset_0();
            match rows.anchor() {
                Some(anchor) => marker.element_ref(&anchor),
                None => marker,
            }
        }))
        .rounded(px(8.0))
        .my(px(ROW_MARGIN_Y))
        .bg(move || {
            if selected() {
                crate::shell::theme::list_active()
            } else if hovered() {
                crate::shell::theme::list_hover()
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .on_mouse_enter(move |_: &MouseEvent| rows.enter(id()))
        .on_mouse_leave(move |_: &MouseEvent| rows.leave(id()))
        .on_press(move |press: &PressEvent| {
            if let Some(id) = id() {
                // As in any list: Shift runs a range to the row, Ctrl (Command on macOS)
                // checks or unchecks it alone, and neither opens it.
                if let RowId::Message(message) = id {
                    if press.modifiers.shift {
                        select_range_to(w, message);
                        return;
                    }
                    if holds_mod(&press.modifiers) {
                        toggle_checked(w, message);
                        return;
                    }
                }
                open(w, id);
                if press.clicks == 2 {
                    edit_selected_draft(w);
                }
            }
        })
}

fn message_row(rows: Rows, item: Memo<Option<Line>>) -> impl IntoElement {
    let w = rows.w;
    // Memoize `list_open` so changing selection does not rebuild row layouts.
    let list_open = computed(move || list_open(w));
    let row = computed(move || {
        item.with(|item| match item {
            Some(Line::Row(row)) => row.conversation().cloned(),
            _ => None,
        })
    });
    // The row's own message: what the row shows of who, what and when.
    let message = computed(move || row.with(|row| row.as_ref().map(|row| row.message.clone())));
    let id = move || message.with(|m| m.as_ref().map(|m| m.id));
    let unread = move || {
        let seen = |row: &ConversationRow| row.flags().contains(Flags::SEEN);
        row.with(|row| row.as_ref().is_some_and(|row| !seen(row)))
    };
    let weight = move || {
        if unread() {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        }
    };
    let hovered = move || {
        let id = id();
        id.is_some() && rows.hovered() == id.map(RowId::Message)
    };
    let who = move || {
        text(field(message, |m| format::sender(&m.from).to_owned()))
            .number_of_lines(1)
            .text_sm()
    };
    let subject = move || {
        text(field(message, |m| format::subject(m.subject.as_deref())))
            .number_of_lines(1)
            .text_sm()
    };
    let time = move || {
        text(field(message, move |m| {
            format::time(m.date, &clock(w)).unwrap_or_default()
        }))
        .text_xs()
        .flex_shrink_0()
        .text_color(move || theme().muted_foreground)
    };
    let avatar = move || avatar(rows, message);
    let marks = move || marks(rows, row);
    crate::mailbox::drag::source(row_box(rows, item), w, id)
        .label(move || {
            let label = |row: &ConversationRow| {
                let labels = rows.label_names(&row.message);
                i18n::text(&list::message_label(row, &labels, &clock(w)))
            };
            SharedString::from(row.with(|row| row.as_ref().map(label).unwrap_or_default()))
        })
        .child(dynamic(move || {
            if list_open.get() {
                // Narrow two-line layout when the detail pane is open, keeping the avatar aligned to the first line.
                view()
                    .flex_row()
                    .items_start()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(8.0))
                    .child(avatar().mt(px(2.0)))
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap(px(2.0))
                            .child(
                                view()
                                    .flex_row()
                                    .gap(px(8.0))
                                    .child(
                                        who()
                                            .flex_1()
                                            .font_weight(weight())
                                            .text_color(move || theme().foreground),
                                    )
                                    .child(time()),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .items_start()
                                    .gap(px(6.0))
                                    .child(
                                        // Differentiate subject from sender via muted color while keeping bold weight for unread status.
                                        subject()
                                            .number_of_lines(2)
                                            .flex_1()
                                            .font_weight(weight())
                                            .text_color(move || theme().muted_foreground),
                                    )
                                    .child(marks()),
                            ),
                    )
                    .into_element()
            } else {
                // Wide single-line layout with fixed-width sender column so subjects align vertically.
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(8.0))
                    .py(px(10.0))
                    .child(avatar())
                    .child(
                        who()
                            .w(px(192.0))
                            .flex_shrink_0()
                            .font_weight(weight())
                            .text_color(move || theme().foreground),
                    )
                    .child(
                        // Shrink subject to its text width so hover action buttons appear immediately after it.
                        subject()
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .font_weight(weight())
                            .text_color(move || theme().foreground),
                    )
                    // Show inline action buttons on hover when the detail pane is closed.
                    .child(when(hovered, move || {
                        commands::buttons(
                            w,
                            // The row's conversation, where it stands for one.
                            move || {
                                let all = |row: &ConversationRow| row.messages().cloned().collect();
                                row.with(|row| row.as_ref().map(all).unwrap_or_default())
                            },
                            Size::Row,
                        )
                    }))
                    .child(view().flex_1())
                    .child(when(hovered, move || {
                        text(field(message, list::recipients))
                            .number_of_lines(1)
                            .max_w(px(256.0))
                            .text_xs()
                            .text_color(move || theme().muted_foreground)
                    }))
                    .child(marks())
                    .child(time())
                    .into_element()
            }
        }))
}

/// Whether the platform's command modifier is held: Command on macOS, Control elsewhere
/// (nsh's `mod`).
fn holds_mod(modifiers: &Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        modifiers.cmd
    } else {
        modifiers.ctrl
    }
}

/// Returns all user label display names for `message` (used by the reading pane).
pub fn user_label_names(w: Window, message: &MessageSummary) -> Vec<String> {
    w.local::<LabelNames>()
        .with(|l| list::label_names(&l.0, message, None))
}

/// Renders trailing row badges: user label pills, attachment clip, and flag icon.
fn marks(rows: Rows, row: Memo<Option<ConversationRow>>) -> View {
    let labels = computed(move || {
        let names = |row: &ConversationRow| rows.label_names(&row.message);
        row.with(|row| row.as_ref().map(names).unwrap_or_default())
    });
    let has = move |mark: fn(&ConversationRow) -> bool| {
        move || row.with(|row| row.as_ref().is_some_and(mark))
    };
    // How many messages the row stands for, when it is a conversation's.
    let count = computed(move || row.with(|row| row.as_ref().and_then(ConversationRow::count)));
    view()
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .gap(px(6.0))
        .child(when(
            move || count.get().is_some(),
            move || {
                text(move || {
                    let label = count.get().map(|n| i18n::text(&list::count_label(n)));
                    label.unwrap_or_default()
                })
                .px(px(6.0))
                .rounded(px(4.0))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .bg(move || theme().muted)
                .text_color(move || theme().muted_foreground)
                .test_id("row-count")
            },
        ))
        .child(each(
            move || labels.with(|l| l.iter().take(ROW_LABELS).cloned().collect::<Vec<_>>()),
            |name| name.clone(),
            |name, _| {
                text(move || name.get())
                    .number_of_lines(1)
                    .max_w(px(96.0))
                    .px(px(6.0))
                    .rounded(px(4.0))
                    .text_xs()
                    .bg(move || theme().muted)
                    .text_color(move || theme().muted_foreground)
            },
        ))
        .child(
            text(
                move || match labels.with(Vec::len).saturating_sub(ROW_LABELS) {
                    0 => String::new(),
                    more => format!("+{more}"),
                },
            )
            .text_xs()
            .text_color(move || theme().muted_foreground),
        )
        .child(when(has(ConversationRow::has_attachments), || {
            icon(|| Icon::PaperClip, 12.0).text_color(move || theme().muted_foreground)
        }))
        .child(when(
            has(|row| row.flags().contains(Flags::FLAGGED)),
            || icon(|| Icon::FlagSolid, 12.0).text_color(crate::shell::theme::flag),
        ))
}

pub fn avatar_color(seed: &str) -> AdaptiveColor {
    crate::shell::theme::avatar(seed)
}

/// Builds the clickable avatar badge that displays the sender initial or a checkmark and toggles selection without opening the row.
fn avatar(rows: Rows, message: Memo<Option<MessageSummary>>) -> View {
    let w = rows.w;
    let id = move || message.with(|m| m.as_ref().map(|m| m.id));
    let checked = move || {
        let id = id();
        id.is_some_and(|id| rows.checked(id))
    };
    let seed = move || {
        message.with(|m| {
            m.as_ref()
                .and_then(|m| m.from.first())
                .map(|a| a.email.clone())
                .unwrap_or_default()
        })
    };
    view()
        .w(px(24.0))
        .h(px(24.0))
        .flex_shrink_0()
        .rounded(px(12.0))
        .items_center()
        .justify_center()
        .bg(move || {
            if checked() {
                theme().primary
            } else {
                avatar_color(&seed())
            }
        })
        .label(|| i18n::t("list.select"))
        .on_press(move |press: &PressEvent| {
            if let Some(id) = id() {
                if press.modifiers.shift {
                    select_range_to(w, id);
                } else {
                    toggle_checked(w, id);
                }
            }
        })
        .child(dynamic(move || {
            if checked() {
                icon(|| Icon::Check, 14.0)
                    .text_color(move || theme().primary_foreground)
                    .into_element()
            } else {
                text(move || {
                    message.with(|m| {
                        m.as_ref()
                            .map(|m| list::initial(format::sender(&m.from)))
                            .unwrap_or_default()
                    })
                })
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().foreground)
                .into_element()
            }
        }))
}

fn draft_row(rows: Rows, item: Memo<Option<Line>>) -> impl IntoElement {
    let w = rows.w;
    // Memoize `list_open` so changing selection does not rebuild row layouts.
    let list_open = computed(move || list_open(w));
    let draft = computed(move || match item.get() {
        Some(Line::Row(Row::Draft(d))) => Some(d),
        _ => None,
    });
    let who = move || {
        text(field(draft, |d| list::draft_recipients(d)))
            .number_of_lines(1)
            .text_sm()
    };
    let subject = move || {
        text(field(draft, |d| format::subject(Some(&d.subject))))
            .number_of_lines(1)
            .text_sm()
    };
    let time = move || {
        text(field(draft, move |d| {
            format::time(Some(d.updated_at), &clock(w)).unwrap_or_default()
        }))
        .text_xs()
        .flex_shrink_0()
        .text_color(move || theme().muted_foreground)
    };
    let clip = move || {
        when(
            move || draft.with(|d| d.as_ref().is_some_and(|d| !d.attachments.is_empty())),
            || icon(|| Icon::PaperClip, 12.0).text_color(move || theme().muted_foreground),
        )
    };
    row_box(rows, item).child(dynamic(move || {
        if list_open.get() {
            view()
                .px(px(8.0))
                .py(px(8.0))
                .gap(px(2.0))
                .child(
                    view()
                        .flex_row()
                        .gap(px(8.0))
                        .child(who().flex_1().text_color(move || theme().foreground))
                        .child(time()),
                )
                .child(
                    view()
                        .flex_row()
                        .gap(px(6.0))
                        .child(
                            subject()
                                .number_of_lines(2)
                                .flex_1()
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(clip()),
                )
                .into_element()
        } else {
            view()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .px(px(8.0))
                .py(px(10.0))
                .child(
                    who()
                        .w(px(192.0))
                        .flex_shrink_0()
                        .text_color(move || theme().foreground),
                )
                .child(subject().flex_1().text_color(move || theme().foreground))
                .child(clip())
                .child(time())
                .into_element()
        }
    }))
}

fn outbox_row(rows: Rows, item: Memo<Option<Line>>) -> impl IntoElement {
    let w = rows.w;
    let entry = computed(move || match item.get() {
        Some(Line::Row(Row::Outbox(e))) => Some(e),
        _ => None,
    });
    let severity = move || entry.with(|e| e.as_ref().and_then(|e| list::outbox_status(e).1));
    row_box(rows, item)
        .px(px(8.0))
        .py(px(8.0))
        .gap(px(2.0))
        .child(
            view()
                .flex_row()
                .gap(px(8.0))
                .child(
                    text(field(entry, |e| format::subject(Some(&e.subject))))
                        .number_of_lines(1)
                        .flex_1()
                        .text_sm()
                        .style_when(
                            move || severity().is_some(),
                            |s| s.font_weight(FontWeight::BOLD),
                        )
                        .text_color(move || theme().foreground),
                )
                .child(
                    text(field(entry, move |e| {
                        format::time(Some(e.created_at), &clock(w)).unwrap_or_default()
                    }))
                    .text_xs()
                    .text_color(move || theme().muted_foreground),
                ),
        )
        .child(
            text(field(entry, list::outbox_recipients))
                .number_of_lines(1)
                .text_xs()
                .text_color(move || theme().muted_foreground),
        )
        .child(
            view().flex_row().child(
                text(field(entry, |e| list::outbox_status(e).0))
                    .px(px(6.0))
                    .rounded(px(4.0))
                    .text_xs()
                    .bg(move || match severity() {
                        Some(Severity::Warning) => crate::shell::theme::warning_badge(),
                        Some(Severity::Danger) => crate::shell::theme::danger_badge(),
                        None => theme().muted,
                    })
                    .text_color(move || theme().foreground),
            ),
        )
}
