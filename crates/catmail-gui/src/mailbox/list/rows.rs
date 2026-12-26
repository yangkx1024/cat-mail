//! Virtual list cell rendering for day headings, message rows, draft rows, and outbox rows.

use std::rc::Rc;

use catmail_core::{Flags, FolderRole, MessageId, MessageSummary, UnifiedFolder};
use catmail_frontend::format;
use catmail_frontend::mailbox::list::{self, Line, Listing, ROW_LABELS, Row, RowId, Severity};
use catmail_frontend::mailbox::{Place, Source};
use nsh_base::theme;
use nsh_core::ResizeMode;
use nsh_core::prelude::*;

use crate::buttons::Size;
use crate::clock::{self, clock};
use crate::icons::{Icon, icon};
use crate::mailbox::commands;
use crate::shell::i18n;

use super::{AnchorRef, Anchored, edit_selected_draft, list_open};
use crate::mailbox::listing::{Checked, LabelNames, Selected, ShownIn, open, toggle_checked};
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

    /// Whether the list shows recipients instead of senders on its first row line: true
    /// for Sent and Drafts (including unified Sent and Gmail's Sent label), false for
    /// every other folder and search.
    fn shows_recipients(self) -> bool {
        let source = self.listing.with(|l| l.source().cloned());
        match source {
            Some(Source::Place(Place::Drafts(_))) => true,
            Some(Source::Place(Place::Unified(UnifiedFolder::Role(FolderRole::Sent)))) => true,
            Some(Source::Place(Place::Folder(id))) => {
                crate::accounts::with_accounts(self.w, |accounts| {
                    accounts.iter().any(|entry| {
                        entry
                            .folders
                            .get(id)
                            .is_some_and(|folder| folder.role == Some(FolderRole::Sent))
                    })
                })
            }
            _ => false,
        }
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
        self.checked.with(|c| c.0.contains(&id))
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
            Some(Line::Row(Row::Message(_))) => 1,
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
        .test_id("row-box")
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
    let message = computed(move || match item.get() {
        Some(Line::Row(Row::Message(m))) => Some(m),
        _ => None,
    });
    let id = move || message.with(|m| m.as_ref().map(|m| m.id));
    let unread = move || {
        let seen = |m: &MessageSummary| list::row_flags(m).contains(Flags::SEEN);
        message.with(|m| m.as_ref().is_some_and(|m| !seen(m)))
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
    let recipients = computed(move || rows.shows_recipients());
    let who = move || {
        let recipients = recipients.get();
        let line = message.with(|m| match m.as_ref() {
            Some(m) if recipients => i18n::text(&list::message_recipients(m)),
            Some(m) => format::sender(&m.from).to_owned(),
            None => String::new(),
        });
        text(line).number_of_lines(1).text_sm()
    };
    let subject = move || text(field(message, |m| format::subject(m.subject.as_deref()))).text_sm();
    let date = move || {
        text(move || {
            message.with(|m| {
                m.as_ref()
                    .and_then(|m| clock::calendar(w).list_date(m.date))
                    .map(|date| i18n::text(&date))
                    .unwrap_or_default()
            })
        })
        .test_id("row-date")
        .text_xs()
        .flex_shrink_0()
        .text_color(move || theme().muted_foreground)
    };
    let time = move || {
        text(field(message, move |m| {
            format::time(m.date, &clock(w)).unwrap_or_default()
        }))
        .test_id("row-time")
        .text_xs()
        .flex_shrink_0()
        .text_color(move || theme().muted_foreground)
    };
    let preview_lines = move || {
        w.local::<crate::windows::settings::Prefs>()
            .with(|prefs| u32::from(prefs.0.preview_line_count()))
    };
    let snippet = move || {
        text(field(message, |m| m.snippet.clone().unwrap_or_default()))
            .test_id("snippet")
            .number_of_lines(preview_lines())
            .text_sm()
            .text_color(move || theme().muted_foreground)
    };
    let avatar = move || avatar(rows, message);
    let marks = move || marks(rows, message);
    crate::mailbox::drag::source(row_box(rows, item).relative(), w, id)
        .label(move || {
            SharedString::from(message.with(|m| {
                m.as_ref()
                    .map(|m| {
                        i18n::text(&list::message_label(
                            m,
                            &rows.label_names(m),
                            &clock(w),
                            rows.shows_recipients(),
                        ))
                    })
                    .unwrap_or_default()
            }))
        })
        .child(when(unread, unread_mark))
        .child(dynamic(move || {
            if list_open.get() {
                // Narrow two-line layout when the detail pane is open: the avatar sits
                // beside three wrapped lines, with the date/time column on the right.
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
                                who()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .font_weight(weight())
                                    .text_color(move || theme().foreground),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .items_start()
                                    .gap(px(6.0))
                                    .child(
                                        // Differentiate subject from the first line via muted
                                        // color while keeping bold weight for unread status.
                                        subject()
                                            .number_of_lines(1)
                                            .flex_1()
                                            .font_weight(weight())
                                            .text_color(move || theme().muted_foreground),
                                    )
                                    .child(marks()),
                            )
                            .child(snippet()),
                    )
                    .child(
                        view()
                            .flex_shrink_0()
                            .items_end()
                            .gap(px(2.0))
                            .pt(px(1.0))
                            .child(date())
                            .child(time()),
                    )
                    .into_element()
            } else {
                // Wide layout when the detail pane is closed: the sender/recipient gets a
                // fixed left column, the subject keeps hover actions beside it, and the
                // date/time column stays on the right.
                view()
                    .flex_row()
                    .items_start()
                    .gap(px(12.0))
                    .px(px(8.0))
                    .py(px(8.0))
                    .child(avatar().mt(px(2.0)))
                    .child(
                        who()
                            .w(px(192.0))
                            .flex_shrink_0()
                            .font_weight(weight())
                            .text_color(move || theme().foreground),
                    )
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap(px(2.0))
                            .child(
                                view()
                                    .flex_row()
                                    .items_start()
                                    .gap(px(6.0))
                                    .child(
                                        // Shrink subject to its text width so hover action
                                        // buttons appear immediately after it.
                                        subject()
                                            .number_of_lines(1)
                                            .flex_shrink(1.0)
                                            .min_w(px(0.0))
                                            .font_weight(weight())
                                            .text_color(move || theme().muted_foreground),
                                    )
                                    .child(when(hovered, move || {
                                        commands::buttons(
                                            w,
                                            move || {
                                                message.with(|m| {
                                                    m.as_ref()
                                                        .map(list::stood_for)
                                                        .unwrap_or_default()
                                                })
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
                                    .child(marks()),
                            )
                            .child(snippet()),
                    )
                    .child(
                        view()
                            .flex_shrink_0()
                            .items_end()
                            .gap(px(2.0))
                            .pt(px(1.0))
                            .child(date())
                            .child(time()),
                    )
                    .into_element()
            }
        }))
}

/// The accent-blue stripe marking an unread message row: half the row height, aligned to
/// the left edge and the top of the first line's text (the content row's 8 pt top padding).
fn unread_mark() -> impl IntoElement {
    view()
        .absolute()
        .left(px(0.0))
        .top(px(8.0))
        .h(DefiniteLength::Fraction(Percentage(0.5)))
        .w(px(3.0))
        .rounded(px(1.5))
        .bg(move || theme().primary)
        .test_id("unread-mark")
}

/// Returns all user label display names for `message` (used by the reading pane).
pub fn user_label_names(w: Window, message: &MessageSummary) -> Vec<String> {
    w.local::<LabelNames>()
        .with(|l| list::label_names(&l.0, message, None))
}

/// Renders trailing row badges: user label pills, attachment clip, and flag icon.
fn marks(rows: Rows, message: Memo<Option<MessageSummary>>) -> View {
    let labels = computed(move || {
        message.with(|m| m.as_ref().map(|m| rows.label_names(m)).unwrap_or_default())
    });
    let has = move |flag: fn(&MessageSummary) -> bool| {
        move || message.with(|m| m.as_ref().is_some_and(flag))
    };
    // How many messages the row stands for, when it is a conversation's.
    let count = computed(move || message.with(|m| m.as_ref().and_then(list::row_count)));
    view()
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .gap(px(6.0))
        .child(when(
            move || count.get().is_some(),
            move || {
                text(move || count.get().map(|n| n.to_string()).unwrap_or_default())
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
        .child(when(has(|m| m.whole().any(|m| m.has_attachments)), || {
            icon(|| Icon::PaperClip, 12.0).text_color(move || theme().muted_foreground)
        }))
        .child(when(
            has(|m| list::row_flags(m).contains(Flags::FLAGGED)),
            || icon(|| Icon::FlagSolid, 12.0).text_color(crate::shell::theme::flag),
        ))
}

pub fn avatar_color(seed: &str) -> AdaptiveColor {
    crate::shell::theme::avatar(seed)
}

/// Returns the address whose avatar represents `message` in row context: the first
/// recipient in Sent/Drafts rows, otherwise the sender.
fn avatar_person(
    rows: Rows,
    message: Memo<Option<MessageSummary>>,
) -> impl Fn() -> Option<catmail_core::Address> + Copy + 'static {
    move || {
        let recipients = rows.shows_recipients();
        message.with(|m| {
            m.as_ref().and_then(|m| {
                if recipients {
                    m.to.first().or_else(|| m.cc.first()).cloned()
                } else {
                    m.from.first().cloned()
                }
            })
        })
    }
}

/// Builds the clickable avatar circle that shows the sender's (or in Sent/Drafts the
/// recipient's) favicon, initial, or a checkmark, and toggles selection without opening
/// the row.
fn avatar(rows: Rows, message: Memo<Option<MessageSummary>>) -> View {
    let w = rows.w;
    let id = move || message.with(|m| m.as_ref().map(|m| m.id));
    let checked = move || {
        let id = id();
        id.is_some_and(|id| rows.checked(id))
    };
    let person = avatar_person(rows, message);
    let seed = move || person().map(|a| a.email).unwrap_or_default();
    let favicon = move || {
        person()
            .and_then(|address| list::address_domain(&address))
            .and_then(|domain| super::favicon(w, &domain))
    };
    view()
        .w(px(24.0))
        .h(px(24.0))
        .flex_shrink_0()
        .rounded(px(12.0))
        .overflow_hidden()
        .items_center()
        .justify_center()
        .bg(move || {
            if checked() {
                theme().primary
            } else if favicon().is_some() {
                theme().muted
            } else {
                avatar_color(&seed())
            }
        })
        .label(|| i18n::t("list.select"))
        .on_press(move || {
            if let Some(id) = id() {
                toggle_checked(w, id);
            }
        })
        .child(dynamic(move || {
            if checked() {
                icon(|| Icon::Check, 14.0)
                    .text_color(move || theme().primary_foreground)
                    .into_element()
            } else if let Some(src) = favicon() {
                image(src)
                    .test_id("row-favicon")
                    .w(px(24.0))
                    .h(px(24.0))
                    .rounded(px(12.0))
                    .object_fit(ResizeMode::Cover)
                    .into_element()
            } else {
                text(move || {
                    person()
                        .map(|address| {
                            list::initial(address.name.as_deref().unwrap_or(&address.email))
                        })
                        .unwrap_or_default()
                })
                .test_id("row-initial")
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
    let avatar = move || draft_avatar(rows, draft);
    row_box(rows, item).child(dynamic(move || {
        if list_open.get() {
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
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    who()
                                        .flex_1()
                                        .min_w(px(0.0))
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
                                    subject()
                                        .number_of_lines(2)
                                        .flex_1()
                                        .text_color(move || theme().muted_foreground),
                                )
                                .child(clip()),
                        ),
                )
                .into_element()
        } else {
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
                        .text_color(move || theme().foreground),
                )
                .child(subject().flex_1().text_color(move || theme().foreground))
                .child(clip())
                .child(time())
                .into_element()
        }
    }))
}

/// Non-interactive avatar circle for a local draft's first recipient.
fn draft_avatar(rows: Rows, draft: Memo<Option<Rc<catmail_core::DraftSummary>>>) -> View {
    let w = rows.w;
    let person = move || draft.with(|d| d.as_ref().and_then(|d| d.recipients().next().cloned()));
    let seed = move || person().map(|a| a.email).unwrap_or_default();
    let favicon = move || {
        person()
            .and_then(|address| list::address_domain(&address))
            .and_then(|domain| super::favicon(w, &domain))
    };
    view()
        .w(px(24.0))
        .h(px(24.0))
        .flex_shrink_0()
        .rounded(px(12.0))
        .overflow_hidden()
        .items_center()
        .justify_center()
        .bg(move || {
            if favicon().is_some() {
                theme().muted
            } else {
                avatar_color(&seed())
            }
        })
        .child(dynamic(move || {
            if let Some(src) = favicon() {
                image(src)
                    .test_id("row-favicon")
                    .w(px(24.0))
                    .h(px(24.0))
                    .rounded(px(12.0))
                    .object_fit(ResizeMode::Cover)
                    .into_element()
            } else {
                text(move || {
                    person()
                        .map(|address| {
                            list::initial(address.name.as_deref().unwrap_or(&address.email))
                        })
                        .unwrap_or_default()
                })
                .test_id("row-initial")
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().foreground)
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
