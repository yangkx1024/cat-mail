//! Settings › About section: app identity, build version and commit, links, and copyright.

use catmail_frontend::system::APP_ICON;
use nsh_base::theme;
use nsh_core::element::{ImageSrc, open_url};
use nsh_core::prelude::*;

use crate::buttons::labelled_button;
use crate::icons::Icon;
use crate::shell;
use crate::shell::i18n;
use crate::shell::theme::SelectableText as _;

use super::section_title;

/// Project homepage URL from `Cargo.toml`.
const HOMEPAGE: &str = env!("CARGO_PKG_HOMEPAGE");
/// Source repository URL from `Cargo.toml`.
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
/// Static copyright notice matching `LICENSE-MIT` and `Cargo.toml` authors.
const COPYRIGHT: &str = concat!("Copyright © 2026 ", env!("CARGO_PKG_AUTHORS"));

/// Renders a button that opens `url` in the browser, stripping the `https://` prefix from its label.
fn link_button(url: &'static str) -> impl IntoElement {
    let shown = url.strip_prefix("https://").unwrap_or(url);
    labelled_button(
        Icon::ArrowTopRightOnSquare,
        shown.to_owned(),
        true,
        || true,
        move || drop(open_url(url)),
    )
}

pub fn about() -> impl IntoElement {
    // Include the build commit hash when available so bug reports identify the exact build.
    let version = move || {
        let version = &env!("CARGO_PKG_VERSION");
        match catmail_core::commit() {
            Some(commit) => i18n::tf(
                "settings.about.version_commit",
                &[("version", version), ("commit", &commit)],
            ),
            None => i18n::tf("settings.about.version", &[("version", version)]),
        }
    };
    view()
        .gap(px(16.0))
        .child(section_title(i18n::key("settings.nav.about")))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(16.0))
                .child(
                    svg(|| ImageSrc::svg_markup(APP_ICON))
                        .w(px(64.0))
                        .h(px(64.0))
                        .flex_shrink_0(),
                )
                .child(
                    view()
                        .flex_1()
                        .gap(px(2.0))
                        .child(
                            text(shell::APP_NAME)
                                .text_lg()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().foreground),
                        )
                        .child(
                            text(version)
                                .text_sm()
                                .selectable_text()
                                .text_color(move || theme().muted_foreground),
                        ),
                ),
        )
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap(px(8.0))
                .child(link_button(HOMEPAGE))
                .child(link_button(REPOSITORY)),
        )
        .child(
            text(COPYRIGHT)
                .text_xs()
                .text_color(move || theme().muted_foreground),
        )
}
