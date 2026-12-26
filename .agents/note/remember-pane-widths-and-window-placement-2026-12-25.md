# Remember pane widths and main-window placement

- Date: 2026-12-25
- Type: feature

## Background

The pane drag handles reset to their defaults when the main window reopens, and the main window does not return to where the user left it. This was extracted from #520 after review: the pane-width persistence worked, and window placement should be checked against nsh's `Window::restore_bounds` instead of keeping custom placement types and window watchers.

## Decisions

- Persist only `panes.sidebar` and `panes.list` in `settings.json` through `catmail_frontend::settings::layout::PaneWidths`, with `serde(default)` so older or partial files fall back to the defaults. Keep frontend geometry independent of nsh.
- Validate widths at use with `clamped`: clamp finite values to the existing drag ranges (sidebar 192–384 pt, list 256–640 pt), and fall back to defaults for non-finite values from a hand-edited file.
- Keep the per-window reactive width signal for smooth drags; write to settings in `on_drag_end` only when the dragged widths differ, and initialize a new window from the saved widths. The collapsible reading-pane transitions, row shapes, and anchor logic are unchanged.
- Use nsh's `Window::restore_bounds(true)` on the main window instead of storing placement in `settings.json`, calling `set_placement`, and registering `on_bounds_change` / `on_mode_change` watchers. nsh keeps the placement under the window id in its app storage, fits it to the current displays when reopening, and avoids root-scope watcher accumulation across main-window reopenings.

## Implementation

- `crates/catmail-frontend/src/settings/layout.rs`: `PaneWidths` constants, clamping, and unit tests.
- `crates/catmail-frontend/src/settings/mod.rs`: add the `panes` setting and cover defaults, round-trip, and partial invalid fields.
- `crates/catmail-gui/src/mailbox/panes.rs`: initialize widths from settings, persist on drag end, and add stable test markers for the handle bands and pane columns.
- `crates/catmail-gui/src/shell/app.rs`: enable `Window::restore_bounds` on the main window.
- `crates/catmail-gui/src/tests/layout.rs`: headless tests for dragging and restoring pane widths across a main-window reopen, and for keeping main-window placement across reopen.
- `docs/architecture/gui.md` and `crates/catmail-gui/ROADMAP.md` describe where pane widths live and that nsh keeps the main-window placement.
