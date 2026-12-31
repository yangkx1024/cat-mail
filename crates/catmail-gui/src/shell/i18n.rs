//! Application localization backed by nsh's translation system.
//!
//! - Bundles JSON catalogs under `locales/` for the app root ([`translations`]).
//! - Uses the system's preferred language or the override from Settings › General ([`apply`]),
//!   updating open windows, menus, and the tray automatically.
//! - Subscribes inside views and effects via [`t`](fn@t), [`tf`], and [`text`]; performs
//!   non-subscribing reads in handlers, tasks, and dialogs via [`t_now`], [`tf_now`], and
//!   [`text_now`]. All helpers run on the engine thread.

use std::collections::HashMap;
use std::fmt;

use nsh_core::prelude::*;

pub use catmail_frontend::i18n::{Language, Locale, Text, forward_field};

/// Bundled locale catalogs keyed by the BCP 47 tag expected by nsh.
const CATALOGS: [(&str, &str); 8] = [
    ("en", include_str!("../../locales/en.json")),
    // nsh maps `zh-CN`, `zh-Hans-CN`, and `zh-SG` to `zh`.
    ("zh", include_str!("../../locales/zh-Hans.json")),
    ("zh-Hant", include_str!("../../locales/zh-Hant.json")),
    ("ja", include_str!("../../locales/ja.json")),
    ("ko", include_str!("../../locales/ko.json")),
    ("es", include_str!("../../locales/es.json")),
    ("fr", include_str!("../../locales/fr.json")),
    ("de", include_str!("../../locales/de.json")),
];

fn catalogs() -> HashMap<String, HashMap<String, String>> {
    let mut catalogs: HashMap<String, HashMap<String, String>> = CATALOGS
        .into_iter()
        .map(|(tag, json)| {
            let texts = serde_json::from_str(json).expect("bundled locale JSON is valid");
            (tag.to_owned(), texts)
        })
        .collect();
    // Register Traditional Chinese explicitly for regions that use it so nsh does not fall
    // back from `zh-TW` to the Simplified `zh` catalog.
    let traditional = catalogs["zh-Hant"].clone();
    for region in Locale::TRADITIONAL_REGIONS {
        catalogs.insert(format!("zh-{region}"), traditional.clone());
    }
    catalogs
}

/// Builds the nsh [`Translations`](nsh_core::i18n::Translations) bundle for the app root
/// and nsh's built-in platform menus.
pub fn translations() -> nsh_core::i18n::Translations {
    nsh_core::i18n::Translations::from_map(catalogs())
}

/// Applies the user's language setting to nsh, honoring `CATMAIL_GUI_LANGUAGE` when set
/// (for screenshots or debugging without editing settings).
pub fn apply(language: Language) {
    let effective = std::env::var("CATMAIL_GUI_LANGUAGE")
        .ok()
        .and_then(|v| Language::parse(&v))
        .unwrap_or(language);
    let override_locale = effective.locale().map(|loc| {
        nsh_core::platform::Locale::parse(loc.tag()).expect("supported locale tag is valid BCP 47")
    });
    nsh_core::i18n::set_locale(override_locale);
}

/// Translates `key` with runtime `args` substituted into `%{name}` placeholders.
pub fn tf(key: &str, args: &[(&str, &dyn fmt::Display)]) -> String {
    nsh_core::i18n::translate(key, None, args)
}

/// Translates `key` without arguments.
pub fn t(key: &str) -> String {
    tf(key, &[])
}

/// Formats `text` in the active UI language.
pub fn text(text: &Text) -> String {
    match text {
        Text::Plain(plain) => plain.clone(),
        Text::List(items) => {
            let items: Vec<String> = items.iter().map(self::text).collect();
            items.join(&t("list.separator"))
        }
        Text::Key(key, args) => {
            let shown: Vec<_> = args
                .iter()
                .map(|(name, value)| (*name, Shown(value)))
                .collect();
            let args: Vec<(&str, &dyn fmt::Display)> = shown
                .iter()
                .map(|(name, value)| (*name, value as &dyn fmt::Display))
                .collect();
            tf(key, &args)
        }
    }
}

/// Adapter that formats a [`Text`] argument inline during translation lookup.
struct Shown<'a>(&'a Text);

impl fmt::Display for Shown<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Text::Plain(plain) => f.write_str(plain),
            key => f.write_str(&text(key)),
        }
    }
}

/// Returns a reactive closure that translates `value` whenever the active language changes.
pub fn live(value: Text) -> impl Fn() -> String + Clone + 'static {
    move || text(&value)
}

/// Creates a [`Text`] from a static translation `key` for use with [`Label`] or
/// [`Text::arg`].
pub const fn key(key: &'static str) -> Text {
    Text::key(key)
}

/// Reactive UI label accepted by widgets (static [`Text`] or dynamic `Fn() -> String`),
/// re-evaluated whenever the active language changes.
pub trait Label: 'static {
    /// Converts `self` into a reactive string closure for the widget.
    fn into_label(self) -> impl Fn() -> String + Clone + 'static;
}

impl Label for Text {
    fn into_label(self) -> impl Fn() -> String + Clone + 'static {
        live(self)
    }
}

/// Renders raw `String` values (such as email addresses or server hostnames) verbatim across
/// all languages.
impl Label for String {
    fn into_label(self) -> impl Fn() -> String + Clone + 'static {
        move || self.clone()
    }
}

impl<F: Fn() -> String + Clone + 'static> Label for F {
    fn into_label(self) -> impl Fn() -> String + Clone + 'static {
        self
    }
}

/// Calls [`t`](fn@t) without subscribing to reactive locale changes.
pub fn t_now(key: &str) -> String {
    untracked(|| t(key))
}

/// Calls [`tf`] without subscribing to reactive locale changes.
pub fn tf_now(key: &str, args: &[(&str, &dyn fmt::Display)]) -> String {
    untracked(|| tf(key, args))
}

/// Calls [`text`] without subscribing to reactive locale changes.
pub fn text_now(value: &Text) -> String {
    untracked(|| text(value))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// Extracts `%{name}` placeholder names from `text`.
    fn placeholders(text: &str) -> BTreeSet<&str> {
        text.split("%{")
            .skip(1)
            .filter_map(|rest| rest.split_once('}').map(|(name, _)| name))
            .collect()
    }

    #[test]
    fn every_catalog_has_the_english_keys_and_placeholders() {
        let catalogs = catalogs();
        let en = &catalogs["en"];
        assert!(!en.is_empty());
        for (tag, _) in CATALOGS {
            let catalog = &catalogs[tag];
            let keys: BTreeSet<_> = catalog.keys().collect();
            assert_eq!(keys, en.keys().collect(), "keys of {tag}");
            for (key, value) in catalog {
                assert!(!value.trim().is_empty(), "empty `{key}` in {tag}");
                assert_eq!(
                    placeholders(value),
                    placeholders(&en[key]),
                    "placeholders of `{key}` in {tag}"
                );
            }
        }
    }

    #[test]
    fn traditional_regions_read_the_traditional_catalog() {
        let catalogs = catalogs();
        for region in Locale::TRADITIONAL_REGIONS {
            assert_eq!(catalogs[&format!("zh-{region}")], catalogs["zh-Hant"]);
        }
        assert_ne!(catalogs["zh"], catalogs["zh-Hant"]);
    }
}
