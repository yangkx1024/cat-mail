//! Middle pane displaying the message list or search results, grouped by day.
//!
//! - Data fetching, paging, and selection state live in `listing.rs` (backed by
//!   `catmail_frontend::mailbox::list`).
//! - Row rendering (favicon circle, three text lines, trailing date/time, checkboxes) lives in
//!   `rows.rs`; `favicons.rs` lazy-loads sender favicons into a per-window cache.
//! - [`follow_selection`] coordinates pane transitions and scroll anchoring when opening or
//!   closing the detail pane, or reveals an off-screen row when the pane is always shown.

mod favicons;
mod rows;

use catmail_core::FlagFilter;
use catmail_frontend::composer::ComposeFrom;
use catmail_frontend::mailbox::commands::MessageCommand;
use catmail_frontend::mailbox::list::{self, Listing, RowId};
use catmail_frontend::mailbox::{self, Source};
use nsh_base::theme;
use nsh_core::element::desktop::MenuItem;
use nsh_core::element::{ElementRef, input};
use nsh_core::geometry::Percentage;
use nsh_core::prelude::*;

use crate::accounts::{self, Accounts};
use crate::buttons::{Size, icon_button};
use crate::clock;
use crate::engine::client;
use crate::form;
use crate::icons::{Icon, icon};
use crate::mailbox::commands;
use crate::mailbox::listing::{
    Checked, ListRef, Loading, SearchText, Selected, SelectedPlace, checked_messages, clear_search,
    filter, load_more, settle, toggle_checked, typed,
};
use crate::mailbox::opened;
use crate::mailbox::rules;
use crate::motion;
use crate::shell::Window;
use crate::shell::chrome;
use crate::shell::i18n;
use crate::windows::settings;

use favicons::favicon;
use rows::{ROW_MARGIN_Y, Rows, item};
pub use rows::{avatar_color, user_label_names};

/// Overrides the favicon service endpoint in tests; `None` disables favicon fetches.
#[cfg(test)]
pub(crate) fn set_favicon_endpoint(endpoint: Option<String>) {
    favicons::set_test_endpoint(endpoint);
}

/// Whether the list uses its narrow two-line column layout beside the detail pane. Updates before [`PaneOpen`] when opening, and after [`PaneOpen`] when closing ([`follow_selection`]).
#[derive(Clone, Copy, Default, PartialEq)]
struct ListOpen(bool);

/// Whether the detail pane is slid into view ([`follow_selection`]).
#[derive(Clone, Copy, Default, PartialEq)]
struct PaneOpen(bool);

/// Row most recently opened or closed, marked with [`AnchorRef`] so [`follow_selection`] can measure its position.
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Anchored(pub(super) Option<RowId>);

#[derive(Clone, Default)]
pub(super) struct AnchorRef(pub(super) Option<ElementRef>);

#[derive(Clone, Default)]
struct SearchRef(Option<ElementRef>);

pub fn focus_search(w: Window) {
    if let Some(search) = w.kept::<SearchRef>().with(|r| r.0) {
        search.focus();
    }
}

/// Returns `true` when the detail pane stays open whatever is selected (Settings › Reading).
pub fn pane_pinned(w: Window) -> bool {
    settings::always_show_reading_pane(w)
}

/// Returns `true` when the list is in narrow two-line mode beside the detail pane ([`ListOpen`])
/// or the pane is pinned open.
pub fn list_open(w: Window) -> bool {
    pane_pinned(w) || w.local::<ListOpen>().get().0
}

/// Returns `true` when the detail pane is open ([`PaneOpen`]) or pinned open.
pub fn pane_open(w: Window) -> bool {
    pane_pinned(w) || w.local::<PaneOpen>().get().0
}

/// Leading toolbar close button that clears selection, which closes the detail pane unless
/// it is always shown.
pub fn close_button(w: Window) -> View {
    icon_button(
        || Icon::XMark,
        i18n::key("common.close"),
        || true,
        Size::Bar,
        move || w.local::<Selected>().set(Selected(None)),
    )
}

/// Opens the selected draft in a composer window (triggered by Enter or double-click).
fn edit_selected_draft(w: Window) {
    if let Some(RowId::Draft(id)) = w.local::<Selected>().with_untracked(|s| s.0) {
        super::compose::open(w, ComposeFrom::Draft(id));
    }
}

/// Pre-connects searchable IMAP accounts on search focus (`MailClient::connect_for_search`) so the first query does not wait on login.
fn connect_ahead(w: Window) {
    w.spawn(async {
        if let Err(e) = client().connect_for_search(None).await {
            tracing::warn!(error = %e, "couldn't connect ahead of a search");
        }
    });
}

/// Clears the search input, restores the selected place immediately without debounce, and returns keyboard focus to the list.
fn clear_search_field(w: Window, search: ElementRef) {
    settle(w, clear_search(w), "");
    search.blur();
}

/// Binds message action shortcuts operating on checked messages, or the open message.
fn bind_command_keys(w: Window) {
    let keys = [
        ("e", MessageCommand::Archive),
        ("delete", MessageCommand::Delete),
        ("backspace", MessageCommand::Delete),
        ("mod+shift+m", MessageCommand::Move),
        ("mod+shift+u", MessageCommand::ToggleRead),
        ("mod+shift+l", MessageCommand::ToggleFlag),
    ];
    for (key, command) in keys {
        on_key(key, move |_| commands::run(w, command, opened::keyed(w)));
    }
    // Match Gmail's shortcut for editing labels.
    on_key("l", move |_| commands::edit_labels(w));
}

/// Toggles the checkbox on the selected message (matching Gmail's `x` shortcut).
fn toggle_selected(w: Window) {
    if let Some(RowId::Message(id)) = w.local::<Selected>().with_untracked(|s| s.0) {
        toggle_checked(w, id);
    }
}

pub fn list_column(w: Window) -> impl IntoElement {
    let list_ref = element_ref();
    w.kept::<ListRef>().replace(ListRef(Some(list_ref)));
    form::keys_without_dialog(w, move || {
        on_key("x", move |_| toggle_selected(w));
        on_key("enter", move |_| edit_selected_draft(w));
        bind_command_keys(w);
    });
    follow_the_calendar(w);
    follow_selection(w, list_ref);
    view().flex_1().min_w(px(0.0)).child(header(w)).child(
        list(move || w.local::<Listing>().with(Listing::len), {
            let rows = Rows::new(w);
            move |at| item(rows, at)
        })
        .content_padding_x(px(12.0))
        .keys(move || w.local::<Listing>().with(Listing::keys))
        .on_load_more(move || load_more(w))
        .empty(
            view()
                .flex_1()
                .items_center()
                .justify_center()
                .p(px(24.0))
                .child(
                    text(move || {
                        // Keep the empty placeholder blank while the initial fetch is loading.
                        if w.local::<Loading>().get().0 {
                            String::new()
                        } else {
                            i18n::text(
                                &w.local::<Listing>()
                                    .with(|l| list::empty_text(l.source(), l.filter())),
                            )
                        }
                    })
                    .text_sm()
                    .text_color(move || theme().muted_foreground),
                ),
        )
        .estimated_item_size(px(72.0))
        .element_ref(&list_ref)
        .test_id("list")
        .flex_1(),
    )
}

/// Minimum clearance (in points) from the viewport bottom before [`follow_selection`] anchors a row by its bottom edge instead of its top.
const ROOM_TO_GROW: f32 = 40.0;

/// Coordinates list layout and detail-pane transitions while anchoring the opened or closed
/// row's screen position across the row-height change.
///
/// When opening, the list switches to its narrow layout and scrolls the anchored row back
/// into place in a single layout commit (with row animations suppressed via `motion.rs`), then
/// opens [`PaneOpen`] on the next frame so the detail pane slides into the cleared space.
/// When closing, [`PaneOpen`] slides out first and the list widens only after the transition
/// finishes so widening rows do not slide underneath the closing pane.
///
/// Row animations stay disabled during the list resize because nsh only offsets layout
/// animations for its own internal scrolls, not explicit `scroll_to_index` calls: animating
/// rows alongside `scroll_to_index` causes the anchored row to jump or drift (especially on
/// macOS where native animated scrolling runs on a separate curve).
///
/// Before resizing, [`AnchorRef`] measures the row's current viewport position: rows keep
/// their top edge, except rows within [`ROOM_TO_GROW`] of the bottom, which anchor their
/// bottom edge so two-line expansion grows upward. Partially clipped rows scroll into view,
/// and unmounted rows (far down the list) center in the viewport.
///
/// A pinned pane ([`pane_pinned`]) has no transition: the open state only keeps up with the
/// selection, for when the pane is let go, and a row selected out of view is scrolled to
/// ([`reveal`]).
fn follow_selection(w: Window, list: ElementRef) {
    let anchor = element_ref();
    w.kept::<AnchorRef>().replace(AnchorRef(Some(anchor)));
    let last_selected = stored(None::<RowId>);
    // Generation counter so a newer open/close toggle supersedes an in-flight transition.
    let toggles = stored(0_u64);
    let follow = move |selected: Option<RowId>, pinned: bool| {
        let before = last_selected.replace(selected);
        let open = selected.is_some();
        if pinned {
            // Cancel any transition that started before the setting changed, and keep the
            // local flags in step so turning the setting off later matches this selection.
            toggles.replace(toggles.get().wrapping_add(1));
            motion::still_rows(w, false);
            if w.local::<ListOpen>().get_untracked().0 != open {
                w.local::<ListOpen>().set(ListOpen(open));
            }
            if w.local::<PaneOpen>().get_untracked().0 != open {
                w.local::<PaneOpen>().set(PaneOpen(open));
            }
            if selected != before
                && let Some(row) = selected
            {
                reveal(w, list, anchor, row);
            }
            return;
        }
        if open == before.is_some() {
            return;
        }
        // Pick the newly opened row, or the previously selected row when closing.
        let Some(row) = selected.or(before) else {
            return;
        };
        let toggle = toggles.get().wrapping_add(1);
        toggles.replace(toggle);
        let current = move || toggles.get() == toggle;
        // Suppress row animations until the layout commit that resizes the list finishes.
        motion::still_rows(w, true);
        w.local::<Anchored>().set(Anchored(Some(row)));
        // Spawn on the window rather than effect scope so rapid re-selections (double-click,
        // double Escape) do not cancel the task mid-transition; `current()` handles reverse toggles.
        w.spawn(async move {
            if open {
                // Wait one frame so the newly attached `AnchorRef` marker renders and lays out.
                next_frame().await;
            } else {
                // Slide the detail pane out first while the list keeps its narrow column width.
                w.local::<PaneOpen>().set(PaneOpen(false));
                motion::glide_over().await;
            }
            let span = row_span(anchor, list).await;
            if !current() {
                return;
            }
            let ix = w.local::<Listing>().with_untracked(|l| l.line_of(row));
            w.local::<ListOpen>().set(ListOpen(open));
            let place = ix.and_then(|ix| {
                let (position, offset) = match span {
                    Some(RowSpan {
                        top,
                        bottom,
                        viewport,
                    }) => {
                        // Keep the top edge fixed unless near the bottom, where anchoring the bottom
                        // edge lets a two-line row (+34 pt) grow upward in view.
                        if bottom + ROOM_TO_GROW <= viewport {
                            (0.0, top.max(0.0))
                        } else {
                            (1.0, (bottom - viewport).min(0.0))
                        }
                    }
                    // If the row is unmounted (e.g., opened from a notification), center it when opening;
                    // when closing, leave scroll position untouched.
                    _ if open => (0.5, 0.0),
                    _ => return None,
                };
                Some((ix as u32, position, offset))
            });
            if let Some((ix, position, offset)) = place {
                list.scroll_to_index(ix, Percentage(position), px(offset), false);
            }
            // Re-enable row animations after the list-resize commit completes.
            next_frame().await;
            if !current() {
                return;
            }
            motion::still_rows(w, false);
            if open {
                // Slide the detail pane in beside the now-narrow list.
                w.local::<PaneOpen>().set(PaneOpen(true));
            }
        });
    };
    effect(move || {
        let selected = w.local::<Selected>().with(|s| s.0);
        let pinned = pane_pinned(w);
        // `follow` reacts to what was read above in steps of its own (a transition, a
        // scroll): none of what it writes is a value that follows the selection.
        untracked(|| follow(selected, pinned));
    });
}

/// Where the anchored row's cell lies in the list's viewport, in points from the viewport's top.
struct RowSpan {
    top: f32,
    bottom: f32,
    /// The viewport's height.
    viewport: f32,
}

/// Measures the row marked with `anchor` against `list`; `None` when the row isn't mounted.
async fn row_span(anchor: ElementRef, list: ElementRef) -> Option<RowSpan> {
    // Issue both measurements together so both read from the same layout pass.
    let (at, of) = (anchor.measure(), list.measure());
    let (at, of) = (at.await?, of.await?);
    // Measure the outer cell bounds including vertical row margins (`rows::row_box`).
    let top = at.page.y.0 - ROW_MARGIN_Y - of.page.y.0;
    Some(RowSpan {
        top,
        bottom: top + at.frame.size.height.0 + 2.0 * ROW_MARGIN_Y,
        viewport: of.frame.size.height.0,
    })
}

/// Scrolls the newly selected `row` to the middle of the list when none of it is in view, as
/// with a notification's message far down the list. A row in view stays where it is.
fn reveal(w: Window, list: ElementRef, anchor: ElementRef, row: RowId) {
    w.local::<Anchored>().set(Anchored(Some(row)));
    w.spawn(async move {
        // Wait one frame so the newly attached `AnchorRef` marker renders and lays out.
        next_frame().await;
        let in_view = row_span(anchor, list)
            .await
            .is_some_and(|span| span.bottom > 0.0 && span.top < span.viewport);
        if in_view || w.local::<Selected>().with_untracked(|s| s.0) != Some(row) {
            return;
        }
        // Looked up only now: a list read again meanwhile (mail arriving with the
        // notification that opened this one) has the row on another line.
        if let Some(ix) = w.local::<Listing>().with_untracked(|l| l.line_of(row)) {
            list.scroll_to_index(ix as u32, Percentage(0.5), px(0.0), false);
        }
    });
}

/// Regroups list items by day whenever the local timezone or calendar date changes.
fn follow_the_calendar(w: Window) {
    effect(move || {
        let calendar = clock::calendar(w);
        // A new day, or another time zone: the list is grouped again, once, for it.
        untracked(|| {
            if !w.local::<Listing>().with(|l| l.grouped_by(&calendar)) {
                w.local::<Listing>().update(|l| l.regroup(&calendar));
            }
        });
    });
}

fn sync_button(w: Window) -> impl IntoElement {
    // Derive a boolean memo so account refreshes do not restart the spinner animation.
    let syncing = computed(move || accounts::syncing(w));
    crate::buttons::busy_icon_button(
        || Icon::ArrowPath,
        move || {
            i18n::t(if syncing.get() {
                "list.syncing"
            } else {
                "list.sync_now"
            })
            .to_owned()
        },
        move || accounts::has_accounts(w),
        move || syncing.get(),
        Size::Bar,
        move || accounts::sync(w),
    )
}

fn header(w: Window) -> impl IntoElement {
    let title = computed(move || {
        let source = w.local::<Listing>().with(|l| l.source().cloned());
        let place = w.local::<SelectedPlace>().with(|p| p.0.clone());
        w.local::<Accounts>().with(|a| {
            let accounts = a.list();
            (
                mailbox::list_title(source.as_ref(), place.as_ref(), accounts),
                mailbox::list_note(source.as_ref(), place.as_ref(), accounts),
            )
        })
    });
    let lists_messages = move || {
        w.local::<Listing>()
            .with(|l| l.source().is_some_and(Source::lists_messages))
    };
    let search = element_ref();
    w.kept::<SearchRef>().replace(SearchRef(Some(search)));
    view()
        .px(px(12.0))
        .pb(px(8.0))
        .gap(px(4.0))
        .child(
            // Match the adjacent toolbar height and serve as the window drag area on macOS.
            chrome::move_row()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(sync_button(w))
                .child(search_field(w, search)),
        )
        .child(
            // Reserve fixed bar height so swapping the note for bulk-command buttons does not shift rows, aligned with the sync icon and day headers.
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .h(px(Size::Bar.box_size()))
                .pl(px(8.0))
                .pr(px(4.0))
                .child(when(lists_messages, move || check_all(w)))
                .child(
                    text(move || title.with(|t| i18n::text(&t.0)))
                        .number_of_lines(1)
                        .flex_shrink(1.0)
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                )
                .child(dynamic(move || {
                    // Replace the count/status note with bulk action buttons when rows are checked.
                    if has_checked(w) {
                        commands::buttons(w, move || checked_messages(w), Size::Bar).into_element()
                    } else {
                        text(move || {
                            title.with(|t| t.1.as_ref().map(i18n::text).unwrap_or_default())
                        })
                        .text_xs()
                        .text_color(move || theme().muted_foreground)
                        .into_element()
                    }
                })),
        )
}

/// Builds the pill-shaped search input matching the adjacent Compose button.
fn search_field(w: Window, search: ElementRef) -> impl IntoElement {
    view()
        .flex_1()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .h(px(36.0))
        .px(px(12.0))
        .rounded(px(18.0))
        .border_1()
        .border_color(move || theme().input)
        .child(icon(|| Icon::MagnifyingGlass, 16.0).text_color(move || theme().muted_foreground))
        .child(
            input()
                .value(move || w.local::<SearchText>().with(|t| t.0.clone()))
                .label(|| i18n::t("list.search"))
                .placeholder(|| i18n::t("list.search"))
                .auto_correct(false)
                .on_change(move |text: &str| typed(w, text.to_owned()))
                .on_focus(move || connect_ahead(w))
                .element_ref(&search)
                .flex_1()
                .text_sm()
                .text_color(move || theme().foreground),
        )
        // Show the clear button only when the search input is non-empty (matching AppKit).
        .child(when(
            move || w.local::<SearchText>().with(|t| !t.0.is_empty()),
            move || {
                view()
                    .flex_shrink_0()
                    .mr(px(-4.0))
                    .p(px(2.0))
                    .rounded(px(10.0))
                    .text_color(move || theme().muted_foreground)
                    .hover(|s| s.text_color(move || theme().foreground))
                    .label(|| i18n::t("list.clear_search"))
                    .on_press(move || clear_search_field(w, search))
                    .child(icon(|| Icon::XCircleSolid, 16.0))
            },
        ))
}

fn has_checked(w: Window) -> bool {
    w.local::<Checked>().with(|c| !c.0.is_empty())
}

/// Builds the select-all checkbox and the flag-filter menu beside it.
fn check_all(w: Window) -> impl IntoElement {
    let counts = computed(move || {
        let listed = w.local::<Listing>().with(|l| l.messages().count());
        let checked = w.local::<Checked>().with(|c| c.0.len());
        (listed, checked)
    });
    let all = move || counts.with(|&(listed, checked)| checked > 0 && checked == listed);
    let shown = computed(move || w.local::<Listing>().with(Listing::filter));
    let filtered = move || shown.get() != FlagFilter::All;
    view()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .child(
            view()
                .w(px(16.0))
                .h(px(16.0))
                .flex_shrink_0()
                .rounded(px(4.0))
                .border_1()
                .items_center()
                .justify_center()
                .border_color(move || {
                    if all() {
                        theme().primary
                    } else {
                        theme().input
                    }
                })
                .bg(move || {
                    if all() {
                        theme().primary
                    } else {
                        AdaptiveColor::TRANSPARENT
                    }
                })
                .label(|| i18n::t("list.select_all"))
                .on_press(move || {
                    if all() {
                        w.local::<Checked>().set(Checked::default());
                    } else {
                        // Select all currently loaded messages matching the active filter.
                        let listed = w
                            .local::<Listing>()
                            .with_untracked(|l| l.messages().map(|m| m.id).collect());
                        w.local::<Checked>().set(Checked(listed));
                    }
                })
                .child(when(all, || {
                    icon(|| Icon::Check, 12.0).text_color(move || theme().primary_foreground)
                })),
        )
        .child(
            // Funnel button: filled with an active filter label when filtering.
            view()
                .flex_row()
                .items_center()
                .flex_shrink_0()
                .gap(px(4.0))
                .h(px(24.0))
                .px(px(4.0))
                .rounded(px(6.0))
                .hover(|s| s.bg(move || theme().accent))
                .label(|| i18n::t("list.filter"))
                .tooltip(crate::buttons::tooltip(|| i18n::t("list.filter")))
                .on_press(move || {
                    let current = shown.get_untracked();
                    let filters = list::FILTERS.into_iter().map(|which| {
                        MenuItem::new(i18n::text_now(&list::filter_label(which)))
                            .checked(which == current)
                            .on_select(move || {
                                if which != current {
                                    filter(w, which);
                                }
                            })
                    });
                    // Offer to turn an active search query into an incoming mail rule.
                    let searching = w
                        .local::<Listing>()
                        .with_untracked(|l| matches!(l.source(), Some(Source::Search(_))));
                    let rule = [
                        MenuItem::separator(),
                        MenuItem::new(i18n::t_now("list.rule_from_search"))
                            .on_select(move || rules::from_search(w)),
                    ];
                    let items = filters
                        .chain(rule.into_iter().filter(|_| searching))
                        .collect();
                    w.open_menu(items);
                })
                .child(
                    icon(
                        move || {
                            if filtered() {
                                Icon::FunnelSolid
                            } else {
                                Icon::Funnel
                            }
                        },
                        15.0,
                    )
                    .text_color(move || {
                        if filtered() {
                            theme().primary
                        } else {
                            theme().muted_foreground
                        }
                    }),
                )
                .child(when(filtered, move || {
                    text(move || i18n::text(&list::filter_label(shown.get())))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().primary)
                })),
        )
}
