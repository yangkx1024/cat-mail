# Add Korean, Spanish, French, and German translations

- Date: 2026-12-31
- Type: feature

## Background

The desktop app and project website previously supported English, Simplified Chinese, Traditional Chinese, and Japanese. Users requested Korean (`ko`), Spanish (`es`), French (`fr`), and German (`de`) across both the desktop app and the website.

## Decisions

- **Consistent locale codes and autonyms**: Added `Locale::{Ko, Es, Fr, De}` (`ko` / `한국어`, `es` / `Español`, `fr` / `Français`, `de` / `Deutsch`) in `catmail-frontend` and bundled matching JSON catalogs in `catmail-gui/locales/`, following the same `nsh` translation setup and `CFBundleLocalizations` list on macOS.
- **Website localization**: Registered all four locales in `website/src/lib/locales.mjs`, translated Starlight sidebar labels in `website/astro.config.mjs`, added Korean typography fallbacks in `website/src/styles/theme.css`, and added full translations in `website/src/content/i18n/{ko,es,fr,de}.json` and `website/src/content/docs/{ko,es,fr,de}/`.
- **Screenshots in every language**: Each new locale has its own light and dark home page screenshots, taken like the existing ones: the real app against `catmail-testkit`'s fake servers, with sample mail in that language and placeholder names. A locale without screenshots still fails the website build in `AppPreview.astro`, rather than quietly showing the English ones.

## Implementation

- `crates/catmail-frontend/src/i18n.rs`: Added `Locale::{Ko, Es, Fr, De}`, tag parsing, autonyms, and unit test coverage.
- `crates/catmail-gui/locales/{ko,es,fr,de}.json` and `crates/catmail-gui/src/shell/i18n.rs`: Added and registered the four 604-key catalogs with placeholder parity against `en.json`.
- `packaging/macos/Info.plist`: Added `ko`, `es`, `fr`, and `de` to `CFBundleLocalizations`.
- `crates/catmail-gui/src/tests/settings.rs`: Extended headless language switching and launch-locale tests to cover Korean, Spanish, French, and German.
- `website/`: Added `ko`, `es`, `fr`, and `de` to `locales.mjs`, `astro.config.mjs`, `theme.css`, `AppPreview.astro`, `src/content/i18n/`, and all 17 documentation pages per locale under `src/content/docs/{ko,es,fr,de}/`.
- `website/src/assets/screenshots/preview-{ko,es,fr,de}-{light,dark}.png`: The new screenshots, used by `AppPreview.astro` and, for link previews, by `routeData.ts`.
- `AGENTS.md`, `docs/architecture/gui.md`, `docs/architecture/packaging.md`: Updated the documented list of supported app and website locales.
- Verified locally with `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`, `korsai check --baseline .korsai-baseline.json`, `npm run check` and `npm run build` in `website/` (137 pages built), and built-HTML internal link/anchor checks; full CI test runs deferred to the pull request per user request.
