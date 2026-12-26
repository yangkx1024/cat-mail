# Message rows with favicons, previews, and short dates

- Date: 2026-12-22
- Type: feature

## Background

Message rows had only two lines (sender/time and subject), hid the start of the body, and did not distinguish senders visually. Each row should become a three-line layout with a sender avatar/favicon, subject, body preview, and a trailing date/time column, with a configurable preview line count in Settings › Reading.

## Decisions

- Reuse `MessageSummary.snippet` for the preview (populated from RFC 8970 `PREVIEW` during sync or from downloaded bodies) instead of parsing or downloading mail in the GUI.
- Store the preview line count in `Settings::preview_lines` (`u8`, default `DEFAULT_PREVIEW_LINES = 1`, clamped to `PREVIEW_LINES = [1, 2, 3]`); Settings › Reading shows a three-segment control matching the Appearance control.
- Format row dates via `Calendar::list_date`: `Today` for today, otherwise day plus short month, with the year when it differs. Add short month keys in all four locale catalogs; keep the time from `format::time` below the date.
- Load favicons lazily through the engine's remote image cache (`MailClient::fetch_remote_images`) from `mailbox/list/favicons.rs`. `list::address_domain` extracts a plain lowercase ASCII hostname (stripping `www.`, rejecting local names, non-ASCII, and paths). The normal build requests `https://icons.duckduckgo.com/ip3/<domain>.ico`, with a test endpoint override. Results, including missing/failed `None`, are remembered per window per domain so failures are not retried on every render. Decode with `image` (`ico`/`png`), scale images above 128 px to 64 px, and keep the initial circle while loading or when no icon exists. The avatar remains the checkbox target.

## Implementation

- `crates/catmail-frontend/src/settings/mod.rs`: `PREVIEW_LINES`, `DEFAULT_PREVIEW_LINES`, `Settings::preview_lines`, `preview_line_count`, and clamping tests.
- `crates/catmail-frontend/src/format.rs`: `Calendar::list_date` and short-month keys with time-zone/year tests.
- `crates/catmail-frontend/src/mailbox/list/mod.rs`: `address_domain`/`sender_domain` and sender-domain tests.
- Locale catalogs: `format.day_short*`, `month.short.*`, `settings.reading.preview_lines*`.
- `crates/catmail-gui/src/windows/settings/reading.rs`: preview line selector.
- `crates/catmail-gui/src/mailbox/list/{mod,rows,favicons}.rs`: avatar circle, sender/subject/preview lines, trailing date/time, lazy favicon cache; `estimated_item_size` raised to 72 pt; `rows.rs` and `favicons.rs` tests plus headless GUI tests cover favicon caching, fallback initials, preview height changes, and date placement.
- `crates/catmail-gui/Cargo.toml` enables `image` with `png` (and the workspace `ico` feature). Docs updated in `docs/architecture/gui.md`.
