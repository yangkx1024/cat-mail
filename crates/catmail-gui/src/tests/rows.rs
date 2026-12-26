//! Headless tests for message-list rows: favicons, preview lines, and trailing date/time.

use std::io::Cursor;
use std::time::Duration;

use catmail_testkit::{FakeHttp, Reply, response};
use nsh_testing::Headless;

use super::{TestMail, WAIT, servers_runtime, wait_until};
use crate::mailbox::list::set_favicon_endpoint;
use crate::shell;

/// Restores the test favicon endpoint when a test finishes.
struct FaviconEndpoint;

impl FaviconEndpoint {
    fn set(base: String) -> Self {
        set_favicon_endpoint(Some(base));
        Self
    }
}

impl Drop for FaviconEndpoint {
    fn drop(&mut self) {
        set_favicon_endpoint(None);
    }
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let image = ::image::RgbaImage::from_pixel(width, height, ::image::Rgba([40, 120, 200, 255]));
    let mut out = Cursor::new(Vec::new());
    ::image::DynamicImage::ImageRgba8(image)
        .write_to(&mut out, ::image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

fn bounds(
    app: &mut Headless,
    selector: &str,
) -> nsh_core::geometry::Bounds<nsh_core::geometry::Points> {
    app.wait(Duration::from_millis(30)).unwrap();
    app.screen().layout(selector).unwrap().unwrap().bounds
}

#[test]
fn message_rows_show_a_sender_favicon_and_fall_back_to_initials() {
    let web = servers_runtime();
    let icon = png(32, 32);
    let images = web.block_on(FakeHttp::start(move |path| match path {
        "/example.com.ico" => Reply::Send(response("200 OK", &["Content-Type: image/png"], &icon)),
        _ => Reply::Send(response(
            "404 Not Found",
            &["Content-Type: text/plain"],
            b"",
        )),
    }));
    let mail = TestMail::start();
    let _endpoint = FaviconEndpoint::set(images.url(""));
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;

    app.wait_for_within("id:row-favicon", WAIT).unwrap();
    wait_until("the favicon was requested", || images.requests() >= 1);
    wait_until("initials give way to the favicon", || {
        app.screen().count("id:row-initial").unwrap_or(1) == 0
    });
    app.wait(Duration::from_millis(50)).unwrap();
    // All rows share the sender domain, so the domain is fetched only once.
    assert_eq!(images.requests(), 1);
    assert!(
        images.heads()[0].starts_with("GET /example.com.ico "),
        "{:?}",
        images.heads()
    );
}

#[test]
fn unread_rows_have_a_top_half_accent_stripe_aligned_with_the_name() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for_within("id:list >> id:unread-mark", WAIT)
        .unwrap();
    let row = bounds(app, "id:list >> id:row-box >> nth=0");
    let mark = bounds(app, "id:list >> id:unread-mark >> nth=0");
    let ratio = mark.size.height.0 / row.size.height.0;
    assert!(
        (0.48..=0.52).contains(&ratio),
        "stripe is {:.0}% of the row: {mark:?} in {row:?}",
        ratio * 100.0
    );
    let name = bounds(app, "id:list >> text:Bob >> nth=0");
    assert_eq!(mark.origin.y.0, name.origin.y.0);
    assert_eq!(mark.origin.x.0, row.origin.x.0);
    assert!(mark.size.width.0 >= 2.0 && mark.size.width.0 <= 4.0);
}

#[test]
fn message_rows_keep_initials_when_the_favicon_is_missing() {
    let web = servers_runtime();
    let images = web.block_on(FakeHttp::start(|_| {
        Reply::Send(response("200 OK", &["Content-Type: text/plain"], b""))
    }));
    let mail = TestMail::start();
    let _endpoint = FaviconEndpoint::set(images.url(""));
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;

    app.wait_for_within("Weekend plans", WAIT).unwrap();
    wait_until("the favicon was requested", || images.requests() >= 1);
    app.wait(Duration::from_millis(150)).unwrap();
    // A missing icon is remembered for the window instead of being retried per render.
    assert_eq!(images.requests(), 1);
    assert_eq!(app.screen().count("id:row-favicon").unwrap(), 0);
    assert!(app.screen().count("id:row-initial").unwrap() >= 3);
}

#[test]
fn sent_rows_show_recipients_while_inbox_rows_show_senders() {
    let mail = TestMail::start();
    mail.imap
        .state()
        .mailbox_mut("Sent")
        .append_text("Sent note", "Sent body.\r\n");
    let account = mail.account.expect("an account");
    pollster::block_on(mail.client.sync_account(account)).unwrap();
    let (mut desktop, main) = mail.open();
    let app = &mut desktop.app;
    // Inbox rows keep showing the sender (Bob) and Bob's initial/avatar.
    app.wait_for_within("id:list >> text:Bob", WAIT).unwrap();
    app.wait_for_within("id:list >> text:B", WAIT).unwrap();
    app.press(&main.at("Sent")).unwrap();
    app.wait_for_within("Sent note", WAIT).unwrap();
    // Sent rows show the recipient (bob@example.com from append_text) without "To"
    // and use Bob's initial/avatar rather than the sender Alice's.
    app.wait_for_within("id:list >> text:bob@example.com", WAIT)
        .unwrap();
    app.wait_for_within("id:list >> text:B", WAIT).unwrap();
    assert!(app.screen().layout("id:list >> text:A").unwrap().is_none());
    assert!(
        app.screen()
            .layout("id:list >> text:Alice")
            .unwrap()
            .is_none()
    );
}

#[test]
fn message_rows_wrap_the_preview_and_put_date_above_time_on_the_right() {
    let body = "word ".repeat(80);
    let raw = format!(
        "From: Bob <bob@example.com>\r\nTo: alice@example.com\r\nSubject: Digest\r\n\
         Date: Sat, 17 Oct 2026 10:00:00 +0800\r\nMessage-ID: <digest@example.com>\r\n\
         \r\n{body}\r\n"
    );
    let mail = TestMail::start_with_previews(&[&raw]);
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for_within("Digest", WAIT).unwrap();
    app.wait_for_within("id:list >> id:snippet", WAIT).unwrap();
    app.wait_for_within("id:list >> id:row-date", WAIT).unwrap();
    app.wait_for_within("id:list >> id:row-time", WAIT).unwrap();

    let subject = bounds(app, "id:list >> text:Digest");
    let date = bounds(app, "id:list >> id:row-date >> nth=0");
    let time = bounds(app, "id:list >> id:row-time >> nth=0");
    assert!(date.origin.y.0 < time.origin.y.0, "{date:?} {time:?}");
    assert!(date.origin.x.0 > subject.origin.x.0, "{date:?} {subject:?}");

    let snippet_height = |app: &mut Headless| {
        app.wait(Duration::from_millis(30)).unwrap();
        app.screen()
            .layout("id:list >> id:snippet >> nth=0")
            .unwrap()
            .unwrap()
            .bounds
            .size
            .height
            .0
    };
    assert_eq!(shell::settings().preview_lines, 1);
    let one = snippet_height(app);
    assert!(one > 0.0);

    app.press_key("mod+,").unwrap();
    app.press("Reading").unwrap();
    app.press("label:2 lines").unwrap();
    wait_until("the preview setting is two lines", || {
        shell::settings().preview_lines == 2
    });
    app.press("Close").unwrap();
    app.wait_for_gone("id:settings", WAIT).unwrap();
    let two = snippet_height(app);
    assert!(two > one, "{one} then {two}");

    app.press_key("mod+,").unwrap();
    app.press("Reading").unwrap();
    app.press("label:3 lines").unwrap();
    wait_until("the preview setting is three lines", || {
        shell::settings().preview_lines == 3
    });
    app.press("Close").unwrap();
    app.wait_for_gone("id:settings", WAIT).unwrap();
    let three = snippet_height(app);
    assert!(three > two, "{two} then {three}");
}
