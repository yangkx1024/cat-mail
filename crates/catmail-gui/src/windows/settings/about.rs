//! Settings › About: the app's icon and name, the version running and the commit it was
//! built from, the website and the repository, and the copyright.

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

/// The project's website, as `Cargo.toml` names it.
const HOMEPAGE: &str = env!("CARGO_PKG_HOMEPAGE");
/// Where the source is, as `Cargo.toml` names it.
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
/// The year `LICENSE-MIT` names, and the authors `Cargo.toml` names. The same in every
/// language, as a copyright line usually is.
const COPYRIGHT: &str = concat!("Copyright © 2026 ", env!("CARGO_PKG_AUTHORS"));

/// A button that opens `url`, labelled with it without its scheme; as wide as what it says.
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
    // The version, with the commit when the build knows it: what a bug report names.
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
