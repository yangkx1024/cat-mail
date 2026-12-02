//! The tray icon's model: its menu, and what it looks like for a count ([`Panel::look`]): a
//! template nsh paints in the panel's color, on macOS the menu bar's with the count beside
//! it, elsewhere with the count cut out of a badge on it ([`badged`]), as Windows' and
//! most Linux panels show no text beside an icon. nsh shows it. See
//! docs/architecture/background.md.

pub mod badged;

use std::borrow::Cow;

use crate::i18n::Text;

/// The template the tray shows, which a badge goes on.
pub const MENU_BAR_ICON: &str = include_str!("../../../assets/app-icon/catmail-menu-bar.svg");

/// What the tray is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    /// macOS's menu bar: text shows beside a status item's icon, and clicking it opens its
    /// menu.
    MenuBar,
    /// Windows' notification area, Linux panels: an icon alone (only some Linux panels
    /// show text beside it), which a click opens the app from.
    Tray,
}

/// This system's.
pub const PANEL: Panel = if cfg!(target_os = "macos") {
    Panel::MenuBar
} else {
    Panel::Tray
};

/// The tray for a count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    /// An SVG, a template.
    pub icon: Cow<'static, str>,
    /// Beside the icon.
    pub title: Option<String>,
    /// Shown when the pointer rests on the icon.
    pub tool_tip: Text,
}

impl Panel {
    /// How the tray shows `unread` messages. In the menu bar the count is beside the icon;
    /// in a tray it is on it, and the tool tip names the app, which an icon alone doesn't.
    /// No title there: a Linux panel that shows one (GNOME's AppIndicator extension) would
    /// show the count twice.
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

    /// Whether clicking the icon opens the main window, rather than the menu.
    pub fn click_opens(self) -> bool {
        self == Panel::Tray
    }
}

/// What the tray asks the app for. Clicking the icon is `Open` where that doesn't open
/// the menu.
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

/// The menu, top to bottom; `None` is a separator.
pub const MENU: [Option<Command>; 5] = [
    Some(Command::Open),
    Some(Command::Compose),
    Some(Command::Sync),
    None,
    Some(Command::Quit),
];

/// The count as shown, beside the icon or on it.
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
