//! Three-pane horizontal mailbox layout:
//! - Left: resizable sidebar (`sidebar`)
//! - Middle: message list (`list`), expanding to fill available width when no item is open
//! - Right: detail pane for messages (`reader`), drafts (`draft`), or outbox entries (`outbox`)

use catmail_frontend::mailbox::list::RowId;
use nsh_base::{HandleEdge, resize_handle, theme};
use nsh_core::prelude::*;

use super::{draft, outbox, reader};
use crate::mailbox::list;
use crate::mailbox::listing::Selected;
use crate::mailbox::picker::picker;
use crate::mailbox::sidebar;
use crate::motion;
use crate::shell::Window;

#[derive(Clone, Copy, PartialEq)]
enum Pane {
    Reader,
    Draft,
    Outbox,
}

/// User-adjusted sidebar and list widths persisted for the lifetime of the window.
#[derive(Clone, Copy, PartialEq)]
struct PaneWidths {
    sidebar: f32,
    list: f32,
}

impl Default for PaneWidths {
    fn default() -> Self {
        Self {
            sidebar: 240.0,
            list: 368.0,
        }
    }
}

/// Allowed width bounds in points: sidebar 192–384 pt (12–24 rem), list 256–640 pt (16–40 rem).
const SIDEBAR_WIDTHS: (f32, f32) = (192.0, 384.0);
const LIST_WIDTHS: (f32, f32) = (256.0, 640.0);

/// Builds a trailing-edge resize handle that updates `field` within `range`, anchoring each drag to the initial width so interrupted drags stay clean.
fn edge_handle(
    w: Window,
    field: fn(&mut PaneWidths) -> &mut f32,
    range: (f32, f32),
) -> impl IntoElement {
    let widths = w.local::<PaneWidths>();
    let from = stored(0.0_f32);
    resize_handle()
        .edge(HandleEdge::Trailing)
        // Show a pill grip on hover that lengthens and darkens while actively dragged.
        .thumb_class(
            "h-5 w-[3px] rounded-full bg-muted-foreground opacity-0 \
             group-hover:opacity-35 group-active:h-11 group-active:opacity-90 transition",
        )
        .on_drag_start(move || {
            from.replace(*field(&mut widths.get_untracked()));
        })
        .on_drag_move(move |by: &Points| {
            let mut next = widths.get();
            *field(&mut next) = (from.get() + by.0).clamp(range.0, range.1);
            // `set` ignores equal values so clamping at a bound avoids extra restyles.
            widths.set(next);
        })
}

pub fn panes(w: Window) -> impl IntoElement {
    // Track only the active pane variant so switching between messages does not rebuild the pane.
    let pane = computed(move || {
        w.local::<Selected>().with(|s| {
            s.0.map(|row| match row {
                RowId::Message(_) => Pane::Reader,
                RowId::Draft(_) => Pane::Draft,
                RowId::Outbox(_) => Pane::Outbox,
            })
        })
    });
    // `list::follow_selection` sequences these: opening shrinks the list before sliding the pane
    // in; closing slides the pane out before widening the list.
    let open = move || list::pane_open(w);
    let list_open = move || list::list_open(w);
    // Retain the most recent pane variant so its content remains visible while sliding out.
    let last = stored(None::<Pane>);
    let shown = computed(move || match pane.get() {
        Some(now) => {
            last.replace(Some(now));
            Some(now)
        }
        None => last.get(),
    });
    let widths = w.local::<PaneWidths>();
    // Split into separate memos so dragging one divider does not restyle the other pane.
    let sidebar_width = computed(move || widths.with(|w| w.sidebar));
    let list_width = computed(move || widths.with(|w| w.list));
    let sidebar_width = move || sidebar_width.get();
    let list_width = move || list_width.get();
    // Freeze the detail pane's last open width while closed so resizing the window or sidebar does
    // not force hidden WebView relayouts; `None` until first opened.
    let frozen = signal(None::<f32>);
    let measure = move |frame: &Bounds<Points>| {
        if untracked(open) && frozen.get_untracked() != Some(frame.size.width.0) {
            frozen.set(Some(frame.size.width.0));
        }
    };
    // Total container width used to position the closed detail pane just off the right edge.
    let total = signal(None::<f32>);
    let measure_total = move |frame: &Bounds<Points>| total.set(Some(frame.size.width.0));
    let opened_left = move || sidebar_width() + list_width();
    // Compute the off-screen `(left, width)` geometry when the detail pane is closed.
    // Keeping the pane at its frozen width and sliding its `left` offset just past the
    // trailing edge avoids resizing the WebView during open/close animations. Before the
    // container is first measured, returns `None` so it falls back to open placement.
    let placement = computed(move || {
        if open() {
            return None;
        }
        total.get().map(|total| {
            let width = frozen
                .get()
                .unwrap_or_else(|| (total - opened_left()).max(0.0));
            (total, width)
        })
    });
    let right_pane = move |pane: View| {
        pane.absolute()
            .top(px(0.0))
            .bottom(px(0.0))
            .style_with(move |s| match placement.get() {
                Some((left, width)) => s.left(px(left)).w(px(width)),
                None => s.left(px(opened_left())).right(px(0.0)),
            })
            .accessibility_elements_hidden(move || !open())
    };
    motion::glide_when(open);
    view()
        .flex_1()
        .flex_row()
        .on_layout(measure_total)
        // Keep the reader mounted (and off-screen when closed) so its WebKit process stays warm
        // (~100 MB and a noticeable startup cost). Positioning it off-screen with a real size
        // instead of hiding or collapsing it avoids black frames on reveal and lets WebKit load
        // pages immediately. Mounted first so the other panes and sidebar draw above it.
        .child(right_pane(reader::reader(w)).on_layout(measure))
        // Draft and outbox detail panes, stacked above the reader.
        .child(
            right_pane(view().bg(move || theme().background).child(dynamic(
                move || match shown.get() {
                    Some(Pane::Draft) => draft::pane(w).into_element(),
                    Some(Pane::Outbox) => outbox::pane(w).into_element(),
                    Some(Pane::Reader) | None => view().into_element(),
                },
            )))
            .style_when(
                move || !matches!(shown.get(), Some(Pane::Draft | Pane::Outbox)),
                |s| s.hidden(),
            ),
        )
        .child(
            view()
                .relative()
                .w(move || px(sidebar_width()))
                .flex_shrink_0()
                .border_r_1()
                .border_color(move || theme().border)
                .child(sidebar::sidebar(w))
                .child(edge_handle(w, |w| &mut w.sidebar, SIDEBAR_WIDTHS)),
        )
        // Expand the list to fill remaining width when closed; use `list_width` when open.
        .child(
            view()
                .relative()
                .flex_row()
                .w(move || {
                    if list_open() {
                        px(list_width()).into()
                    } else {
                        Length::Auto
                    }
                })
                .flex_grow(move || if list_open() { 0.0_f32 } else { 1.0 })
                .flex_shrink_0()
                .bg(move || theme().background)
                .style_when(list_open, |s| {
                    s.border_r_1().border_color(move || theme().border)
                })
                .child(list::list_column(w))
                .child(when(list_open, move || {
                    edge_handle(w, |w| &mut w.list, LIST_WIDTHS)
                })),
        )
        .child(picker(w))
}
