//! Headless tests for Settings › Agents: turning the MCP server on and the tokens agents
//! connect with.

use std::io::{Read, Write};
use std::net::TcpStream;

use super::{TestMail, WAIT, answer, asked};
use crate::shell;

/// The status line of an HTTP `initialize` request an agent sends to the MCP server on
/// `port` with the token `secret`.
fn agent_is_answered(port: u16, secret: &str) -> String {
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    write!(
        stream,
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {secret}\r\n\
         Accept: application/json, text/event-stream\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut answer = Vec::new();
    let mut buffer = [0; 512];
    // The status line is all that is asked for: the answer's body may be a stream.
    while !answer.contains(&b'\n') {
        match stream.read(&mut buffer).unwrap() {
            0 => break,
            n => answer.extend_from_slice(&buffer[..n]),
        }
    }
    let answer = String::from_utf8_lossy(&answer);
    answer.lines().next().unwrap_or_default().to_owned()
}

/// The text on screen that starts with `prefix`.
fn text_starting(app: &nsh_testing::Headless, prefix: &str) -> String {
    let texts = app.screen().texts();
    let found = texts.iter().find(|text| text.starts_with(prefix));
    let found = found.unwrap_or_else(|| panic!("no {prefix:?} in {texts:?}"));
    (*found).to_owned()
}

#[test]
fn turns_the_server_on_and_adds_and_removes_a_token() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let dir = tempfile::tempdir().unwrap();
    desktop.serve_agents_from(dir.path());
    // Any free port: tests running at once would meet on the default one.
    shell::update_settings(|s| s.mcp.port = 0);
    let app = &mut desktop.app;
    app.press_key("mod+,").unwrap();
    app.press("Agents").unwrap();
    let local = "http://127.0.0.1:";
    assert!(app.screen().matches("text:Add token").unwrap());
    assert!(
        !app.screen()
            .matches(r"text:/^http:\/\/127\.0\.0\.1:\d+\/mcp$/")
            .unwrap()
    );

    // On: the line under the switch says where agents connect.
    app.press("Let AI agents connect over MCP").unwrap();
    app.wait_for_within(r"text:/^http:\/\/127\.0\.0\.1:\d+\/mcp$/", WAIT)
        .unwrap();
    let address = text_starting(app, local);
    let port = address[local.len()..].trim_end_matches("/mcp");
    let port: u16 = port.parse().unwrap();
    assert!(agent_is_answered(port, "catmail_guessed").contains(" 401 "));

    // A token added shows once, fills in the commands below and lets an agent in.
    app.type_text("label:Token name", "Laptop").unwrap();
    app.press("Add token").unwrap();
    // Its row, which says what it may do and when it was made: the name alone is also
    // what the field holds until the token is there.
    app.wait_for_within("text:/^Read only · All accounts · /", WAIT)
        .unwrap();
    assert!(app.screen().shows("Laptop"));
    let secret = text_starting(app, "catmail_");
    let header = format!("Authorization: Bearer {secret}");
    let texts = app.screen().texts();
    assert!(texts.iter().any(|text| text.contains(&header)), "{texts:?}");
    let let_in = agent_is_answered(port, &secret);
    assert!(let_in.contains(" 200 "), "{let_in}");

    // Removed, once confirmed: the same agent is turned away.
    app.press("label:Remove token").unwrap();
    let question = asked(app);
    assert!(
        question.contains("Remove the token “Laptop”?"),
        "{question}"
    );
    answer(app, "Remove");
    app.wait_for_gone("text:Laptop", WAIT).unwrap();
    let texts = app.screen().texts();
    assert!(
        !texts.iter().any(|text| text.contains(&secret)),
        "{texts:?}"
    );
    assert!(agent_is_answered(port, &secret).contains(" 401 "));

    // Off again: nowhere to connect.
    app.press("Let AI agents connect over MCP").unwrap();
    app.wait_for_gone(&format!("text:{address}"), WAIT).unwrap();
}
