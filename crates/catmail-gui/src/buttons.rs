//! Shared buttons, tooltips, separators, and sidebar menu items used across panes and
//! windows.

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::icons::{Icon, icon};
use crate::shell::i18n::{self, Label};

/// Button dimensions for toolbars and list rows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Size {
    Bar,
    Row,
}

impl Size {
    pub fn box_size(self) -> f32 {
        match self {
            Size::Bar => 30.0,
            Size::Row => 24.0,
        }
    }

    fn icon_size(self) -> f32 {
        match self {
            Size::Bar => 18.0,
            Size::Row => 15.0,
        }
    }
}

pub fn separator(size: Size) -> View {
    view()
        .w(px(1.0))
        .h(px(size.box_size() - 12.0))
        .mx(px(4.0))
        .bg(move || theme().border)
}

/// Creates an icon button that calls `press` and shows `name` as its tooltip and
/// accessibility label. Disabled buttons appear dimmed and ignore clicks.
pub fn icon_button(
    which: impl Fn() -> Icon + 'static,
    name: impl Label,
    enabled: impl Fn() -> bool + Copy + 'static,
    size: Size,
    press: impl Fn() + 'static,
) -> View {
    button_box(name.into_label(), enabled, enabled, size, press)
        .child(icon(which, size.icon_size()).text_color(move || theme().foreground))
}

/// Creates an [`icon_button`] with a chevron that rotates downward while `open` is true, and
/// tells screen readers whether it is expanded.
pub fn fold_button(
    open: impl Fn() -> bool + Copy + 'static,
    name: impl Label,
    size: Size,
    press: impl Fn() + 'static,
) -> View {
    button_box(name.into_label(), || true, || true, size, press)
        .accessibility_state(move || AccessibilityState {
            expanded: Some(open()),
            ..AccessibilityState::default()
        })
        .child(
            crate::motion::chevron(open, size.icon_size()).text_color(move || theme().foreground),
        )
}

/// Names a [`fold_button`] that collapses or expands `name`.
pub fn fold_label(open: bool, name: &str) -> String {
    let key = if open {
        "common.collapse"
    } else {
        "common.expand"
    };
    i18n::tf(key, &[("name", &name)])
}

/// Creates an [`icon_button`] that replaces its icon with a spinner while `busy` is true.
/// The button ignores clicks while busy without dimming, because the spinner shows why.
pub fn busy_icon_button(
    which: impl Fn() -> Icon + Copy + 'static,
    name: impl Label,
    enabled: impl Fn() -> bool + Copy + 'static,
    busy: impl Fn() -> bool + Copy + 'static,
    size: Size,
    press: impl Fn() + 'static,
) -> View {
    let active = move || enabled() && !busy();
    button_box(name.into_label(), active, enabled, size, press).child(busy_glyph(
        which,
        busy,
        size.icon_size(),
    ))
}

/// Renders `which` at `size` points, or a smaller spinner while `busy` is true.
/// Rebuilds only when `busy` changes, not when other reactive dependencies change.
fn busy_glyph(
    which: impl Fn() -> Icon + Copy + 'static,
    busy: impl Fn() -> bool + Copy + 'static,
    size: f32,
) -> AnyElement {
    let busy = computed(busy);
    dynamic(move || {
        if busy.get() {
            spinner(size - 2.0)
                .text_color(move || theme().muted_foreground)
                .into_element()
        } else {
            icon(which, size)
                .text_color(move || theme().foreground)
                .into_element()
        }
    })
    .into_element()
}

/// Builds an icon button container that calls `press` when `active` and dims when `lit` is
/// false.
fn button_box(
    name: impl Fn() -> String + Clone + 'static,
    active: impl Fn() -> bool + Copy + 'static,
    lit: impl Fn() -> bool + 'static,
    size: Size,
    press: impl Fn() + 'static,
) -> View {
    view()
        .w(px(size.box_size()))
        .h(px(size.box_size()))
        .flex_shrink_0()
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .opacity(move || if lit() { 1.0_f32 } else { 0.4 })
        .hover(move |s| {
            s.bg(move || {
                if active() {
                    theme().accent
                } else {
                    AdaptiveColor::TRANSPARENT
                }
            })
        })
        .label(name.clone())
        .on_press(move || {
            if untracked(active) {
                press();
            }
        })
        .tooltip(tooltip(name))
}

/// Renders a 12-spoke spinner (`size` points square) that steps one spoke at a time like
/// AppKit's progress indicator.
pub fn spinner(size: f32) -> Svg {
    const SPOKES: u32 = 12;
    const TURN_MS: f32 = 1000.0;
    let angle = animated_value(0.0);
    let steps = Easing::Steps(SPOKES, StepPosition::JumpEnd);
    let turning = Animation::timing(&angle, 360.0, Timing::new(TURN_MS, steps)).looped(None);
    // The looped animation stops automatically when the spinner element is dropped.
    let _ = turning.start();
    icon(|| Icon::Spinner, size).bind_rotate(&angle)
}

/// Renders a spinner next to a status message (such as "Loading message…").
pub fn busy_note(note: impl Label) -> View {
    view()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(spinner(16.0).text_color(move || theme().muted_foreground))
        .child(
            // Flex items don't shrink by default: without this a long note runs past its
            // container instead of wrapping.
            text(note.into_label())
                .flex_shrink(1.0)
                .text_sm()
                .text_color(move || theme().muted_foreground),
        )
}

/// Renders a narrow button showing `which` that opens a menu via `open`: a dropdown
/// chevron next to an action button for its alternate actions, the handle of a row that
/// is dragged into place for what else is done to the row.
pub fn menu_button(which: Icon, name: impl Label, size: Size, open: impl Fn() + 'static) -> View {
    let name = name.into_label();
    view()
        .w(px(size.box_size() / 2.0))
        .h(px(size.box_size()))
        .flex_shrink_0()
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .hover(|s| s.bg(move || theme().accent))
        .label(name.clone())
        .on_press(open)
        .tooltip(tooltip(name))
        .child(
            icon(move || which, size.icon_size() * 2.0 / 3.0)
                .text_color(move || theme().muted_foreground),
        )
}

/// Renders the Edit button of a draft's toolbar.
pub fn edit_button(
    enabled: impl Fn() -> bool + Copy + 'static,
    press: impl Fn() + 'static,
) -> View {
    primary_button(
        Icon::PencilSquare,
        i18n::key("common.edit"),
        i18n::key("common.edit"),
        enabled,
        press,
    )
}

/// Renders a filled pill button with an icon and label for a view's primary action (such
/// as Compose, Send, or Edit).
pub fn primary_button(
    which: Icon,
    label: impl Label,
    hint: impl Label,
    enabled: impl Fn() -> bool + Copy + 'static,
    press: impl Fn() + 'static,
) -> View {
    let label = label.into_label();
    view()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .gap(px(8.0))
        .h(px(34.0))
        .px(px(18.0))
        .rounded(px(17.0))
        .bg(move || theme().primary)
        .opacity(move || if enabled() { 1.0_f32 } else { 0.5 })
        .label(label.clone())
        .on_press(move || {
            if untracked(enabled) {
                press();
            }
        })
        .tooltip(tooltip(hint.into_label()))
        .child(icon(move || which, 16.0).text_color(move || theme().primary_foreground))
        .child(
            text(label)
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().primary_foreground),
        )
}

/// Renders a text button, outlined when `outlined` is true and borderless otherwise.
pub fn text_button(label: impl Label, outlined: bool, press: impl Fn() + 'static) -> View {
    let label = label.into_label();
    view()
        .flex_row()
        .items_center()
        .h(px(32.0))
        .px(px(14.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(move || {
            if outlined {
                theme().border
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .hover(|s| s.bg(move || theme().accent))
        .label(label.clone())
        .on_press(press)
        .child(
            text(label)
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().foreground),
        )
}

pub fn tooltip(text_: impl Fn() -> String + 'static) -> AnyElement {
    view()
        .max_w(px(320.0))
        .px(px(8.0))
        .py(px(4.0))
        .rounded(px(6.0))
        .bg(move || theme().popover)
        .border_1()
        .border_color(move || theme().border)
        .child(
            text(text_)
                .text_xs()
                .text_color(move || theme().popover_foreground),
        )
        .into_element()
}

pub fn labelled_button(
    glyph: Icon,
    label: impl Label,
    outlined: bool,
    enabled: impl Fn() -> bool + Copy + 'static,
    press: impl Fn() + 'static,
) -> impl IntoElement {
    let label = label.into_label();
    labelled_box(label.clone(), outlined, enabled, enabled, press)
        .child(icon(move || glyph, 15.0).text_color(move || theme().foreground))
        .child(label_text(label))
}

/// Renders a [`labelled_button`] whose icon and label update dynamically, showing a spinner
/// while `busy` is true without dimming the button.
pub fn busy_labelled_button(
    glyph: impl Fn() -> Icon + Copy + 'static,
    label: impl Label,
    busy: impl Fn() -> bool + Copy + 'static,
    press: impl Fn() + 'static,
) -> View {
    let label = label.into_label();
    labelled_box(label.clone(), true, move || !busy(), || true, press)
        .child(busy_glyph(glyph, busy, 15.0))
        .child(label_text(label))
}

/// Builds the container for a labelled button that calls `press` when `active` and dims
/// when `lit` is false.
fn labelled_box(
    label: impl Fn() -> String + 'static,
    outlined: bool,
    active: impl Fn() -> bool + Copy + 'static,
    lit: impl Fn() -> bool + 'static,
    press: impl Fn() + 'static,
) -> View {
    view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .h(px(30.0))
        .px(px(12.0))
        .rounded(px(15.0))
        .border_1()
        .border_color(move || {
            if outlined {
                theme().border
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .hover(move |s| {
            s.bg(move || {
                if active() {
                    theme().accent
                } else {
                    AdaptiveColor::TRANSPARENT
                }
            })
        })
        .opacity(move || if lit() { 1.0_f32 } else { 0.5 })
        .label(label)
        .on_press(move || {
            if untracked(active) {
                press();
            }
        })
}

fn label_text(label: impl Fn() -> String + 'static) -> Text {
    text(label)
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || theme().foreground)
}

/// Renders a sidebar menu row (used in the mailbox and settings sidebars). When `selected`
/// is true, the icon switches to its filled variant and both icon and label use the primary
/// accent color.
pub fn menu_item(
    which: impl Fn() -> Icon + 'static,
    label: impl IntoReactive<SharedString>,
    selected: impl Fn() -> bool + Copy + 'static,
) -> View {
    view()
        .h(px(28.0))
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .px(px(8.0))
        .rounded(px(6.0))
        .bg(menu_item_background(selected, false))
        .hover(move |s| s.bg(menu_item_background(selected, true)))
        // Match the label's text size.
        .child(
            icon(
                move || if selected() { which().solid() } else { which() },
                14.0,
            )
            .text_color(row_color(selected)),
        )
        .child(
            text(label)
                .number_of_lines(1)
                .flex_1()
                .text_sm()
                .text_color(row_color(selected)),
        )
}

/// Returns the background color closure for a sidebar menu item, applying hover styling when
/// `hovered` is true.
pub fn menu_item_background(
    selected: impl Fn() -> bool + 'static,
    hovered: bool,
) -> impl Fn() -> AdaptiveColor + 'static {
    move || {
        if selected() {
            theme().sidebar_accent
        } else if hovered {
            theme().sidebar_accent.opacity(0.8)
        } else {
            AdaptiveColor::TRANSPARENT
        }
    }
}

fn row_color(selected: impl Fn() -> bool + 'static) -> impl Fn() -> AdaptiveColor + 'static {
    move || {
        if selected() {
            theme().primary
        } else {
            theme().sidebar_foreground
        }
    }
}
