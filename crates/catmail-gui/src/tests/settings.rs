//! Headless tests for Settings (appearance, language, accounts, About) and background residency.

use catmail_frontend::i18n::{Language, Locale};
use catmail_frontend::settings::Appearance;
use catmail_frontend::system::tray::Command;

use super::{TestMail, WAIT, wait_until};
use crate::shell;

#[test]
fn settings_change_the_appearance() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.press_key("mod+,").unwrap();
    app.press("Appearance").unwrap();
    app.press("label:Dark").unwrap();
    wait_until("the settings are dark", || {
        shell::settings().appearance == Appearance::Dark
    });
    app.press("label:Light").unwrap();
    wait_until("the settings are light", || {
        shell::settings().appearance == Appearance::Light
    });
}

#[test]
fn runs_on_without_a_window_until_told_not_to() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    desktop.close(&main);
    desktop.wait_closed(&main);
    // App keeps running after closing the window so `show_at` can reopen it.
    shell::show_at(None);
    let main = desktop.window(shell::APP_NAME);
    let app = &mut desktop.app;
    app.wait_for_within(&main.at("Weekend plans"), WAIT)
        .unwrap();

    app.press_key("mod+,").unwrap();
    app.press("Keep running after the window is closed")
        .unwrap();
    wait_until("keeping running is off", || !shell::settings().keep_running);
    desktop.close(&main);
    desktop.wait_quit();
}

/// Verifies that triggering Compose from the tray reopens the main window and opens a composer.
#[test]
fn the_trays_new_message_brings_the_main_window_back_with_a_composer() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    desktop.close(&main);
    desktop.wait_closed(&main);
    shell::in_app(|| shell::chose(Command::Compose));
    let main = desktop.window(shell::APP_NAME);
    let composer = desktop.window("New message");
    assert!(desktop.is_open(&main));
    assert!(desktop.is_open(&composer));
}

#[test]
fn renames_an_address_from_the_settings() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for_within("Weekend plans", WAIT).unwrap();
    app.press_key("mod+,").unwrap();
    app.press("Accounts").unwrap();
    app.press("label:Rename").unwrap();
    let field = "label:Name for alice@example.com";
    app.wait_for_within(field, WAIT).unwrap();
    app.press_key("mod+a").unwrap();
    app.type_text(field, "Alice Liddell").unwrap();
    app.press("Save").unwrap();
    app.wait_for_gone(field, WAIT).unwrap();
    app.wait_for_within("Alice Liddell <alice@example.com>", WAIT)
        .unwrap();
}

/// Verifies version, copyright, and external links on the About settings tab.
#[test]
fn about_shows_the_version_and_opens_the_website_and_the_repository() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.press_key("mod+,").unwrap();
    app.press("About").unwrap();
    let version = match catmail_core::commit() {
        Some(commit) => format!("Version {} ({commit})", env!("CARGO_PKG_VERSION")),
        None => format!("Version {}", env!("CARGO_PKG_VERSION")),
    };
    app.wait_for_within(&version, WAIT).unwrap();
    app.wait_for_within("Copyright © 2026 Kexuan Yang", WAIT)
        .unwrap();
    app.press("catmail.yangkx.net").unwrap();
    app.wait_until("the website opened", WAIT, |screen| {
        screen
            .opened_urls()
            .iter()
            .any(|url| url == env!("CARGO_PKG_HOMEPAGE"))
    })
    .unwrap();
    app.press("github.com/yangkx1024/cat-mail").unwrap();
    app.wait_until("the repository opened", WAIT, |screen| {
        screen
            .opened_urls()
            .iter()
            .any(|url| url == env!("CARGO_PKG_REPOSITORY"))
    })
    .unwrap();
}

#[test]
fn settings_change_the_language() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.press_key("mod+,").unwrap();
    app.wait_for_within("label:Language", WAIT).unwrap();

    // Switch to Simplified Chinese.
    app.press("label:Language").unwrap();
    app.choose_menu_item("简体中文").unwrap();
    wait_until("the language is Simplified Chinese", || {
        shell::settings().language == Language::Fixed(Locale::ZhHans)
    });
    app.wait_for_within("通用", WAIT).unwrap();
    app.wait_for_within("收件箱", WAIT).unwrap();

    // Switch to Japanese.
    app.press("label:语言").unwrap();
    app.choose_menu_item("日本語").unwrap();
    wait_until("the language is Japanese", || {
        shell::settings().language == Language::Fixed(Locale::Ja)
    });
    app.wait_for_within("一般", WAIT).unwrap();
    app.wait_for_within("受信トレイ", WAIT).unwrap();

    // Switch to Traditional Chinese.
    app.press("label:言語").unwrap();
    app.choose_menu_item("繁體中文").unwrap();
    wait_until("the language is Traditional Chinese", || {
        shell::settings().language == Language::Fixed(Locale::ZhHant)
    });
    app.wait_for_within("收件匣", WAIT).unwrap();

    // Switch back to System (en-US in headless tests).
    app.press("label:語言").unwrap();
    app.choose_menu_item("跟隨系統").unwrap();
    wait_until("the language follows the system", || {
        shell::settings().language == Language::System
    });
    app.wait_for_within("General", WAIT).unwrap();
    app.wait_for_within("Inbox", WAIT).unwrap();
}

#[test]
fn follows_the_system_language_at_launch() {
    {
        let mail = TestMail::start();
        let (mut desktop, main) = mail.open_with_locale(Some("ja-JP"));
        let app = &mut desktop.app;
        app.wait_for_within(&main.at("受信トレイ"), WAIT).unwrap();
        app.wait_for_within(&main.at("作成"), WAIT).unwrap();
    }
    {
        let mail = TestMail::start();
        let (mut desktop, main) = mail.open_with_locale(Some("zh-Hant-TW"));
        let app = &mut desktop.app;
        app.wait_for_within(&main.at("收件匣"), WAIT).unwrap();
        app.wait_for_within(&main.at("撰寫"), WAIT).unwrap();
    }
}
