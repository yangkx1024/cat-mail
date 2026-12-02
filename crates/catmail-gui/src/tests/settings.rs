//! The settings, and running on without a window.

use catmail_frontend::settings::{Appearance, DEFAULT_TEXT_SIZE};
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
fn the_text_size_keys_step_it_and_put_it_back() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    desktop.app.press_key("mod+=").unwrap();
    wait_until("the text is larger", || {
        shell::settings().text_size > DEFAULT_TEXT_SIZE
    });
    desktop.app.press_key("mod+0").unwrap();
    wait_until("the text is as it was", || {
        shell::settings().text_size == DEFAULT_TEXT_SIZE
    });
}

#[test]
fn runs_on_without_a_window_until_told_not_to() {
    let mail = TestMail::start();
    let (mut desktop, main) = mail.open();
    desktop.close(&main);
    desktop.wait_closed(&main);
    // Running on: the tray, say, opens the window again.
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

/// The tray's menu runs in the app's root, window or not.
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
