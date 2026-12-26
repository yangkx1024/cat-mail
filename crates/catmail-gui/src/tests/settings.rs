//! Headless tests for Settings (appearance, language, accounts, About) and background residency.

use catmail_frontend::i18n::{Language, Locale};
use catmail_frontend::settings::{Appearance, DEFAULT_TEXT_SIZE, MailTemplate};
use catmail_frontend::system::tray::Command;

use super::{TestMail, WAIT, answer, compose, parse, reply, wait_until};
use crate::shell;

#[test]
fn a_smart_folder_is_saved_and_lists_matching_mail() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for_within(&main.at("Lunch on Friday"), WAIT)
        .unwrap();

    app.press_key("mod+,").unwrap();
    app.press("Smart folders").unwrap();
    app.wait_for_within("id:settings >> label:Add smart folder", WAIT)
        .unwrap();
    app.press("id:settings >> label:Add smart folder").unwrap();
    app.wait_for_within("id:smart-folder-editor", WAIT).unwrap();
    app.type_text("id:smart-folder-editor >> label:Name", "Lunch search")
        .unwrap();
    app.type_text("id:smart-folder-editor >> label:Search", "Lunch")
        .unwrap();
    app.press("Save").unwrap();
    wait_until("the smart folder is saved", || {
        shell::settings()
            .sidebar
            .smart_folders
            .iter()
            .any(|folder| folder.name == "Lunch search" && folder.query == "Lunch")
    });
    app.wait_for_gone("id:smart-folder-editor", WAIT).unwrap();
    app.press("label:Close").unwrap();
    app.wait_for_gone("id:settings", WAIT).unwrap();

    app.wait_for_within("Lunch search", WAIT).unwrap();
    app.press("Lunch search").unwrap();
    app.wait_for_within("id:list >> text:Lunch on Friday", WAIT)
        .unwrap();
    assert!(
        !app.screen()
            .matches("id:list >> text:Quarterly report")
            .unwrap()
    );

    // Editing the selected smart folder updates its list without navigating away.
    app.press_key("mod+,").unwrap();
    app.press("Smart folders").unwrap();
    app.wait_for_within("id:settings >> label:Edit “Lunch search”", WAIT)
        .unwrap();
    app.press("id:settings >> label:Edit “Lunch search”")
        .unwrap();
    app.wait_for_within("id:smart-folder-editor", WAIT).unwrap();
    app.clear("id:smart-folder-editor >> label:Search").unwrap();
    app.type_text("id:smart-folder-editor >> label:Search", "Weekend")
        .unwrap();
    app.press("Save").unwrap();
    wait_until("the smart folder query is updated", || {
        shell::settings()
            .sidebar
            .smart_folders
            .iter()
            .any(|folder| folder.name == "Lunch search" && folder.query == "Weekend")
    });
    app.wait_for_gone("id:smart-folder-editor", WAIT).unwrap();
    app.press("label:Close").unwrap();
    app.wait_for_gone("id:settings", WAIT).unwrap();
    app.wait_for_within("id:list >> text:Weekend plans", WAIT)
        .unwrap();
    assert!(
        !app.screen()
            .matches("id:list >> text:Lunch on Friday")
            .unwrap()
    );
}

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
fn the_text_size_keys_step_it_and_put_it_back() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();
    let height = |app: &mut nsh_testing::Headless| {
        app.wait(std::time::Duration::from_millis(50)).unwrap();
        let subject = app.screen().layout("text:Quarterly report").unwrap();
        subject.unwrap().bounds.size.height.0
    };
    let default = height(app);
    app.press_key("mod+=").unwrap();
    wait_until("the settings have a larger text", || {
        shell::settings().text_size > DEFAULT_TEXT_SIZE
    });
    // The setting reaches the views: the same line of text is laid out taller.
    wait_until("the text is larger", || height(app) > default);
    app.press_key("mod+0").unwrap();
    wait_until("the settings have the default text size", || {
        shell::settings().text_size == DEFAULT_TEXT_SIZE
    });
    wait_until("the text is as it was", || height(app) == default);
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

#[test]
fn the_app_menu_settings_command_opens_settings() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for_within(&main.at("id:list"), WAIT).unwrap();
    shell::show_settings();
    app.wait_for_within("id:settings", WAIT).unwrap();
}

#[test]
fn the_app_menu_settings_command_reopens_a_closed_main_window() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    desktop.close(&main);
    desktop.wait_closed(&main);
    shell::show_settings();
    let _main = desktop.window(shell::APP_NAME);
    desktop.app.wait_for_within("id:settings", WAIT).unwrap();
}

/// Verifies that asking for Settings again leaves the open tab, and what it holds, alone.
#[test]
fn settings_asked_for_again_stay_on_their_tab() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.press_key("mod+,").unwrap();
    app.press("Appearance").unwrap();
    app.wait_for_within("label:Dark", WAIT).unwrap();

    app.press_key("mod+,").unwrap();
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    app.wait_for_within("label:Dark", std::time::Duration::from_secs(1))
        .expect("the shortcut left the tab");

    shell::show_settings();
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    app.wait_for_within("label:Dark", std::time::Duration::from_secs(1))
        .expect("the menu command left the tab");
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
fn templates_are_managed_in_settings_and_inserted_in_the_composer() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    {
        let app = &mut desktop.app;
        app.press_key("mod+,").unwrap();
        app.wait_for_within("id:settings", WAIT).unwrap();
        app.press("Templates").unwrap();
        app.wait_for_within("Add template", WAIT).unwrap();
        app.press("Add template").unwrap();
        app.wait_for_within("label:Name", WAIT).unwrap();
        app.type_text("label:Name", "Invoice").unwrap();
        app.type_text("label:Default subject", "Your invoice")
            .unwrap();
        app.type_text("label:Message text", "Hello from template")
            .unwrap();
        app.press("Save").unwrap();
        app.wait_for_gone("label:Name", WAIT).unwrap();
        wait_until("the template is saved", || {
            shell::settings()
                .templates
                .iter()
                .any(|t| t.name == "Invoice" && t.subject == "Your invoice")
        });
        assert!(app.screen().shows("Invoice"));
        app.press("Close").unwrap();
        app.wait_for_gone("id:settings", WAIT).unwrap();
    }

    let composer = compose(&mut desktop, &main);
    let app = &mut desktop.app;
    app.press(&composer.at("label:Templates")).unwrap();
    app.choose_menu_item("Invoice").unwrap();
    wait_until("the template subject is applied", || {
        app.screen()
            .input_text(&composer.at("label:Subject"))
            .unwrap()
            == Some("Your invoice")
    });
    app.wait_for_within(&composer.at("text:Hello from template"), WAIT)
        .unwrap();
}

/// Saves a template called "Invoice".
fn save_template(subject: &str, body: &str) {
    shell::update_settings(|s| {
        let template = MailTemplate {
            name: "Invoice".into(),
            subject: subject.into(),
            body: body.into(),
            ..s.new_template()
        };
        s.save_template(template);
    });
}

#[test]
fn a_template_keeps_the_subject_of_a_reply() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    let composer = reply(&mut desktop, &main);
    let app = &mut desktop.app;
    let button = composer.at("label:Templates");
    assert!(app.press(&button).is_err(), "there is no template yet");
    save_template("Your invoice", "See you");
    app.wait_for_within(&button, WAIT).unwrap();
    app.press(&button).unwrap();
    app.choose_menu_item("Invoice").unwrap();
    app.wait_for_within(&composer.at("text:See you"), WAIT)
        .unwrap();
    app.press(&composer.at("Send")).unwrap();
    desktop.wait_closed(&composer);

    wait_until("the reply is delivered", || !mail.delivered().is_empty());
    let sent = &mail.delivered()[0];
    let sent = parse(sent);
    assert_eq!(sent.subject(), Some("Re: Lunch on Friday"));
    let text = sent.body_text(0).unwrap_or_default();
    assert!(text.contains("See you"), "{text}");
}

#[test]
fn deleting_a_template_asks_first() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    save_template("", "Hello");
    let app = &mut desktop.app;
    app.press_key("mod+,").unwrap();
    app.wait_for_within("id:settings", WAIT).unwrap();
    app.press("Templates").unwrap();
    app.wait_for_within("label:Delete Invoice", WAIT).unwrap();
    app.press("label:Delete Invoice").unwrap();
    answer(app, "Cancel");
    assert_eq!(shell::settings().templates.len(), 1);
    app.press("label:Delete Invoice").unwrap();
    answer(app, "Delete");
    app.wait_for_gone("label:Delete Invoice", WAIT).unwrap();
    assert!(shell::settings().templates.is_empty());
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
