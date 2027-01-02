//! Serves the sample mail of the website's screenshots from the fake servers: one Gmail
//! account and one standard IMAP account, read from the JSON spec
//! `website/screenshots/spec.py` writes. Prints the ports as JSON, then runs until killed.
//!
//! ```sh
//! cargo run -p catmail-testkit --example sample-servers -- spec.json
//! ```
use base64::Engine;
use catmail_testkit::{FakeImap, FakeMailbox, FakeSmtp, ServerState, SmtpState};
use serde_json::Value;

fn text(value: &Value) -> &str {
    value.as_str().expect("a string")
}

fn texts(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .map(|items| items.iter().map(text).collect())
        .unwrap_or_default()
}

fn items(value: &Value) -> &[Value] {
    value.as_array().expect("an array")
}

fn fill(state: &mut ServerState, account: &Value) {
    for spec in items(&account["mailboxes"]) {
        let mut mailbox = FakeMailbox::new(text(&spec["name"]));
        if let Some(attribute) = spec["attribute"].as_str() {
            mailbox = mailbox.with_attribute(attribute);
        }
        state.mailboxes.push(mailbox);
    }
    for spec in items(&account["messages"]) {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(text(&spec["raw"]))
            .expect("base64");
        let mailbox = state.mailbox_mut(text(&spec["mailbox"]));
        let uid = mailbox.append(&raw, &texts(&spec["flags"]));
        let message = mailbox.message_mut(uid);
        message.internal_date = text(&spec["internal_date"]).to_owned();
        // Gmail's conversations are the server's: mail of one thread shares its id, and
        // the list groups nothing without it.
        if let Some(thread) = spec["thread"].as_u64() {
            message.gm_msgid = 1_000_000 + u64::from(uid);
            message.gm_thrid = 2_000_000 + thread;
        }
        let labels = texts(&spec["labels"]);
        if !labels.is_empty() {
            mailbox.set_labels(uid, &labels);
        }
    }
}

fn main() {
    let path = std::env::args().nth(1).expect("usage: sample-servers SPEC");
    let spec: Value = serde_json::from_str(&std::fs::read_to_string(path).expect("the spec file"))
        .expect("the spec as JSON");
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime")
        .block_on(serve(&spec));
}

async fn serve(spec: &Value) {
    let (gmail, standard) = (&spec["gmail"], &spec["standard"]);
    let login = |account: &Value| {
        (
            text(&account["user"]).to_owned(),
            text(&account["password"]).to_owned(),
        )
    };

    let (user, password) = login(gmail);
    let mut state = ServerState::gmail(&user, &password);
    fill(&mut state, gmail);
    let gmail_imap = FakeImap::start(state).await;
    let gmail_smtp = FakeSmtp::start(SmtpState::new(&user, &password)).await;

    let (user, password) = login(standard);
    let mut state = ServerState::new(&user, &password);
    fill(&mut state, standard);
    let standard_imap = FakeImap::start(state).await;
    let standard_smtp = FakeSmtp::start(SmtpState::new(&user, &password)).await;

    println!(
        "{}",
        serde_json::json!({
            "gmail_imap": gmail_imap.port(),
            "gmail_smtp": gmail_smtp.port(),
            "standard_imap": standard_imap.port(),
            "standard_smtp": standard_smtp.port(),
        })
    );
    // The servers run on this thread: whoever started us ends the process.
    std::future::pending::<()>().await;
}
