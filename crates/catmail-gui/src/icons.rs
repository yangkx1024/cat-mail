//! Application icons from Heroicons (`assets/heroicons`, MIT), a custom 12-spoke spinner,
//! and provider logos (`assets/brands`). Monochromatic icons use `currentColor` to inherit
//! the surrounding text color; brand logos preserve their native colors.

use catmail_core::FolderRole;
use catmail_frontend::mailbox::folders::FolderIcon;
use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

macro_rules! hero {
    ($file:literal) => {
        hero!("outline", $file)
    };
    ($style:literal, $file:literal) => {
        include_str!(concat!("../assets/heroicons/", $style, "/", $file, ".svg"))
    };
}

/// Named icon assets rendered across the application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Folder(FolderIcon),
    /// Filled folder variant used for selected rows ([`Icon::solid`]).
    FolderSolid(FolderIcon),
    ArchiveBox,
    ArrowDownTray,
    ArrowLeft,
    ArrowPath,
    ArrowTopRightOnSquare,
    ArrowUturnLeft,
    ArrowUturnLeftDouble,
    ArrowUturnRight,
    /// The handle of a row that is dragged into place.
    Bars2,
    Bold,
    Bookmark,
    BookmarkSolid,
    Check,
    ChevronDown,
    ChevronRight,
    ClipboardDocument,
    Cog6Tooth,
    Cog6ToothSolid,
    ComputerDesktop,
    Document,
    DocumentText,
    Envelope,
    EnvelopeOpen,
    EnvelopeOpenSolid,
    ExclamationTriangle,
    Flag,
    /// Filled flag variant used to mark flagged messages.
    FlagSolid,
    FolderArrowRight,
    Funnel,
    /// Filled funnel variant shown when a list filter is active.
    FunnelSolid,
    /// Google "G" mark on the sign-in button.
    Google,
    InformationCircle,
    InformationCircleSolid,
    Italic,
    Key,
    Link,
    ListBullet,
    MagnifyingGlass,
    /// Microsoft four-square mark on the sign-in button.
    Microsoft,
    Moon,
    NumberedList,
    PaperAirplane,
    PaperClip,
    PencilSquare,
    Photo,
    Plus,
    Sparkles,
    SparklesSolid,
    /// Custom 12-spoke progress spinner matching macOS AppKit's style.
    Spinner,
    Star,
    /// Filled star variant used to mark the default address.
    StarSolid,
    Sun,
    Swatch,
    SwatchSolid,
    Tag,
    Trash,
    Underline,
    UserCircle,
    UserCircleSolid,
    XCircle,
    /// Filled clear button inside search fields.
    XCircleSolid,
    XMark,
}

/// Maps a [`FolderIcon`] in `style` (`"outline"` or `"solid"`) to its bundled SVG markup.
macro_rules! folder_icon {
    ($icon:expr, $style:literal) => {
        match $icon {
            FolderIcon::Role(role) => match role {
                FolderRole::Inbox => hero!($style, "inbox"),
                FolderRole::Sent => hero!($style, "paper-airplane"),
                FolderRole::Archive => hero!($style, "archive-box"),
                FolderRole::All => hero!($style, "envelope"),
                FolderRole::Important => hero!($style, "star"),
                FolderRole::Flagged => hero!($style, "flag"),
                FolderRole::Junk => hero!($style, "no-symbol"),
                FolderRole::Trash => hero!($style, "trash"),
                FolderRole::Drafts => hero!($style, "document-text"),
            },
            FolderIcon::Label => hero!($style, "tag"),
            FolderIcon::Folder => hero!($style, "folder"),
            FolderIcon::Outbox => hero!($style, "arrow-up-tray"),
            FolderIcon::Pinned => hero!($style, "bookmark"),
            FolderIcon::Smart => hero!($style, "funnel"),
        }
    };
}

impl From<FolderIcon> for Icon {
    fn from(icon: FolderIcon) -> Self {
        Icon::Folder(icon)
    }
}

impl Icon {
    /// Icon used for blocked senders and blocking actions (matches the Junk folder).
    pub const BLOCKED: Icon = Icon::Folder(FolderIcon::Role(FolderRole::Junk));

    /// Returns the filled variant for selected rows, or `self` if none exists.
    pub fn solid(self) -> Self {
        match self {
            Icon::Folder(icon) => Icon::FolderSolid(icon),
            Icon::Cog6Tooth => Icon::Cog6ToothSolid,
            Icon::EnvelopeOpen => Icon::EnvelopeOpenSolid,
            Icon::Flag => Icon::FlagSolid,
            Icon::Bookmark => Icon::BookmarkSolid,
            Icon::Funnel => Icon::FunnelSolid,
            Icon::InformationCircle => Icon::InformationCircleSolid,
            Icon::Sparkles => Icon::SparklesSolid,
            Icon::Star => Icon::StarSolid,
            Icon::Swatch => Icon::SwatchSolid,
            Icon::UserCircle => Icon::UserCircleSolid,
            other => other,
        }
    }

    fn markup(self) -> &'static str {
        match self {
            Icon::Folder(icon) => folder_icon!(icon, "outline"),
            Icon::FolderSolid(icon) => folder_icon!(icon, "solid"),
            Icon::ArchiveBox => hero!("archive-box"),
            Icon::ArrowDownTray => hero!("arrow-down-tray"),
            Icon::ArrowLeft => hero!("arrow-left"),
            Icon::ArrowPath => hero!("arrow-path"),
            Icon::ArrowTopRightOnSquare => hero!("arrow-top-right-on-square"),
            Icon::ArrowUturnLeft => hero!("arrow-uturn-left"),
            Icon::ArrowUturnLeftDouble => hero!("arrow-uturn-left-double"),
            Icon::ArrowUturnRight => hero!("arrow-uturn-right"),
            Icon::Bars2 => hero!("bars-2"),
            Icon::Bold => hero!("bold"),
            Icon::Bookmark => hero!("bookmark"),
            Icon::BookmarkSolid => hero!("solid", "bookmark"),
            Icon::Check => hero!("check"),
            Icon::ChevronDown => hero!("chevron-down"),
            Icon::ChevronRight => hero!("chevron-right"),
            Icon::ClipboardDocument => hero!("clipboard-document"),
            Icon::Cog6Tooth => hero!("cog-6-tooth"),
            Icon::Cog6ToothSolid => hero!("solid", "cog-6-tooth"),
            Icon::ComputerDesktop => hero!("computer-desktop"),
            Icon::Document => hero!("document"),
            Icon::DocumentText => hero!("document-text"),
            Icon::Envelope => hero!("envelope"),
            Icon::EnvelopeOpen => hero!("envelope-open"),
            Icon::EnvelopeOpenSolid => hero!("solid", "envelope-open"),
            Icon::ExclamationTriangle => hero!("exclamation-triangle"),
            Icon::Flag => hero!("flag"),
            Icon::FlagSolid => hero!("solid", "flag"),
            Icon::FolderArrowRight => hero!("folder-arrow-right"),
            Icon::Funnel => hero!("funnel"),
            Icon::FunnelSolid => hero!("solid", "funnel"),
            Icon::Google => include_str!("../assets/brands/google.svg"),
            Icon::InformationCircle => hero!("information-circle"),
            Icon::InformationCircleSolid => hero!("solid", "information-circle"),
            Icon::Italic => hero!("italic"),
            Icon::Key => hero!("key"),
            Icon::Link => hero!("link"),
            Icon::ListBullet => hero!("list-bullet"),
            Icon::MagnifyingGlass => hero!("magnifying-glass"),
            Icon::Microsoft => include_str!("../assets/brands/microsoft.svg"),
            Icon::Moon => hero!("moon"),
            Icon::NumberedList => hero!("numbered-list"),
            Icon::PaperAirplane => hero!("paper-airplane"),
            Icon::PaperClip => hero!("paper-clip"),
            Icon::PencilSquare => hero!("pencil-square"),
            Icon::Photo => hero!("photo"),
            Icon::Plus => hero!("plus"),
            Icon::Sparkles => hero!("sparkles"),
            Icon::SparklesSolid => hero!("solid", "sparkles"),
            Icon::Spinner => include_str!("../assets/spinner.svg"),
            Icon::Star => hero!("star"),
            Icon::StarSolid => hero!("solid", "star"),
            Icon::Sun => hero!("sun"),
            Icon::Swatch => hero!("swatch"),
            Icon::SwatchSolid => hero!("solid", "swatch"),
            Icon::Tag => hero!("tag"),
            Icon::Trash => hero!("trash"),
            Icon::Underline => hero!("underline"),
            Icon::UserCircle => hero!("user-circle"),
            Icon::UserCircleSolid => hero!("solid", "user-circle"),
            Icon::XCircle => hero!("x-circle"),
            Icon::XCircleSolid => hero!("solid", "x-circle"),
            Icon::XMark => hero!("x-mark"),
        }
    }

    pub fn src(self) -> ImageSrc {
        ImageSrc::svg_markup(self.markup())
    }
}

/// Renders the reactive `icon` at `size` points square.
pub fn icon(icon: impl Fn() -> Icon + 'static, size: f32) -> Svg {
    svg(move || icon().src()).w(px(size)).h(px(size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selected_row_has_its_icon_filled() {
        use FolderRole::*;
        let roles = [
            Inbox, Sent, Archive, All, Important, Flagged, Junk, Trash, Drafts,
        ];
        let others = [
            FolderIcon::Label,
            FolderIcon::Folder,
            FolderIcon::Outbox,
            FolderIcon::Pinned,
            FolderIcon::Smart,
        ];
        let folders = roles.map(FolderIcon::Role).into_iter().chain(others);
        let settings = [
            Icon::Cog6Tooth,
            Icon::Swatch,
            Icon::UserCircle,
            Icon::EnvelopeOpen,
        ];
        for icon in folders.map(Icon::from).chain(settings) {
            assert_ne!(icon.solid().markup(), icon.markup(), "{icon:?}");
        }
        assert_eq!(Icon::XMark.solid(), Icon::XMark);
    }
}
