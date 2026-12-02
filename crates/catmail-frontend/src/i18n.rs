//! The languages the desktop app is shown in, and the text it shows, as data.
//!
//! The text itself belongs to the GUI, which translates it: this crate says what to show
//! as a [`Text`], a translation key and its arguments, and never which language it is in.
//! The user's choice of language ([`Language`]) is a setting, stored here with the others.

use catmail_core::{FolderRole, ForwardField};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// Something to show the user, in whatever language the GUI shows: a translation key with
/// the values of its `%{name}` placeholders, text that is shown as it is (a subject, a
/// name, a server's error), or a list of these, which the language separates
/// (`list.separator`: `, ` or `、`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Text {
    Plain(String),
    Key(&'static str, Vec<(&'static str, Text)>),
    List(Vec<Text>),
}

impl Text {
    /// The translation of `key`; add its arguments with [`Text::arg`].
    pub const fn key(key: &'static str) -> Text {
        Text::Key(key, Vec::new())
    }

    /// This text with `value` for its placeholder `%{name}`.
    #[must_use]
    pub fn arg(mut self, name: &'static str, value: impl Into<Text>) -> Text {
        if let Text::Key(_, args) = &mut self {
            args.push((name, value.into()));
        }
        self
    }

    /// `items` in a list, as the language separates them: `Ann, Bob` or `Ann、Bob`.
    pub fn list<T: Into<Text>>(items: impl IntoIterator<Item = T>) -> Text {
        Text::List(items.into_iter().map(Into::into).collect())
    }

    /// The translation key, or `None` for plain text or a list.
    pub fn key_of(&self) -> Option<&'static str> {
        match self {
            Text::Key(key, _) => Some(key),
            Text::Plain(_) | Text::List(_) => None,
        }
    }

    /// Whether it shows nothing: no text, or an empty list.
    pub fn is_empty(&self) -> bool {
        match self {
            Text::Plain(plain) => plain.is_empty(),
            Text::List(items) => items.iter().all(Text::is_empty),
            Text::Key(..) => false,
        }
    }
}

/// No text.
impl Default for Text {
    fn default() -> Self {
        Text::Plain(String::new())
    }
}

impl From<String> for Text {
    fn from(text: String) -> Self {
        Text::Plain(text)
    }
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        Text::Plain(text.to_owned())
    }
}

impl From<&String> for Text {
    fn from(text: &String) -> Self {
        Text::Plain(text.clone())
    }
}

impl From<&&str> for Text {
    fn from(text: &&str) -> Self {
        Text::Plain((*text).to_owned())
    }
}

impl From<&Text> for Text {
    fn from(text: &Text) -> Self {
        text.clone()
    }
}

/// Plain text equal to `other`: a key never is.
impl PartialEq<&str> for Text {
    fn eq(&self, other: &&str) -> bool {
        matches!(self, Text::Plain(plain) if plain == other)
    }
}

#[cfg(test)]
impl Text {
    /// How a test reads it: plain text as it is, a key in brackets without its arguments,
    /// a list's items after commas.
    pub(crate) fn sketch(&self) -> String {
        match self {
            Text::Plain(plain) => plain.clone(),
            Text::Key(key, _) => format!("[{key}]"),
            Text::List(items) => items
                .iter()
                .map(Text::sketch)
                .collect::<Vec<_>>()
                .join(", "),
        }
    }
}

macro_rules! number_text {
    ($($t:ty),*) => {$(
        impl From<$t> for Text {
            fn from(n: $t) -> Self {
                Text::Plain(n.to_string())
            }
        }

        impl From<&$t> for Text {
            fn from(n: &$t) -> Self {
                Text::Plain(n.to_string())
            }
        }
    )*};
}
number_text!(u8, u16, u32, u64, usize, i8, i16, i32, i64);

/// The name of a special folder.
pub fn folder_role(role: FolderRole) -> Text {
    Text::key(match role {
        FolderRole::Inbox => "folder.role.inbox",
        FolderRole::Sent => "folder.role.sent",
        FolderRole::Drafts => "folder.role.drafts",
        FolderRole::Trash => "folder.role.trash",
        FolderRole::Junk => "folder.role.junk",
        FolderRole::Archive => "folder.role.archive",
        FolderRole::All => "folder.role.all",
        FolderRole::Flagged => "folder.role.flagged",
        FolderRole::Important => "folder.role.important",
    })
}

/// The name of a forwarded message's header field.
pub fn forward_field(field: ForwardField) -> Text {
    Text::key(match field {
        ForwardField::From => "field.from",
        ForwardField::Date => "field.date",
        ForwardField::Subject => "field.subject",
        ForwardField::To => "field.to",
        ForwardField::Cc => "field.cc",
    })
}

/// A language the desktop app is translated into.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Locale {
    #[default]
    En,
    ZhHans,
    ZhHant,
    Ja,
}

impl Locale {
    pub const ALL: [Locale; 4] = [Locale::En, Locale::ZhHans, Locale::ZhHant, Locale::Ja];

    /// The BCP 47 tag for this locale (`"en"`, `"zh-Hans"`, `"zh-Hant"`, `"ja"`).
    pub fn tag(self) -> &'static str {
        match self {
            Locale::En => "en",
            Locale::ZhHans => "zh-Hans",
            Locale::ZhHant => "zh-Hant",
            Locale::Ja => "ja",
        }
    }

    /// The locale's name in its own language, shown in the language menu so users can
    /// always recognize their own language.
    pub fn autonym(self) -> &'static str {
        match self {
            Locale::En => "English",
            Locale::ZhHans => "简体中文",
            Locale::ZhHant => "繁體中文",
            Locale::Ja => "日本語",
        }
    }

    /// The regions where Chinese without a script is Traditional: `zh-TW` is `zh-Hant`.
    pub const TRADITIONAL_REGIONS: [&str; 3] = ["TW", "HK", "MO"];

    /// Matches a BCP 47 or POSIX locale tag (`"en-US"`, `"zh_TW.UTF-8"`, `"zh-Hans-CN"`,
    /// `"ja-JP"`) to a supported locale.
    pub fn parse_tag(tag: &str) -> Option<Locale> {
        // Strip POSIX encoding (`.UTF-8`) and modifier (`@euro`).
        let base = tag.trim().split(['.', '@']).next()?;
        let mut subtags = base
            .split(['-', '_'])
            .filter(|part| !part.is_empty())
            .map(str::to_ascii_lowercase);
        let lang = subtags.next()?;
        match lang.as_str() {
            "en" => Some(Locale::En),
            "ja" => Some(Locale::Ja),
            "zh" => {
                let traditional = subtags.any(|part| {
                    part == "hant"
                        || Self::TRADITIONAL_REGIONS
                            .iter()
                            .any(|region| part.eq_ignore_ascii_case(region))
                });
                Some(if traditional {
                    Locale::ZhHant
                } else {
                    Locale::ZhHans
                })
            }
            _ => None,
        }
    }
}

/// The user's language preference, stored in `settings.json` as `"system"` or a locale's
/// tag.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Language {
    /// Follow the system's preferred languages.
    #[default]
    System,
    Fixed(Locale),
}

impl Language {
    /// Every option, as Settings › General offers them: `System` first.
    pub fn all() -> impl Iterator<Item = Language> {
        std::iter::once(Language::System).chain(Locale::ALL.map(Language::Fixed))
    }

    /// The explicit locale chosen, or `None` when following the system language.
    pub fn locale(self) -> Option<Locale> {
        match self {
            Language::System => None,
            Language::Fixed(locale) => Some(locale),
        }
    }

    /// Parses `"system"` or any locale tag accepted by [`Locale::parse_tag`].
    pub fn parse(tag: &str) -> Option<Language> {
        if tag.trim().eq_ignore_ascii_case("system") {
            return Some(Language::System);
        }
        Locale::parse_tag(tag).map(Language::Fixed)
    }

    /// How this option is labeled in Settings › General: `System` in the language shown,
    /// an explicit language always in its own script, so its readers find it.
    pub fn label(self) -> Text {
        match self {
            Language::System => Text::key("settings.general.language_system"),
            Language::Fixed(own) => own.autonym().into(),
        }
    }
}

impl Serialize for Language {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(match self {
            Language::System => "system",
            Language::Fixed(locale) => locale.tag(),
        })
    }
}

impl<'de> Deserialize<'de> for Language {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let tag = String::deserialize(deserializer)?;
        Language::parse(&tag)
            .ok_or_else(|| de::Error::custom(format_args!("unknown language `{tag}`")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bcp47_and_posix_tags() {
        #[rustfmt::skip]
        let cases = [
            ("en", Some(Locale::En)),
            ("en-US", Some(Locale::En)),
            ("EN_gb.UTF-8", Some(Locale::En)),
            ("zh", Some(Locale::ZhHans)),
            ("zh-CN", Some(Locale::ZhHans)),
            ("zh-SG", Some(Locale::ZhHans)),
            ("zh-Hans", Some(Locale::ZhHans)),
            ("zh-Hans-CN", Some(Locale::ZhHans)),
            ("zh_CN.UTF-8", Some(Locale::ZhHans)),
            ("zh-TW", Some(Locale::ZhHant)),
            ("zh-HK", Some(Locale::ZhHant)),
            ("zh-MO", Some(Locale::ZhHant)),
            ("zh-Hant", Some(Locale::ZhHant)),
            ("zh-Hant-TW", Some(Locale::ZhHant)),
            ("zh_HK.UTF-8@euro", Some(Locale::ZhHant)),
            ("ja", Some(Locale::Ja)),
            ("ja-JP", Some(Locale::Ja)),
            ("ja_JP.UTF-8", Some(Locale::Ja)),
            ("fr-FR", None),
            ("de", None),
            ("C", None),
            ("", None),
        ];
        for (tag, expected) in cases {
            assert_eq!(Locale::parse_tag(tag), expected, "{tag:?}");
        }
    }

    #[test]
    fn language_settings_read_and_write_as_tags() {
        assert_eq!(Language::parse("system"), Some(Language::System));
        assert_eq!(
            Language::parse("zh-TW"),
            Some(Language::Fixed(Locale::ZhHant))
        );
        assert_eq!(Language::parse("fr"), None);
        let fixed = Language::Fixed(Locale::ZhHans);
        let json = serde_json::to_string(&fixed).unwrap();
        assert_eq!(json, r#""zh-Hans""#);
        assert_eq!(serde_json::from_str::<Language>(&json).unwrap(), fixed);
    }

    #[test]
    fn arguments_build_up_in_order() {
        let text = Text::key("a").arg("n", 3u32).arg("who", "Ann");
        assert_eq!(
            text,
            Text::Key("a", vec![("n", "3".into()), ("who", "Ann".into())])
        );
        assert_eq!(text.key_of(), Some("a"));
        assert_eq!(Text::from("x").arg("n", 1u32), Text::Plain("x".into()));
    }

    #[test]
    fn a_list_is_empty_when_its_items_are() {
        assert!(Text::list(Vec::<String>::new()).is_empty());
        assert!(Text::list(["", ""]).is_empty());
        assert!(!Text::list(["Ann"]).is_empty());
        assert_eq!(Text::list(["Ann", "Bob"]).sketch(), "Ann, Bob");
    }
}
