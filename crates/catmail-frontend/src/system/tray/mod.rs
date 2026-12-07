//! Tray icon model, appearance, and context menu ([`Panel::look`]).
//!
//! - On macOS, uses the menu bar template SVG with the unread count rendered beside it as a title.
//! - On Linux and Windows, embeds the unread count inside an SVG badge ([`badged`]) because
//!   most trays ignore titles; see `docs/architecture/background.md`.

pub mod badged;

use std::borrow::Cow;

use crate::i18n::Text;

/// Monochrome template SVG used for the tray icon and badge base.
pub const MENU_BAR_ICON: &str = include_str!("../../../assets/app-icon/catmail-menu-bar.svg");

/// Host desktop environment surface displaying the tray item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    /// macOS menu bar: displays the unread count beside the icon and opens the menu on click.
    MenuBar,
    /// Windows notification area or Linux panel: embeds the count on the icon and opens the app on click.
    Tray,
}

/// Tray surface type for the current operating system.
pub const PANEL: Panel = if cfg!(target_os = "macos") {
    Panel::MenuBar
} else {
    Panel::Tray
};

/// Visual properties for the tray icon at a given unread count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    /// Monochrome template SVG source.
    pub icon: Cow<'static, str>,
    /// Text displayed beside the icon on macOS.
    pub title: Option<String>,
    /// Tooltip text shown on pointer hover.
    pub tool_tip: Text,
}

impl Panel {
    /// Builds the tray [`Look`] for `unread` messages.
    /// Menu bar panels show the count beside the icon; tray panels embed it in the SVG and
    /// omit `title` so Linux indicators (such as GNOME AppIndicator) do not render the count twice.
    pub fn look(self, app_name: &str, unread: u32) -> Look {
        let count = match unread {
            0 => Text::key("tray.no_unread"),
            1 => Text::key("tray.one_unread"),
            n => Text::key("tray.many_unread").arg("count", n),
        };
        match self {
            Panel::MenuBar => Look {
                icon: Cow::Borrowed(MENU_BAR_ICON),
                title: badge(unread),
                tool_tip: count,
            },
            Panel::Tray => Look {
                icon: badged::svg(MENU_BAR_ICON, unread),
                title: None,
                tool_tip: Text::key("tray.tool_tip")
                    .arg("app", app_name)
                    .arg("count", count),
            },
        }
    }

    /// Returns `true` when clicking the icon opens the main window instead of the menu.
    pub fn click_opens(self) -> bool {
        self == Panel::Tray
    }
}

/// Actions triggered from the tray menu (or by clicking the icon when [`Panel::click_opens`] is `true`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Open,
    Compose,
    Sync,
    Quit,
}

impl Command {
    pub fn label(self) -> Text {
        Text::key(match self {
            Command::Open => "tray.open",
            Command::Compose => "tray.new_message",
            Command::Sync => "tray.sync_now",
            Command::Quit => "tray.quit",
        })
    }
}

/// Tray menu items from top to bottom; `None` inserts a separator.
pub const MENU: [Option<Command>; 5] = [
    Some(Command::Open),
    Some(Command::Compose),
    Some(Command::Sync),
    None,
    Some(Command::Quit),
];

/// Formats the unread count badge string (`"1"`–`"99"`, or `"99+"` above 99), returning `None` for zero.
pub fn badge(unread: u32) -> Option<String> {
    match unread {
        0 => None,
        1..=99 => Some(unread.to_string()),
        _ => Some("99+".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_has_each_command_once() {
        let commands: Vec<_> = MENU.into_iter().flatten().collect();
        let all = [
            Command::Open,
            Command::Compose,
            Command::Sync,
            Command::Quit,
        ];
        assert_eq!(commands, all);
    }

    #[test]
    fn the_badge_counts_up_to_99() {
        assert_eq!(badge(0), None);
        assert_eq!(badge(7).as_deref(), Some("7"));
        assert_eq!(badge(99).as_deref(), Some("99"));
        assert_eq!(badge(100).as_deref(), Some("99+"));
    }

    #[test]
    fn the_count_is_beside_the_icon_in_the_menu_bar() {
        let look = Panel::MenuBar.look("catmail", 7);
        assert_eq!(look.icon, MENU_BAR_ICON);
        assert_eq!(look.title.as_deref(), Some("7"));
        assert_eq!(
            look.tool_tip,
            Text::key("tray.many_unread").arg("count", 7u32)
        );
        assert_eq!(Panel::MenuBar.look("catmail", 0).title, None);
        assert!(!Panel::MenuBar.click_opens());
    }

    #[test]
    fn the_count_is_on_the_icon_in_a_tray() {
        let look = Panel::Tray.look("catmail", 1);
        assert!(look.icon.contains(MENU_BAR_ICON) && look.icon.contains("badge-digits"));
        assert_eq!(look.title, None);
        assert_eq!(
            look.tool_tip,
            Text::key("tray.tool_tip")
                .arg("app", "catmail")
                .arg("count", Text::key("tray.one_unread"))
        );
        assert_eq!(Panel::Tray.look("catmail", 0).icon, MENU_BAR_ICON);
        assert!(Panel::Tray.click_opens());
    }
}
