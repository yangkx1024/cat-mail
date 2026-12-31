//! Locale settings and translatable text data for the desktop app.
//!
//! The GUI performs translation. This crate emits [`Text`] values (translation keys and
//! arguments) without selecting a language, and stores the user's [`Language`] preference
//! with the other settings.

use catmail_core::{FolderRole, ForwardField};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// User-facing text in the active GUI language: a translation key with `%{name}`
/// arguments, verbatim plain text (such as a subject, name, or server error), or a list
/// joined with the locale separator (`list.separator`, e.g. `, ` or `、`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Text {
    Plain(String),
    Key(&'static str, Vec<(&'static str, Text)>),
    List(Vec<Text>),
}

impl Text {
    /// Creates a translation key; attach arguments with [`Text::arg`].
    pub const fn key(key: &'static str) -> Text {
        Text::Key(key, Vec::new())
    }

    /// Attaches `value` for the `%{name}` placeholder.
    #[must_use]
    pub fn arg(mut self, name: &'static str, value: impl Into<Text>) -> Text {
        if let Text::Key(_, args) = &mut self {
            args.push((name, value.into()));
        }
        self
    }

    /// Joins `items` into a locale-formatted list (e.g. `Ann, Bob` or `Ann、Bob`).
    pub fn list<T: Into<Text>>(items: impl IntoIterator<Item = T>) -> Text {
        Text::List(items.into_iter().map(Into::into).collect())
    }

    /// Returns the translation key, or `None` for plain text or a list.
    pub fn key_of(&self) -> Option<&'static str> {
        match self {
            Text::Key(key, _) => Some(key),
            Text::Plain(_) | Text::List(_) => None,
        }
    }

    /// Returns `true` if this text renders nothing (empty string or empty list).
    pub fn is_empty(&self) -> bool {
        match self {
            Text::Plain(plain) => plain.is_empty(),
            Text::List(items) => items.iter().all(Text::is_empty),
            Text::Key(..) => false,
        }
    }
}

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

/// Matches plain text equal to `other`; translation keys never match.
impl PartialEq<&str> for Text {
    fn eq(&self, other: &&str) -> bool {
        matches!(self, Text::Plain(plain) if plain == other)
    }
}

#[cfg(test)]
impl Text {
    /// Formats `Text` for tests: verbatim plain text, `[key]` without arguments, or
    /// comma-separated items.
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

/// Returns the localized name of a special folder.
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

/// Returns the localized name of a forwarded message header field.
pub fn forward_field(field: ForwardField) -> Text {
    Text::key(match field {
        ForwardField::From => "field.from",
        ForwardField::Date => "field.date",
        ForwardField::Subject => "field.subject",
        ForwardField::To => "field.to",
        ForwardField::Cc => "field.cc",
    })
}

/// Supported UI translation locale.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Locale {
    #[default]
    En,
    ZhHans,
    ZhHant,
    Ja,
    Ko,
    Es,
    Fr,
    De,
}

impl Locale {
    pub const ALL: [Locale; 8] = [
        Locale::En,
        Locale::ZhHans,
        Locale::ZhHant,
        Locale::Ja,
        Locale::Ko,
        Locale::Es,
        Locale::Fr,
        Locale::De,
    ];

    /// Returns the BCP 47 tag (`"en"`, `"zh-Hans"`, `"zh-Hant"`, `"ja"`, `"ko"`, `"es"`, `"fr"`,
    /// or `"de"`).
    pub fn tag(self) -> &'static str {
        match self {
            Locale::En => "en",
            Locale::ZhHans => "zh-Hans",
            Locale::ZhHant => "zh-Hant",
            Locale::Ja => "ja",
            Locale::Ko => "ko",
            Locale::Es => "es",
            Locale::Fr => "fr",
            Locale::De => "de",
        }
    }

    /// Returns the locale name in its own language so users can always recognize it in
    /// the language menu.
    pub fn autonym(self) -> &'static str {
        match self {
            Locale::En => "English",
            Locale::ZhHans => "简体中文",
            Locale::ZhHant => "繁體中文",
            Locale::Ja => "日本語",
            Locale::Ko => "한국어",
            Locale::Es => "Español",
            Locale::Fr => "Français",
            Locale::De => "Deutsch",
        }
    }

    /// Regions where Chinese without a script subtag defaults to Traditional Chinese (`zh-Hant`).
    pub const TRADITIONAL_REGIONS: [&str; 3] = ["TW", "HK", "MO"];

    /// Matches a BCP 47 or POSIX locale tag (e.g. `"en-US"`, `"zh_TW.UTF-8"`,
    /// `"zh-Hans-CN"`, `"ja-JP"`, `"ko-KR"`, `"es-ES"`, `"fr-FR"`, `"de-DE"`) to a
    /// supported locale.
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
            "ko" => Some(Locale::Ko),
            "es" => Some(Locale::Es),
            "fr" => Some(Locale::Fr),
            "de" => Some(Locale::De),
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

/// User language preference, serialized in `settings.json` as `"system"` or a locale tag.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Language {
    /// Follow the system preferred languages.
    #[default]
    System,
    Fixed(Locale),
}

impl Language {
    /// Iterates over all language options for Settings › General, starting with `System`.
    pub fn all() -> impl Iterator<Item = Language> {
        std::iter::once(Language::System).chain(Locale::ALL.map(Language::Fixed))
    }

    /// Returns the chosen locale, or `None` when following the system language.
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

    /// Returns the label for Settings › General: `System` in the active language, or each
    /// fixed language in its own script.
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
            ("ko", Some(Locale::Ko)),
            ("ko-KR", Some(Locale::Ko)),
            ("ko_KR.UTF-8", Some(Locale::Ko)),
            ("es", Some(Locale::Es)),
            ("es-ES", Some(Locale::Es)),
            ("es-MX", Some(Locale::Es)),
            ("es_ES.UTF-8", Some(Locale::Es)),
            ("fr", Some(Locale::Fr)),
            ("fr-FR", Some(Locale::Fr)),
            ("fr_CA.UTF-8", Some(Locale::Fr)),
            ("de", Some(Locale::De)),
            ("de-DE", Some(Locale::De)),
            ("de_AT.UTF-8@euro", Some(Locale::De)),
            ("it-IT", None),
            ("pt", None),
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
        assert_eq!(Language::parse("fr"), Some(Language::Fixed(Locale::Fr)));
        assert_eq!(Language::parse("it"), None);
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
