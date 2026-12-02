//! The app's text in each of its languages, through nsh's translations.
//!
//! The catalogs under `locales/` are given to nsh at startup ([`init`]); nsh shows the
//! first of the user's languages it has, or the one chosen in Settings › General
//! ([`apply`]), and its built-in menus follow. [`t`](fn@t), [`tf`] and [`text`] read the
//! translation the way nsh's `t!` does: inside a view or `effect` they subscribe, so a
//! change of language updates every open window, the menus and the tray in place. One-off
//! reads (press handlers, tasks, dialogs) that must not subscribe use [`t_now`],
//! [`tf_now`] and [`text_now`]. All of them run on the engine thread.

use std::collections::HashMap;
use std::fmt;

use nsh_core::prelude::*;

pub use catmail_frontend::i18n::{Language, Text, forward_field};

/// The catalogs, by the language tag nsh files them under.
const CATALOGS: [(&str, &str); 4] = [
    ("en", include_str!("../../locales/en.json")),
    // nsh falls back from `zh-CN`, `zh-Hans-CN` and `zh-SG` to `zh`.
    ("zh", include_str!("../../locales/zh-Hans.json")),
    ("zh-Hant", include_str!("../../locales/zh-Hant.json")),
    ("ja", include_str!("../../locales/ja.json")),
];

/// Region tags that mean Traditional Chinese: nsh would fall back from them to `zh`, the
/// Simplified catalog, so they get the Traditional one under their own tag.
const TRADITIONAL_REGIONS: [&str; 3] = ["zh-TW", "zh-HK", "zh-MO"];

fn catalogs() -> HashMap<String, HashMap<String, String>> {
    let mut catalogs: HashMap<String, HashMap<String, String>> = CATALOGS
        .into_iter()
        .map(|(tag, json)| {
            let texts = serde_json::from_str(json).expect("bundled locale JSON is valid");
            (tag.to_owned(), texts)
        })
        .collect();
    let traditional = catalogs["zh-Hant"].clone();
    for region in TRADITIONAL_REGIONS {
        catalogs.insert(region.to_owned(), traditional.clone());
    }
    catalogs
}

/// Gives nsh the app's translations, so its text and nsh's built-in platform menus (About,
/// Hide, Quit, Edit, Window) show in the first of the user's languages the app has.
pub fn init() {
    nsh_core::i18n::add_translations(catalogs());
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

/// The translation of `key`, with `args` in its `%{name}`s: what nsh's `t!` expands to,
/// for keys and arguments that are values rather than literals.
pub fn tf(key: &str, args: &[(&str, &dyn fmt::Display)]) -> String {
    nsh_core::i18n::translate(key, None, args)
}

/// The translation of `key`.
pub fn t(key: &str) -> String {
    tf(key, &[])
}

/// `text` in the language shown.
pub fn text(text: &Text) -> String {
    match text {
        Text::Plain(plain) => plain.clone(),
        Text::Key(key, args) => {
            let values: Vec<String> = args.iter().map(|(_, value)| self::text(value)).collect();
            let args: Vec<(&str, &dyn fmt::Display)> = args
                .iter()
                .zip(&values)
                .map(|((name, _), value)| (*name, value as &dyn fmt::Display))
                .collect();
            tf(key, &args)
        }
    }
}

/// [`text`] for a view: read again whenever the language changes.
pub fn live(value: Text) -> impl Fn() -> String + Clone + 'static {
    move || text(&value)
}

/// [`t`](fn@t) without subscribing.
pub fn t_now(key: &str) -> String {
    untracked(|| t(key))
}

/// [`tf`] without subscribing.
pub fn tf_now(key: &str, args: &[(&str, &dyn fmt::Display)]) -> String {
    untracked(|| tf(key, args))
}

/// [`text`] without subscribing.
pub fn text_now(value: &Text) -> String {
    untracked(|| text(value))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// The `%{name}`s of `text`.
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
        for region in TRADITIONAL_REGIONS {
            assert_eq!(catalogs[region], catalogs["zh-Hant"]);
        }
        assert_ne!(catalogs["zh"], catalogs["zh-Hant"]);
    }
}
