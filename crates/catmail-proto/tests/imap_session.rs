// `fetch_flags(&[1..=2], …)` is a UID set of one range, not a range meant to be collected.
#![allow(clippy::single_range_in_vec_init)]

use std::collections::HashMap;
use std::time::Duration;

use catmail_proto::Credentials;
use catmail_proto::TlsConfig;
use catmail_proto::imap::{ChangedFlags, CopyUid, Error, Items, Session, UidStatus, needs_charset};
use catmail_testkit::{FakeImap, FakeMailbox, ServerState, TestCert};
use catmail_types::{Flags, FolderRole, GmailLabel, SearchTerm, Security, ServerConfig};

const TIMEOUT: Duration = Duration::from_secs(10);

fn server(port: u16, security: Security) -> ServerConfig {
    ServerConfig {
        host: "127.0.0.1".into(),
        port,
        security,
    }
}

fn creds(password: &str) -> Credentials {
    Credentials::password("alice", password.into())
}

fn no_tls() -> TlsConfig {
    TlsConfig::with_roots_only([]).unwrap()
}

fn bearer(token: &str) -> Credentials {
    Credentials::bearer("alice@example.com", token.into())
}

async fn connect(fake: &FakeImap) -> Session {
    Session::connect(&server(fake.port(), Security::Plain), &no_tls(), TIMEOUT)
        .await
        .unwrap()
}

async fn login(fake: &FakeImap) -> Session {
    let mut session = connect(fake).await;
    session.login(&creds("pw")).await.unwrap();
    session
}

/// Text plus an attachment whose decoded name is not ASCII, so the fake server sends it
/// as a literal inside BODYSTRUCTURE.
const MULTIPART: &[u8] = b"From: Bob <bob@example.com>\r\n\
    Subject: second\r\n\
    Content-Type: multipart/mixed; boundary=\"b1\"\r\n\r\n\
    --b1\r\n\
    Content-Type: text/plain; charset=utf-8\r\n\r\n\
    See attached.\r\n\
    --b1\r\n\
    Content-Type: application/pdf; name=\"=?UTF-8?B?5oql5ZGKLnBkZg==?=\"\r\n\
    Content-Disposition: attachment; filename=\"=?UTF-8?B?5oql5ZGKLnBkZg==?=\"\r\n\
    Content-Transfer-Encoding: base64\r\n\r\n\
    JVBERi0xLjQK\r\n\
    --b1--\r\n";

fn sample_state() -> ServerState {
    let mut state = ServerState::new("alice", "pw");
    let inbox = state.inbox();
    inbox.uidvalidity = 42;
    let raw = "From: =?UTF-8?B?5byg5LiJ?= <zhang@example.com>\r\n\
               Subject: =?UTF-8?B?5L2g5aW9?=\r\n\
               X-Not-Requested: nope\r\n\r\nbody";
    inbox.append(raw.as_bytes(), &["\\Seen", "$Forwarded"]);
    inbox.append(MULTIPART, &[]);
    state
        .mailboxes
        .push(FakeMailbox::new("&XfJT0ZAB-").with_attribute("\\Sent"));
    state
        .mailboxes
        .push(FakeMailbox::new("Parent").with_attribute("\\Noselect"));
    state
}

#[tokio::test]
async fn reads_folders_and_messages() {
    let fake = FakeImap::start(sample_state()).await;
    let mut session = login(&fake).await;
    assert!(session.capabilities().has("condstore"));

    let mailboxes = session.list().await.unwrap();
    let names: Vec<_> = mailboxes.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["INBOX", "已发送", "Parent"]);
    assert_eq!(mailboxes[1].raw_name, "&XfJT0ZAB-");
    assert_eq!(mailboxes[1].special_use, Some(FolderRole::Sent));
    assert_eq!(mailboxes[0].delimiter, Some('/'));
    assert!(mailboxes[0].selectable && !mailboxes[2].selectable);

    let status = session.examine("INBOX").await.unwrap();
    assert_eq!(status.uidvalidity, 42);
    assert_eq!(status.uidnext, Some(3));
    assert_eq!(status.exists, 2);
    assert!(status.highest_modseq.is_some());

    assert_eq!(session.uid_search_all().await.unwrap(), [1, 2]);
    assert_eq!(session.uid_search_from(2).await.unwrap(), [2]);
    // `3:*` matches UID 2, the highest; it must not be reported as new.
    assert!(session.uid_search_from(3).await.unwrap().is_empty());
    // Likewise `1:1` returning more than UID 1 would be wrong.
    let flags = session
        .fetch_flags(&[1..=1], None, Items::Standard)
        .await
        .unwrap();
    assert_eq!(flags.iter().map(|f| f.uid).collect::<Vec<_>>(), [1]);
    let flags = session
        .fetch_flags(&[2..=9], None, Items::Standard)
        .await
        .unwrap();
    assert_eq!(flags.iter().map(|f| f.uid).collect::<Vec<_>>(), [2]);
    assert!(
        session
            .fetch_flags(&[3..=9], None, Items::Standard)
            .await
            .unwrap()
            .is_empty()
    );
    let messages = session
        .fetch_summaries(&[1, 2], Items::Standard)
        .await
        .unwrap();
    assert_eq!(messages.len(), 2);
    let first = &messages[0];
    assert_eq!(first.state.uid, 1);
    assert_eq!(first.state.flags, Flags::SEEN);
    assert_eq!(first.state.keywords, ["$Forwarded"]);
    assert_eq!(first.headers.subject.as_deref(), Some("你好"));
    assert_eq!(first.headers.from[0].name.as_deref(), Some("张三"));
    // 17-Oct-2026 09:30:01 +0800
    assert_eq!(first.internal_date, Some(1_792_200_601));
    assert!(first.state.modseq.is_some());
    assert!(!first.has_attachments);
    assert!(messages[1].has_attachments);

    let examined = session.examine("&XfJT0ZAB-").await.unwrap();
    assert_eq!(examined.exists, 0);
    assert!(session.uid_search_all().await.unwrap().is_empty());
    assert!(matches!(
        session.examine("Missing").await,
        Err(Error::Command { .. })
    ));
    session.logout().await;
}

#[tokio::test]
async fn changed_since_only_returns_changed_flags() {
    let fake = FakeImap::start(sample_state()).await;
    let mut session = login(&fake).await;
    let modseq = session.examine("INBOX").await.unwrap().highest_modseq;
    fake.state().inbox().set_flags(2, &["\\Flagged"]);

    let all = session
        .fetch_flags(&[1..=3], None, Items::Standard)
        .await
        .unwrap();
    assert_eq!(all.len(), 2);
    let changed = session
        .fetch_flags(&[1..=2], modseq, Items::Standard)
        .await
        .unwrap();
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].uid, 2);
    assert_eq!(changed[0].flags, Flags::FLAGGED);
}

#[tokio::test]
async fn works_without_condstore() {
    let mut state = sample_state();
    state.faults.condstore = false;
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    let status = session.examine("INBOX").await.unwrap();
    assert_eq!(status.highest_modseq, None);
    let flags = session
        .fetch_flags(&[1..=2], Some(1), Items::Standard)
        .await
        .unwrap();
    assert_eq!(flags.len(), 2, "no CHANGEDSINCE without CONDSTORE");
    assert!(flags.iter().all(|f| f.modseq.is_none()));
    assert!(
        !fake
            .state()
            .log
            .iter()
            .any(|c| c.line.contains("CONDSTORE"))
    );
}

#[tokio::test]
async fn tolerates_duplicate_reordered_and_unsolicited_responses() {
    let mut state = sample_state();
    state.faults.duplicate_fetch = true;
    state.faults.reverse_fetch = true;
    state.faults.unsolicited = true;
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();

    let messages = session
        .fetch_summaries(&[1, 2], Items::Standard)
        .await
        .unwrap();
    assert_eq!(
        messages.iter().map(|m| m.state.uid).collect::<Vec<_>>(),
        [1, 2]
    );
    let only = session
        .fetch_summaries(&[1], Items::Standard)
        .await
        .unwrap();
    assert_eq!(only.iter().map(|m| m.state.uid).collect::<Vec<_>>(), [1]);
    let flags = session
        .fetch_flags(&[1..=3], None, Items::Standard)
        .await
        .unwrap();
    assert_eq!(flags.iter().map(|f| f.uid).collect::<Vec<_>>(), [1, 2]);
}

#[tokio::test]
async fn reads_internaldate_with_a_one_digit_day() {
    // QQ Mail leaves out the space RFC 3501 puts before a one-digit day.
    let mut state = sample_state();
    state.inbox().message_mut(2).internal_date = "2-Oct-2026 08:13:27 +0800".into();
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();

    let messages = session
        .fetch_summaries(&[1, 2], Items::Standard)
        .await
        .unwrap();
    assert_eq!(
        messages.iter().map(|m| m.state.uid).collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(messages[1].internal_date, Some(1_790_900_007));
    assert!(
        messages[1].has_attachments,
        "the rest of the response is read too"
    );
}

#[tokio::test]
async fn dropped_connection_is_fatal() {
    let mut state = sample_state();
    state.faults.drop_on_fetch = Some(1);
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();
    let err = session
        .fetch_summaries(&[1, 2], Items::Standard)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Closed), "{err:?}");
    assert!(err.is_fatal());
}

#[tokio::test]
async fn rejects_wrong_password() {
    for auth_plain in [false, true] {
        let mut state = sample_state();
        state.faults.auth_plain = auth_plain;
        let fake = FakeImap::start(state).await;
        let mut session =
            Session::connect(&server(fake.port(), Security::Plain), &no_tls(), TIMEOUT)
                .await
                .unwrap();
        let err = session.login(&creds("wrong")).await.unwrap_err();
        assert!(matches!(err, Error::AuthFailed(_)), "{err:?}");
    }
}

#[tokio::test]
async fn authenticate_plain_and_non_ascii_login() {
    let mut state = ServerState::new("alice", "密码 \"pw\"");
    state.faults.auth_plain = true;
    let fake = FakeImap::start(state).await;
    let mut session = Session::connect(&server(fake.port(), Security::Plain), &no_tls(), TIMEOUT)
        .await
        .unwrap();
    session.login(&creds("密码 \"pw\"")).await.unwrap();
    assert!(
        fake.state()
            .log
            .iter()
            .any(|c| c.line.starts_with("AUTHENTICATE PLAIN"))
    );

    // LOGIN sends a non-ASCII password as a literal.
    let fake = FakeImap::start(ServerState::new("alice", "密码 \"pw\"")).await;
    let mut session = Session::connect(&server(fake.port(), Security::Plain), &no_tls(), TIMEOUT)
        .await
        .unwrap();
    session.login(&creds("密码 \"pw\"")).await.unwrap();
}

#[tokio::test]
async fn xoauth2_logs_in_with_an_access_token() {
    let mut state = ServerState::xoauth2("alice@example.com", "token");
    state.faults.auth_plain = true;
    let fake = FakeImap::start(state).await;
    let mut session = connect(&fake).await;
    session.login(&bearer("token")).await.unwrap();
    session.examine("INBOX").await.unwrap();
    let log = fake.state().log.clone();
    assert!(
        log.iter().any(|c| c.line.ends_with("AUTHENTICATE XOAUTH2")),
        "{log:?}"
    );
    assert!(!log.iter().any(|c| c.line.contains("PLAIN")), "{log:?}");
}

#[tokio::test]
async fn xoauth2_refusals_end_in_no() {
    // Exchange rejects XOAUTH2 immediately; Gmail sends the reason in a challenge first,
    // which an empty response completes (cancelling would yield BAD without the reason).
    for challenge in [false, true] {
        let mut state = ServerState::xoauth2("alice@example.com", "token");
        state.faults.xoauth2_challenge = challenge;
        let fake = FakeImap::start(state).await;
        let mut session = connect(&fake).await;
        let err = session.login(&bearer("expired")).await.unwrap_err();
        match &err {
            Error::AuthFailed(text) => assert!(text.contains("Invalid credentials"), "{text}"),
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn a_token_needs_xoauth2() {
    let mut state = ServerState::new("alice@example.com", "token");
    state.faults.auth_plain = true;
    let fake = FakeImap::start(state).await;
    let mut session = connect(&fake).await;
    let err = session.login(&bearer("token")).await.unwrap_err();
    assert!(matches!(err, Error::Unsupported("XOAUTH2")), "{err:?}");
    assert!(
        !fake
            .state()
            .log
            .iter()
            .any(|c| c.line.contains("AUTHENTICATE")),
        "the token isn't sent any other way"
    );
}

#[tokio::test]
async fn implicit_tls() {
    let cert = TestCert::generate();
    let fake = FakeImap::start_tls(sample_state(), &cert).await;
    let tls = TlsConfig::with_roots_only([cert.cert_der()]).unwrap();
    let mut session = Session::connect(&server(fake.port(), Security::Tls), &tls, TIMEOUT)
        .await
        .unwrap();
    session.login(&creds("pw")).await.unwrap();
    assert_eq!(session.list().await.unwrap().len(), 3);
}

#[tokio::test]
async fn untrusted_certificate_is_rejected() {
    let cert = TestCert::generate();
    let fake = FakeImap::start_tls(sample_state(), &cert).await;
    let other = TlsConfig::with_roots_only([TestCert::generate().cert_der()]).unwrap();
    let err = Session::connect(&server(fake.port(), Security::Tls), &other, TIMEOUT)
        .await
        .err()
        .expect("handshake must fail");
    assert!(matches!(err, Error::Io(_)), "{err:?}");
}

#[tokio::test]
async fn starttls_upgrades_before_credentials() {
    let cert = TestCert::generate();
    let fake = FakeImap::start_starttls(sample_state(), &cert).await;
    let tls = TlsConfig::with_roots_only([cert.cert_der()]).unwrap();
    let mut session = Session::connect(&server(fake.port(), Security::StartTls), &tls, TIMEOUT)
        .await
        .unwrap();
    assert!(
        !session.capabilities().has("STARTTLS"),
        "capabilities refreshed after TLS"
    );
    session.login(&creds("pw")).await.unwrap();
    session.examine("INBOX").await.unwrap();

    let log = fake.state().log.clone();
    let login = log.iter().find(|c| c.line.starts_with("LOGIN")).unwrap();
    assert!(login.tls, "credentials only travel over TLS");
}

#[tokio::test]
async fn starttls_ignores_plaintext_injection() {
    let cert = TestCert::generate();
    let mut state = sample_state();
    state.faults.inject_after_starttls = true;
    let fake = FakeImap::start_starttls(state, &cert).await;
    let tls = TlsConfig::with_roots_only([cert.cert_der()]).unwrap();
    // Failing the handshake is as acceptable as ignoring the bytes; trusting them is not.
    if let Ok(session) =
        Session::connect(&server(fake.port(), Security::StartTls), &tls, TIMEOUT).await
    {
        assert!(!session.capabilities().has("X-INJECTED"));
    }
}

#[tokio::test]
async fn mailbox_names_with_line_breaks_go_as_literals() {
    // Server-supplied mailbox names are passed through verbatim, so embedded CR LF bytes
    // must be sent as a literal rather than splitting the command into two.
    let name = "Inbox\r\nX";
    let mut state = sample_state();
    state.mailboxes.push(FakeMailbox::new(name));
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    let start = fake.state().log.len();
    session.examine(name).await.unwrap();

    // The fake server splits commands on raw line breaks unless sent as a literal, so a
    // single intact command confirms literal encoding.
    let lines = fake.commands_since(start);
    assert_eq!(lines, [format!("EXAMINE \"{name}\" (CONDSTORE)")]);
}

#[tokio::test]
async fn a_message_without_a_date_is_still_fetched() {
    // `INTERNALDATE NIL` isn't in the syntax; a server that sends it has no date to give.
    let mut state = sample_state();
    state.faults.no_internal_date = vec![2];
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();
    let start = fake.state().log.len();

    let messages = session
        .fetch_summaries(&[1, 2], Items::Standard)
        .await
        .unwrap();
    let dates: Vec<(u32, bool)> = messages
        .iter()
        .map(|m| (m.state.uid, m.internal_date.is_some()))
        .collect();
    assert_eq!(dates, [(1, true), (2, false)]);
    // Nothing was lost on the way, so nothing is asked for again.
    assert_eq!(fake.commands_since(start).len(), 1);
}

#[tokio::test]
async fn malformed_requested_items_make_answers_incomplete() {
    // The parser leaves out an item it can't read, and the missing item makes the answer
    // incomplete.
    let mut state = sample_state();
    state.faults.broken_flags = vec![2];
    state.faults.broken_bodystructure = vec![2];
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();

    let err = session
        .fetch_flags(&[1..=3], None, Items::Standard)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Incomplete("UID FETCH")), "{err:?}");
    assert!(!err.is_fatal(), "the connection is still usable");
    let err = session.fetch_structure(2).await.unwrap_err();
    assert!(matches!(err, Error::Incomplete("UID FETCH")), "{err:?}");
    assert!(session.fetch_structure(1).await.unwrap().is_some());
    assert_eq!(
        session
            .fetch_flags(&[1..=1], None, Items::Standard)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn a_malformed_bodystructure_is_asked_for_again_without() {
    let mut state = sample_state();
    state.faults.broken_bodystructure = vec![2];
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();
    let start = fake.state().log.len();

    let messages = session
        .fetch_summaries(&[1, 2], Items::Standard)
        .await
        .unwrap();
    let second = messages
        .iter()
        .find(|m| m.state.uid == 2)
        .expect("not hidden");
    assert!(
        !second.has_attachments,
        "unknown until the body is downloaded"
    );
    let fetches = fake.commands_since(start);
    assert_eq!(fetches.len(), 2, "{fetches:?}");
    assert!(
        fetches[1].starts_with("UID FETCH 2 ") && !fetches[1].contains("BODYSTRUCTURE"),
        "{fetches:?}"
    );
}

#[tokio::test]
async fn servers_with_only_imap4rev2() {
    // A capability list doesn't have to hold IMAP4rev1.
    for auth_plain in [false, true] {
        let mut state = sample_state();
        state.faults.imap4rev2_only = true;
        state.faults.auth_plain = auth_plain;
        let fake = FakeImap::start(state).await;
        let mut session = login(&fake).await;
        assert!(session.capabilities().has("IMAP4rev2"));
        assert!(session.capabilities().has("IDLE"));
        let logged_in = fake
            .state()
            .log
            .iter()
            .map(|c| c.line.clone())
            .collect::<Vec<_>>();
        assert_eq!(
            logged_in
                .iter()
                .any(|l| l.starts_with("AUTHENTICATE PLAIN")),
            auth_plain,
            "{logged_in:?}"
        );
        assert!(!session.list().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn starttls_is_required_when_configured() {
    let fake = FakeImap::start(sample_state()).await;
    let err = Session::connect(&server(fake.port(), Security::StartTls), &no_tls(), TIMEOUT)
        .await
        .err()
        .expect("must not fall back to plaintext");
    assert!(matches!(err, Error::Unsupported("STARTTLS")), "{err:?}");
    assert!(!fake.state().log.iter().any(|c| c.line.starts_with("LOGIN")));
}

#[tokio::test]
async fn unparsable_lines_make_authoritative_answers_fail() {
    // LIST, SEARCH, and flag FETCH must be complete; dropping a line would look like a
    // deleted folder, expunged messages, or missing flag updates.
    let garbled = |pattern: &'static str| async move {
        let mut state = sample_state();
        state.faults.garble = Some(pattern.into());
        let fake = FakeImap::start(state).await;
        let session = login(&fake).await;
        (fake, session)
    };
    let check = |err: Error, command: &str| {
        assert!(
            matches!(err, Error::Incomplete(c) if c == command),
            "{err:?}"
        );
        assert!(!err.is_fatal(), "the connection is still usable");
    };

    let (_fake, mut session) = garbled("* LIST").await;
    check(session.list().await.unwrap_err(), "LIST");

    // Left out rather than garbled: only the missing INBOX gives it away, since the
    // user does have one.
    let mut state = sample_state();
    state.faults.omit = Some("INBOX".into());
    let fake = FakeImap::start(state).await;
    check(login(&fake).await.list().await.unwrap_err(), "LIST");

    // A user without INBOX: the same listing is complete (RFC 3501 §6.3.8).
    let mut state = sample_state();
    state.mailboxes.retain(|m| m.name != "INBOX");
    let fake = FakeImap::start(state).await;
    let listed = login(&fake).await.list().await.unwrap();
    assert!(!listed.is_empty() && listed.iter().all(|m| m.raw_name != "INBOX"));

    let (_fake, mut session) = garbled("* SEARCH").await;
    session.examine("INBOX").await.unwrap();
    check(session.uid_search_all().await.unwrap_err(), "UID SEARCH");

    let (_fake, mut session) = garbled("FETCH (UID 2 FLAGS").await;
    session.examine("INBOX").await.unwrap();
    check(
        session
            .fetch_flags(&[1..=3], None, Items::Standard)
            .await
            .unwrap_err(),
        "UID FETCH",
    );

    // Summary FETCH retries missing UIDs without BODYSTRUCTURE (which commonly causes
    // parse failures). UIDs still missing afterward (such as nonexistent UID 9) stay absent
    // and the caller handles the gap.
    let (fake, mut session) = garbled("FETCH (UID 1 ").await;
    session.examine("INBOX").await.unwrap();
    let start = fake.state().log.len();
    let messages = session
        .fetch_summaries(&[1, 2, 9], Items::Standard)
        .await
        .unwrap();
    let mut uids: Vec<u32> = messages.iter().map(|m| m.state.uid).collect();
    uids.sort_unstable();
    assert_eq!(uids, [1, 2]);
    let fetches = fake.commands_since(start);
    assert_eq!(fetches.len(), 2, "{fetches:?}");
    assert!(fetches[0].contains("BODYSTRUCTURE"), "{fetches:?}");
    assert!(
        fetches[1].starts_with("UID FETCH 1,9 ") && !fetches[1].contains("BODYSTRUCTURE"),
        "{fetches:?}"
    );

    // Without a lost line, a missing message is simply gone: no second FETCH.
    let start = fake.state().log.len();
    let messages = session
        .fetch_summaries(&[2, 9], Items::Standard)
        .await
        .unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(fake.state().log.len(), start + 1);
}

#[tokio::test]
async fn examine_requires_a_complete_answer() {
    for (garble, omit, expect_incomplete) in [
        (Some(" EXISTS"), None, true),
        (None, Some(" EXISTS"), false),
        (None, Some("UIDVALIDITY"), false),
    ] {
        let mut state = sample_state();
        state.faults.garble = garble.map(String::from);
        state.faults.omit = omit.map(String::from);
        let fake = FakeImap::start(state).await;
        let mut session = login(&fake).await;
        let err = session.examine("INBOX").await.unwrap_err();
        if expect_incomplete {
            assert!(matches!(err, Error::Incomplete("EXAMINE")), "{err:?}");
        } else {
            assert!(matches!(err, Error::Command { .. }), "{err:?}");
        }
        assert!(!err.is_fatal(), "only this folder fails");
        // Clear selection state so mailbox-dependent commands cannot run on stale state.
        assert!(session.uid_search_all().await.is_err());
        assert_eq!(session.examined("INBOX", 1), None);
    }
}

#[tokio::test]
async fn examined_names_only_the_mailbox_open_read_only() {
    let fake = FakeImap::start(sample_state()).await;
    let mut session = login(&fake).await;
    assert_eq!(session.examined("INBOX", 1), None);

    let status = session.examine("INBOX").await.unwrap();
    assert_eq!(session.examined("INBOX", 1), Some(status.uidvalidity));
    assert_eq!(session.examined("Archive", 1), None);
    session.noop().await.unwrap();
    assert_eq!(session.examined("INBOX", 1), Some(status.uidvalidity));

    session.select("INBOX").await.unwrap();
    assert_eq!(session.examined("INBOX", 1), None);
}

#[tokio::test]
async fn examined_mailbox_is_the_one_open_read_only() {
    let fake = FakeImap::start(sample_state()).await;
    let mut session = login(&fake).await;
    assert_eq!(session.examined_mailbox(), None);

    let status = session.examine("INBOX").await.unwrap();
    assert_eq!(
        session.examined_mailbox(),
        Some(("INBOX", status.uidvalidity))
    );
    // Not one that failed to open: the server has none open then.
    assert!(session.examine("Missing").await.is_err());
    assert_eq!(session.examined_mailbox(), None);
    // Nor an empty one: nothing asked of it would bring news of mail arriving.
    fake.state().mailboxes.push(FakeMailbox::new("Empty"));
    session.examine("Empty").await.unwrap();
    assert_eq!(session.examined_mailbox(), None);

    session.select("INBOX").await.unwrap();
    assert_eq!(session.examined_mailbox(), None);
}

#[tokio::test]
async fn examined_leaves_out_messages_that_arrived_since() {
    let fake = FakeImap::start(sample_state()).await;
    let mut session = login(&fake).await;
    let status = session.examine("INBOX").await.unwrap();
    let uid = fake.state().inbox().append_simple("New");
    assert_eq!(status.uidnext, Some(uid));

    // Fetched there, it isn't found: the session wasn't told of it yet.
    assert_eq!(session.examined("INBOX", uid - 1), Some(status.uidvalidity));
    assert_eq!(session.examined("INBOX", uid), None);
    assert_eq!(session.fetch_raw(uid).await.unwrap(), None);

    // Opened again, it is in.
    let status = session.examine("INBOX").await.unwrap();
    assert_eq!(session.examined("INBOX", uid), Some(status.uidvalidity));
    assert!(session.fetch_raw(uid).await.unwrap().is_some());
}

#[tokio::test]
async fn merges_fetch_responses_split_across_lines() {
    let mut state = sample_state();
    state.faults.split_fetch = true;
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();
    let messages = session
        .fetch_summaries(&[1, 2], Items::Standard)
        .await
        .unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].state.flags, Flags::SEEN);
    assert_eq!(messages[0].state.keywords, ["$Forwarded"]);
    assert!(messages[0].state.modseq.is_some());
    assert_eq!(messages[0].headers.subject.as_deref(), Some("你好"));
}

#[tokio::test]
async fn preauth_skips_login() {
    let mut state = sample_state();
    state.faults.preauth = true;
    let fake = FakeImap::start(state).await;
    let mut session = Session::connect(&server(fake.port(), Security::Plain), &no_tls(), TIMEOUT)
        .await
        .unwrap();
    session.login(&creds("pw")).await.unwrap();
    assert_eq!(session.list().await.unwrap().len(), 3);
    assert!(!fake.state().log.iter().any(|c| c.line.starts_with("LOGIN")));
}

#[tokio::test]
async fn introduces_itself_to_servers_that_ask() {
    for preauth in [false, true] {
        let mut state = sample_state();
        state.faults.require_id = true;
        state.faults.preauth = preauth;
        let fake = FakeImap::start(state).await;
        let mut session = login(&fake).await;
        let status = session.examine("INBOX").await.unwrap();
        assert_eq!(status.uidvalidity, 42);
        let version = env!("CARGO_PKG_VERSION");
        let state = fake.state();
        let ids: Vec<_> = state
            .log
            .iter()
            .filter(|c| c.line.starts_with("ID"))
            .collect();
        assert_eq!(ids.len(), 1, "preauth: {preauth}");
        assert_eq!(
            ids[0].line,
            format!(r#"ID ("name" "catmail" "version" "{version}")"#)
        );
    }

    // Not to a server that doesn't take it.
    let mut state = sample_state();
    state.faults.id = false;
    let fake = FakeImap::start(state).await;
    login(&fake).await;
    assert_eq!(fake.state().received("ID"), 0);
}

#[tokio::test]
async fn a_refused_or_unreadable_id_answer_is_ignored() {
    for (refusal, garble) in [(Some("Not now"), None), (None, Some("* ID"))] {
        let mut state = sample_state();
        state.faults.id_refusal = refusal.map(String::from);
        state.faults.garble = garble.map(String::from);
        let fake = FakeImap::start(state).await;
        let mut session = login(&fake).await;
        assert_eq!(fake.state().received("ID"), 1);
        assert_eq!(session.list().await.unwrap().len(), 3);
    }
}

#[tokio::test]
async fn fetches_bodies_without_marking_them_seen() {
    let fake = FakeImap::start(sample_state()).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();

    assert_eq!(session.fetch_raw(2).await.unwrap().unwrap(), MULTIPART);
    assert_eq!(session.fetch_raw(99).await.unwrap(), None);

    let structure = session.fetch_structure(2).await.unwrap().unwrap();
    assert_eq!(structure.text_sections(1_000), ["1"]);
    let fetched = session
        .fetch_sections(2, &["1".into(), "2".into(), "7".into()])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fetched["1"], b"See attached.");
    assert_eq!(fetched["2"], b"JVBERi0xLjQK");
    assert!(
        !fetched.contains_key("7"),
        "NIL for a section that doesn't exist"
    );

    let content = structure.content(&fetched);
    assert_eq!(content.text.as_deref(), Some("See attached."));
    assert_eq!(content.parts[0].filename.as_deref(), Some("报告.pdf"));
    assert_eq!(content.parts[0].data.as_deref(), Some(&b"%PDF-1.4\n"[..]));
    assert_eq!(session.fetch_structure(99).await.unwrap(), None);

    let sent = fake.state().log.len();
    assert_eq!(
        session.fetch_sections(2, &[]).await.unwrap(),
        Some(HashMap::new())
    );
    assert_eq!(fake.state().log.len(), sent, "nothing to ask for");

    let log = fake.state().log.clone();
    let fetches: Vec<_> = log.iter().filter(|c| c.line.contains("FETCH")).collect();
    assert!(
        fetches.iter().all(|c| !c.line.contains("BODY[")),
        "{fetches:?}"
    );
    assert!(fetches.iter().any(|c| c.line.contains("BODY.PEEK[2]")));
    assert!(fetches.iter().any(|c| c.line.contains("BODY.PEEK[]")));
}

#[tokio::test]
async fn appends_and_finds_by_message_id() {
    let mut state = sample_state();
    state.faults.reject_appends = 1;
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    let raw = b"From: alice@example.com\r\nMessage-ID: <sent.1@example.com>\r\n\r\nhi\r\n";

    let err = session
        .append("&XfJT0ZAB-", Flags::SEEN, raw)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Command { .. }), "{err:?}");
    assert!(!err.is_fatal());

    let appended = session
        .append("&XfJT0ZAB-", Flags::SEEN, raw)
        .await
        .unwrap();
    assert_eq!(appended, Some((1, 1)), "APPENDUID");
    {
        let mut state = fake.state();
        let sent = state.mailbox_mut("&XfJT0ZAB-");
        assert_eq!(sent.messages[0].raw, raw, "stored byte for byte");
        assert_eq!(sent.messages[0].flags, ["\\Seen"]);
    }

    session.examine("&XfJT0ZAB-").await.unwrap();
    assert_eq!(
        session
            .uid_search_message_id("sent.1@example.com")
            .await
            .unwrap(),
        [1]
    );
    assert!(
        session
            .uid_search_message_id("sent.2@example.com")
            .await
            .unwrap()
            .is_empty()
    );

    fake.state().faults.uidplus = false;
    let mut session = login(&fake).await;
    assert_eq!(
        session.append("INBOX", Flags::empty(), raw).await.unwrap(),
        None
    );
    let err = session
        .append("Missing", Flags::empty(), raw)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Command { .. }), "{err:?}");
}

#[tokio::test]
async fn a_message_imap_cant_carry_is_not_sent() {
    let fake = FakeImap::start(sample_state()).await;
    let mut session = login(&fake).await;
    let err = session
        .append("INBOX", Flags::empty(), b"Subject: x\r\n\r\na\0b\r\n")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidInput(_)), "{err:?}");
    assert!(!err.is_fatal());
    assert_eq!(fake.state().received("APPEND"), 0);
    // The connection is as it was.
    session.examine("INBOX").await.unwrap();
}

#[tokio::test]
async fn literals_wait_for_the_server_only_where_it_asks() {
    let small = b"Subject: small\r\n\r\nhi\r\n".to_vec();
    let mut large = b"Subject: large\r\n\r\n".to_vec();
    large.extend(b"0123456789abcdef\r\n".repeat(400));
    assert!(large.len() > 4096);
    // (LITERAL+, LITERAL-) → how many of the two messages wait for `+`.
    for (plus, minus, waits) in [(false, false, 2), (false, true, 1), (true, false, 0)] {
        let mut state = sample_state();
        (state.faults.literal_plus, state.faults.literal_minus) = (plus, minus);
        let fake = FakeImap::start(state).await;
        let mut session = login(&fake).await;
        for raw in [&small, &large] {
            session.append("INBOX", Flags::empty(), raw).await.unwrap();
        }
        let state = fake.state();
        assert_eq!(
            state.synchronized_literals, waits,
            "LITERAL+ {plus}, LITERAL- {minus}"
        );
        let messages = &state.mailboxes[0].messages;
        let stored = messages[messages.len() - 2..].iter().map(|m| &m.raw[..]);
        assert!(stored.eq([&small[..], &large[..]]), "stored byte for byte");
    }
}

#[tokio::test]
async fn append_refused_before_the_message_is_a_refusal() {
    let mut state = sample_state();
    state.faults.reject_append_literal = true;
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    let raw = b"Subject: x\r\n\r\nhi\r\n";
    let err = tokio::time::timeout(
        Duration::from_secs(5),
        session.append("&XfJT0ZAB-", Flags::SEEN, raw),
    )
    .await
    .expect("answered at once")
    .unwrap_err();
    assert!(matches!(err, Error::Command { .. }), "{err:?}");
    assert!(!err.is_fatal(), "the message was never sent");
    // The command is over: the connection goes on.
    session.examine("INBOX").await.unwrap();
}

/// INBOX with UIDs 1..=3, and an Archive.
fn three_messages() -> ServerState {
    let mut state = ServerState::new("alice", "pw");
    for subject in ["a", "b", "c"] {
        state.inbox().append_simple(subject);
    }
    let mut archive = FakeMailbox::new("Archive");
    archive.uidvalidity = 9;
    archive.append_simple("old");
    state.mailboxes.push(archive);
    state
}

fn uids(fake: &FakeImap, mailbox: &str) -> Vec<(u32, Vec<String>)> {
    fake.state()
        .mailbox_mut(mailbox)
        .messages
        .iter()
        .map(|m| (m.uid, m.flags.clone()))
        .collect()
}

#[tokio::test]
async fn changes_flags_moves_and_deletes() {
    let fake = FakeImap::start(three_messages()).await;
    let mut session = login(&fake).await;

    // EXAMINE is read-only; the session doesn't even ask.
    session.examine("INBOX").await.unwrap();
    let err = session
        .uid_store(&[1], Flags::SEEN, Flags::empty())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Protocol(_)), "{err}");

    let status = session.select("INBOX").await.unwrap();
    assert_eq!(status.exists, 3);
    fake.state().inbox().set_flags(2, &["\\Flagged"]);
    session
        .uid_store(&[1, 2, 99], Flags::SEEN, Flags::FLAGGED)
        .await
        .unwrap();
    assert_eq!(
        uids(&fake, "INBOX"),
        [
            (1, vec!["\\Seen".into()]),
            (2, vec!["\\Seen".into()]),
            (3, vec![])
        ]
    );

    assert_eq!(
        session.status("Archive").await.unwrap(),
        UidStatus {
            uidvalidity: Some(9),
            uidnext: Some(2)
        }
    );
    // NetEase returns an empty STATUS response; the caller falls back cleanly.
    fake.state().faults.bare_status = true;
    assert_eq!(
        session.status("Archive").await.unwrap(),
        UidStatus::default()
    );
    fake.state().faults.bare_status = false;
    assert_eq!(session.last_uid().await.unwrap(), Some(3));
    let copied = session.uid_move(&[2, 3], "Archive").await.unwrap();
    assert_eq!(
        copied,
        Some(CopyUid {
            uidvalidity: 9,
            uids: vec![(2, 2), (3, 3)]
        })
    );
    assert_eq!(uids(&fake, "INBOX"), [(1, vec!["\\Seen".into()])]);
    assert_eq!(uids(&fake, "Archive")[1], (2, vec!["\\Seen".into()]));

    session.uid_delete(&[1]).await.unwrap();
    assert!(uids(&fake, "INBOX").is_empty());
    // EXISTS followed the expunges, so a search knows the mailbox is empty.
    assert!(session.uid_search_all().await.unwrap().is_empty());
    let log = fake
        .state()
        .log
        .iter()
        .map(|c| c.line.clone())
        .collect::<Vec<_>>();
    assert!(log.contains(&"UID MOVE 2:3 Archive".to_owned()), "{log:?}");
    assert!(log.contains(&"UID EXPUNGE 1".to_owned()), "{log:?}");
}

#[tokio::test]
async fn ignores_a_copyuid_naming_more_uids_than_were_moved() {
    let fake = FakeImap::start(three_messages()).await;
    let mut session = login(&fake).await;
    session.select("INBOX").await.unwrap();

    // Expanded, these ranges would be two 16 GiB vectors: the process would abort.
    fake.state().faults.forged_copyuid = Some("9 1:4294967295 1:4294967295".into());
    assert_eq!(session.uid_move(&[1], "Archive").await.unwrap(), None);
    // The sets pair up, but name UIDs that weren't asked for.
    fake.state().faults.forged_copyuid = Some("9 2:3 5:6".into());
    assert_eq!(session.uid_copy(&[2], "Archive").await.unwrap(), None);
    // Within bounds, a range is paired in order, whichever end comes first.
    fake.state().faults.forged_copyuid = Some("9 3:2 7,6".into());
    assert_eq!(
        session.uid_copy(&[2, 3], "Archive").await.unwrap(),
        Some(CopyUid {
            uidvalidity: 9,
            uids: vec![(2, 7), (3, 6)]
        })
    );
}

#[tokio::test]
async fn copies_and_deletes_without_move_or_uidplus() {
    let mut state = three_messages();
    state.faults.move_command = false;
    state.faults.uidplus = false;
    // Someone else marked 3 deleted; without UIDPLUS the expunge takes it along.
    state.inbox().set_flags(3, &["\\Deleted"]);
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.select("INBOX").await.unwrap();

    let err = session.uid_move(&[1], "Archive").await.unwrap_err();
    assert!(matches!(err, Error::Unsupported("MOVE")), "{err}");
    assert_eq!(session.uid_copy(&[1], "Archive").await.unwrap(), None);
    session.uid_delete(&[1]).await.unwrap();
    assert_eq!(uids(&fake, "INBOX"), [(2, vec![])]);
    assert_eq!(uids(&fake, "Archive").len(), 2);
    let log = fake
        .state()
        .log
        .iter()
        .map(|c| c.line.clone())
        .collect::<Vec<_>>();
    assert!(
        log.ends_with(&[
            "UID COPY 1 Archive".into(),
            "UID SEARCH UID 1".into(),
            "UID STORE 1 +FLAGS.SILENT (\\Deleted)".into(),
            "EXPUNGE".into()
        ]),
        "{log:?}"
    );
}

/// Replaying a delete after it already succeeded (for example, after restoring a backup
/// or crashing mid-op) finds the UIDs gone; running `EXPUNGE` anyway would purge messages
/// marked `\Deleted` by another client.
#[tokio::test]
async fn a_delete_of_messages_already_gone_expunges_nothing_without_uidplus() {
    let mut state = three_messages();
    state.faults.uidplus = false;
    state.inbox().set_flags(3, &["\\Deleted"]);
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.select("INBOX").await.unwrap();

    session.uid_delete(&[7, 8]).await.unwrap();
    assert_eq!(uids(&fake, "INBOX").len(), 3);
    let sent = |fake: &FakeImap, name: &str| {
        let state = fake.state();
        state.log.iter().any(|c| c.line.starts_with(name))
    };
    assert!(!sent(&fake, "EXPUNGE") && !sent(&fake, "UID STORE"));

    // With one of them still there it is as ever.
    session.uid_delete(&[2, 7]).await.unwrap();
    assert_eq!(uids(&fake, "INBOX"), [(1, vec![])]);
}

#[tokio::test]
async fn refused_changes_leave_the_connection_usable() {
    let mut state = three_messages();
    state.faults.refuse_changes = Some("[CANNOT] Permission denied".into());
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.select("INBOX").await.unwrap();
    let err = session.uid_move(&[1], "Archive").await.unwrap_err();
    assert!(
        matches!(err, Error::Command { .. }) && !err.is_fatal(),
        "{err}"
    );
    let err = session.uid_move(&[1], "Nowhere").await.unwrap_err();
    assert!(matches!(err, Error::Command { .. }), "{err}");
    assert_eq!(session.uid_search_all().await.unwrap(), [1, 2, 3]);
}

/// Runs IDLE until the server reports a change, making `change` once the server has
/// received the `n`-th IDLE.
async fn idle_while(
    fake: &FakeImap,
    session: &mut Session,
    n: usize,
    change: impl FnOnce(&mut ServerState),
) -> catmail_proto::imap::Result<Option<ChangedFlags>> {
    let (result, ()) = tokio::join!(session.idle(std::future::pending(), TIMEOUT), async {
        fake.wait_until(|st| st.received("IDLE") >= n).await;
        change(&mut fake.state());
    });
    result
}

#[tokio::test]
async fn idle_reports_changes_until_stopped() {
    let fake = FakeImap::start(three_messages()).await;
    let mut session = login(&fake).await;
    assert!(session.can_idle());
    session.examine("INBOX").await.unwrap();

    // New mail.
    let arrive = |st: &mut ServerState| {
        st.inbox().append_simple("four");
    };
    let changed = idle_while(&fake, &mut session, 1, arrive).await.unwrap();
    assert_eq!(changed, Some(ChangedFlags::default()));
    assert_eq!(session.uid_search_all().await.unwrap(), [1, 2, 3, 4]);

    // Another client's flag change, then an expunge.
    session.examine("INBOX").await.unwrap();
    let flag = |st: &mut ServerState| st.inbox().set_flags(2, &["\\Seen"]);
    let changed = idle_while(&fake, &mut session, 2, flag).await.unwrap();
    // With CONDSTORE, MODSEQs tell which.
    assert_eq!(changed, Some(ChangedFlags::Unknown));
    session.examine("INBOX").await.unwrap();
    let expunge = |st: &mut ServerState| st.inbox().expunge(1);
    let changed = idle_while(&fake, &mut session, 3, expunge).await.unwrap();
    assert_eq!(changed, Some(ChangedFlags::default()));

    // Nothing happens: `stop` or `max` ends it, and the connection goes on.
    session.examine("INBOX").await.unwrap();
    let stop = tokio::time::sleep(Duration::from_millis(50));
    assert_eq!(session.idle(stop, TIMEOUT).await.unwrap(), None);
    let max = Duration::from_millis(50);
    assert_eq!(
        session.idle(std::future::pending(), max).await.unwrap(),
        None
    );
    assert_eq!(session.uid_search_all().await.unwrap(), [2, 3, 4]);
    assert_eq!(fake.state().received("DONE"), 0, "DONE is not a command");
    assert_eq!(fake.state().received("IDLE"), 5);
}

#[tokio::test]
async fn idle_names_messages_with_changed_flags_by_uid() {
    let mut state = three_messages();
    state.faults.condstore = false;
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();

    // Reported as `* 2 FETCH` after `* 1 EXPUNGE`: UID 3.
    let change = |st: &mut ServerState| {
        st.inbox().expunge(1);
        st.inbox().set_flags(3, &["\\Seen"]);
    };
    let changed = idle_while(&fake, &mut session, 1, change).await.unwrap();
    assert_eq!(changed, Some(ChangedFlags::Uids(vec![3])));
    // The answer to our own FETCH is no change.
    session.examine("INBOX").await.unwrap();
    session
        .fetch_flags(&[1..=3], None, Items::Standard)
        .await
        .unwrap();
    assert_eq!(session.poll().await.unwrap(), None);

    // A line it can't parse might have been anything.
    session.examine("INBOX").await.unwrap();
    fake.state().faults.garble_idle = true;
    let changed = session.idle(std::future::pending(), TIMEOUT).await.unwrap();
    assert_eq!(changed, Some(ChangedFlags::Unknown));
}

#[tokio::test]
async fn idle_returns_at_once_for_changes_reported_earlier() {
    let fake = FakeImap::start(three_messages()).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();
    fake.state().inbox().append_simple("four");
    // The server mentions the new message in passing, with the answer to the SEARCH.
    assert_eq!(session.uid_search_all().await.unwrap(), [1, 2, 3, 4]);
    let changed = session.idle(std::future::pending(), TIMEOUT).await.unwrap();
    assert_eq!(changed, Some(ChangedFlags::default()));
    assert_eq!(fake.state().received("IDLE"), 0);

    // Opening the mailbox again starts afresh.
    session.examine("INBOX").await.unwrap();
    let stop = tokio::time::sleep(Duration::from_millis(50));
    assert_eq!(session.idle(stop, TIMEOUT).await.unwrap(), None);
}

#[tokio::test]
async fn idle_ends_with_the_connection() {
    let fake = FakeImap::start(three_messages()).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();
    let drop = ServerState::drop_open_connections;
    let err = idle_while(&fake, &mut session, 1, drop).await.unwrap_err();
    assert!(err.is_disconnected(), "{err:?}");

    // A new UIDVALIDITY ends it with BYE.
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();
    let reset = |st: &mut ServerState| st.inbox().reset_uidvalidity(9);
    let err = idle_while(&fake, &mut session, 2, reset).await.unwrap_err();
    assert!(matches!(err, Error::Bye(_)), "{err:?}");
}

#[tokio::test]
async fn idle_needs_server_support() {
    let mut state = three_messages();
    state.faults.idle = false;
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();
    assert!(!session.can_idle());
    let err = session
        .idle(std::future::pending(), TIMEOUT)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Unsupported("IDLE")), "{err:?}");
}

#[tokio::test]
async fn poll_reports_changes_and_changed_flags() {
    let mut state = three_messages();
    state.faults.condstore = false;
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    // Plain NOOP works without a mailbox selected; `poll` needs one.
    session.noop().await.unwrap();
    assert!(matches!(session.poll().await, Err(Error::Protocol(_))));

    session.examine("INBOX").await.unwrap();
    assert_eq!(session.poll().await.unwrap(), None);

    // Plain NOOP (used by the connection pool) skips the FETCH (UID) round-trip even
    // when flags changed on a server without CONDSTORE.
    fake.state().inbox().set_flags(1, &["\\Flagged"]);
    let start = fake.state().log.len();
    session.noop().await.unwrap();
    assert_eq!(fake.commands_since(start), ["NOOP"]);

    // New mail.
    session.examine("INBOX").await.unwrap();
    fake.state().inbox().append_simple("four");
    assert_eq!(session.poll().await.unwrap(), Some(ChangedFlags::default()));

    // Expunge and flag change: resolved by UID.
    session.examine("INBOX").await.unwrap();
    {
        let mut st = fake.state();
        st.inbox().expunge(1);
        st.inbox().set_flags(3, &["\\Seen"]);
    }
    let changed = session.poll().await.unwrap();
    assert_eq!(changed, Some(ChangedFlags::Uids(vec![3])));

    // With CONDSTORE, MODSEQs tell which flags changed, so no extra FETCH is sent.
    let fake = FakeImap::start(three_messages()).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();
    fake.state().inbox().set_flags(2, &["\\Seen"]);
    let start = fake.state().log.len();
    assert_eq!(session.poll().await.unwrap(), Some(ChangedFlags::Unknown));
    assert_eq!(fake.commands_since(start), ["NOOP"]);
}

/// Gmail with "one" (UID 1 in All Mail, INBOX, Important and Work; starred) and "two"
/// (UID 2, Work and a label hidden from IMAP).
fn gmail_state() -> ServerState {
    let mut state = ServerState::gmail("alice", "pw");
    state.mailboxes.push(FakeMailbox::new("Work"));
    let all_mail = state.all_mail();
    all_mail.uidvalidity = 7;
    let one = all_mail.append_simple("one");
    all_mail.set_flags(one, &["\\Flagged"]);
    all_mail.set_labels(one, &["\\Inbox", "\\Important", "Work"]);
    let two = all_mail.append_simple("two");
    all_mail.set_labels(two, &["Work", "Hidden"]);
    state
}

fn labels(fake: &FakeImap, mailbox: &str) -> Vec<(u32, u64, Vec<String>)> {
    fake.state()
        .mailbox_mut(mailbox)
        .messages
        .iter()
        .map(|m| (m.uid, m.gm_msgid, m.labels.clone()))
        .collect()
}

fn user(name: &str) -> GmailLabel {
    GmailLabel::user(name, name)
}

#[tokio::test]
async fn fetches_gmail_ids_and_labels() {
    let fake = FakeImap::start(gmail_state()).await;
    let mut session = login(&fake).await;
    assert!(session.is_gmail());
    let roles: Vec<_> = session
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|m| (m.raw_name, m.special_use))
        .collect();
    assert!(roles.contains(&("[Gmail]/Important".into(), Some(FolderRole::Important))));
    assert!(roles.contains(&("[Gmail]/All Mail".into(), Some(FolderRole::All))));

    session.examine("[Gmail]/All Mail").await.unwrap();
    let ids = labels(&fake, "[Gmail]/All Mail");
    let messages = session
        .fetch_summaries(&[1, 2], Items::Gmail)
        .await
        .unwrap();
    let got: Vec<_> = messages
        .iter()
        .map(|m| (m.gm_msgid, m.gm_thrid, m.state.labels.clone()))
        .collect();
    let first = [
        GmailLabel::System(FolderRole::Inbox),
        GmailLabel::System(FolderRole::Important),
        user("Work"),
    ];
    assert_eq!(
        got,
        [
            (Some(ids[0].1), Some(ids[0].1), Some(first.to_vec())),
            (
                Some(ids[1].1),
                Some(ids[1].1),
                Some(vec![user("Work"), user("Hidden")])
            ),
        ],
        "Starred is \\Flagged, not a label"
    );
    assert!(ids[0].1 > i64::MAX as u64 / 5, "a Gmail-sized id");
    let standard = session
        .fetch_summaries(&[1], Items::Standard)
        .await
        .unwrap();
    assert_eq!(
        (standard[0].gm_msgid, standard[0].state.labels.clone()),
        (None, None)
    );
    let flags = session
        .fetch_flags(&[1..=2], None, Items::Gmail)
        .await
        .unwrap();
    assert_eq!(flags[0].labels.as_deref(), Some(&first[..]));

    // In a label's mailbox, under UIDs of its own, X-GM-LABELS leaves that label out.
    session.examine("INBOX").await.unwrap();
    assert_eq!(
        session.uid_search_gm_msgid(ids[0].1).await.unwrap(),
        [1],
        "found by its X-GM-MSGID"
    );
    assert!(
        session
            .uid_search_gm_msgid(ids[1].1)
            .await
            .unwrap()
            .is_empty()
    );
    let flags = session
        .fetch_flags(&[1..=1], None, Items::Gmail)
        .await
        .unwrap();
    assert_eq!(flags[0].labels.as_deref(), Some(&first[1..]));
}

#[tokio::test]
async fn gmail_labels_are_added_and_removed_never_replaced() {
    let fake = FakeImap::start(gmail_state()).await;
    let mut session = login(&fake).await;
    let status = session.select("[Gmail]/All Mail").await.unwrap();
    session
        .uid_store_labels(
            &[1, 2],
            &[user("New label"), GmailLabel::System(FolderRole::Important)],
            &[GmailLabel::System(FolderRole::Inbox), user("Work")],
        )
        .await
        .unwrap();
    let all_mail = labels(&fake, "[Gmail]/All Mail");
    assert_eq!(all_mail[0].2, ["\\Important", "New label"]);
    assert_eq!(all_mail[1].2, ["Hidden", "New label", "\\Important"]);
    // A change of labels alone raises the MODSEQ.
    let changed = session
        .fetch_flags(&[1..=2], status.highest_modseq, Items::Gmail)
        .await
        .unwrap();
    assert_eq!(changed.len(), 2);
    assert!(labels(&fake, "INBOX").is_empty());
    let log: Vec<_> = fake.state().log.iter().map(|c| c.line.clone()).collect();
    assert!(
        log.contains(&r#"UID STORE 1:2 +X-GM-LABELS ("New label" \Important)"#.to_owned()),
        "{log:?}"
    );
    assert!(
        log.contains(&r#"UID STORE 1:2 -X-GM-LABELS (\Inbox Work)"#.to_owned()),
        "{log:?}"
    );

    // Starred is a flag.
    let err = session
        .uid_store_labels(&[1], &[GmailLabel::System(FolderRole::Flagged)], &[])
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidInput(_)), "{err}");
    assert!(!err.is_fatal());
}

#[tokio::test]
async fn gmail_extensions_need_server_support() {
    let fake = FakeImap::start(three_messages()).await;
    let mut session = login(&fake).await;
    session.select("INBOX").await.unwrap();
    assert!(!session.is_gmail());
    let err = session
        .uid_store_labels(&[1], &[user("Work")], &[])
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)), "{err}");
    let err = session.uid_search_gm_msgid(1).await.unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)), "{err}");
}

async fn labels_in(session: &mut Session, msgid: u64, mailbox: &str) -> (u32, Vec<GmailLabel>) {
    session.examine(mailbox).await.unwrap();
    let uids = session.uid_search_gm_msgid(msgid).await.unwrap();
    let fetched = session.fetch_summaries(&uids, Items::Gmail).await.unwrap();
    assert_eq!(fetched[0].gm_msgid, Some(msgid), "{mailbox}");
    (uids[0], fetched[0].state.labels.clone().unwrap())
}

#[tokio::test]
async fn gmail_messages_keep_their_id_across_locations() {
    let fake = FakeImap::start(gmail_state()).await;
    let mut session = login(&fake).await;
    let msgid = labels(&fake, "[Gmail]/All Mail")[0].1;
    session.select("[Gmail]/All Mail").await.unwrap();
    let to_trash = session.uid_move(&[1], "[Gmail]/Trash").await.unwrap();
    assert_eq!(to_trash.unwrap().uids, [(1, 1)]);
    let (uid, trashed) = labels_in(&mut session, msgid, "[Gmail]/Trash").await;
    assert_eq!(uid, 1);
    assert_eq!(
        trashed,
        [GmailLabel::System(FolderRole::Important), user("Work")],
        "Trash takes the message out of INBOX"
    );
    assert!(labels(&fake, "INBOX").is_empty());

    session.select("[Gmail]/Trash").await.unwrap();
    session.uid_move(&[1], "[Gmail]/Spam").await.unwrap();
    let (_, spam) = labels_in(&mut session, msgid, "[Gmail]/Spam").await;
    assert_eq!(spam, [user("Work")], "Spam takes it out of Important too");

    session.select("[Gmail]/Spam").await.unwrap();
    let back = session.uid_move(&[1], "[Gmail]/All Mail").await.unwrap();
    assert_eq!(back.unwrap().uids, [(1, 3)], "a new UID in All Mail");
    let (uid, kept) = labels_in(&mut session, msgid, "[Gmail]/All Mail").await;
    assert_eq!((uid, kept), (3, vec![user("Work")]));
}

#[tokio::test]
async fn gmail_label_mailboxes_act_on_the_message() {
    let fake = FakeImap::start(gmail_state()).await;
    let mut session = login(&fake).await;

    // Flags are the message's.
    session.select("Work").await.unwrap();
    session
        .uid_store(&[2], Flags::SEEN, Flags::empty())
        .await
        .unwrap();
    assert_eq!(
        fake.state().all_mail().message_mut(2).flags,
        ["\\Seen"],
        "UID 2 in Work is UID 2 in All Mail"
    );
    // `\Deleted` in a label's mailbox takes the label off at once.
    session.uid_delete(&[1]).await.unwrap();
    assert_eq!(
        labels(&fake, "[Gmail]/All Mail")[0].2,
        ["\\Inbox", "\\Important"]
    );
    assert_eq!(session.uid_search_all().await.unwrap(), [2]);

    // A draft is in All Mail with \Draft, until deleted in Drafts.
    let appended = session
        .append(
            "[Gmail]/Drafts",
            Flags::DRAFT,
            b"Subject: draft\r\n\r\nx\r\n",
        )
        .await
        .unwrap();
    assert_eq!(appended, Some((1, 1)));
    assert_eq!(labels(&fake, "[Gmail]/All Mail")[2].2, ["\\Draft"]);
    session.select("[Gmail]/Drafts").await.unwrap();
    session.uid_delete(&[1]).await.unwrap();
    assert_eq!(labels(&fake, "[Gmail]/All Mail").len(), 2);

    // Moved from a label into another: the one label for the other.
    session.select("INBOX").await.unwrap();
    let moved = session.uid_move(&[1], "Work").await.unwrap();
    assert_eq!(moved.unwrap().uids, [(1, 3)], "a new UID in Work");
    assert_eq!(
        labels(&fake, "[Gmail]/All Mail")[0].2,
        ["\\Important", "Work"]
    );
    assert!(session.uid_search_all().await.unwrap().is_empty());
}

#[tokio::test]
async fn creates_renames_and_deletes_mailboxes() {
    let fake = FakeImap::start(ServerState::new("alice", "pw")).await;
    let mut session = login(&fake).await;

    session.create("Projects").await.unwrap();
    session.create("Projects/2026").await.unwrap();
    assert!(matches!(
        session.create("Projects").await,
        Err(Error::Command { .. })
    ));
    assert_eq!(
        fake.state().mailbox_names(),
        ["INBOX", "Projects", "Projects/2026"]
    );

    // Open, as a session usually has a mailbox: renaming it needs it closed first.
    session.select("Projects/2026").await.unwrap();
    session.rename("Projects", "Work").await.unwrap();
    assert_eq!(fake.state().mailbox_names(), ["INBOX", "Work", "Work/2026"]);
    assert_eq!(
        fake.state().subscriptions.iter().collect::<Vec<_>>(),
        ["Projects/2026", "Work"],
        "the subscription follows the renamed mailbox; the server keeps the rest"
    );

    session.delete("Work/2026").await.unwrap();
    session.delete("Work").await.unwrap();
    assert!(matches!(
        session.delete("Work").await,
        Err(Error::Command { .. })
    ));
    assert_eq!(fake.state().mailbox_names(), ["INBOX"]);
    // The session still works: it left the mailbox before deleting it.
    session.examine("INBOX").await.unwrap();
}

/// INBOX with 8 messages, on a server taking 3 in one command (RFC 9738); and Archive.
fn limited(hidden: bool) -> ServerState {
    let mut state = ServerState::new("alice", "pw");
    for i in 1..=8 {
        state.inbox().append_simple(&format!("m{i}"));
    }
    state.mailboxes.push(FakeMailbox::new("Archive"));
    state.faults.message_limit = Some(3);
    state.faults.hide_message_limit = hidden;
    state
}

#[tokio::test]
async fn searches_and_fetches_go_on_below_where_the_server_stopped() {
    let fake = FakeImap::start(limited(false)).await;
    let mut session = login(&fake).await;
    assert_eq!(session.capabilities().message_limit(false), Some(3));
    session.examine("INBOX").await.unwrap();

    let start = fake.state().log.len();
    assert_eq!(
        session.uid_search_all().await.unwrap(),
        (1..=8).collect::<Vec<_>>()
    );
    assert_eq!(
        fake.commands_since(start),
        [
            "UID SEARCH ALL",
            "UID SEARCH ALL UID 1:5",
            "UID SEARCH ALL UID 1:2"
        ]
    );
    assert_eq!(
        session.uid_search_from(2).await.unwrap(),
        [2, 3, 4, 5, 6, 7, 8]
    );

    let start = fake.state().log.len();
    let flags = session
        .fetch_flags(&[2..=8], None, Items::Standard)
        .await
        .unwrap();
    assert_eq!(
        flags.iter().map(|f| f.uid).collect::<Vec<_>>(),
        [2, 3, 4, 5, 6, 7, 8]
    );
    let fetches = fake.commands_since(start);
    assert!(
        fetches[0].starts_with("UID FETCH 2:8 ")
            && fetches[1].starts_with("UID FETCH 2:5 ")
            && fetches[2].starts_with("UID FETCH 2 "),
        "{fetches:?}"
    );
    let summaries = session
        .fetch_summaries(&[1, 2, 5, 6, 7, 8], Items::Standard)
        .await
        .unwrap();
    assert_eq!(summaries.len(), 6);

    // When the server omits where it stopped, we cannot ask for the remainder because
    // treating partial data as complete would falsely drop older messages or flags.
    fake.state().faults.message_limit_without_uid = true;
    let err = session.uid_search_all().await.unwrap_err();
    assert!(
        matches!(err, Error::Truncated("UID SEARCH")) && !err.is_fatal(),
        "{err}"
    );
    let err = session
        .fetch_flags(&[1..=8], None, Items::Standard)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Truncated("UID FETCH")), "{err}");
    assert_eq!(session.uid_search_uids(&[1, 2]).await.unwrap(), [1, 2]);
}

#[tokio::test]
async fn changes_reach_every_message_a_part_at_a_time() {
    for hidden in [false, true] {
        let fake = FakeImap::start(limited(hidden)).await;
        let mut session = login(&fake).await;
        session.select("INBOX").await.unwrap();

        let start = fake.state().log.len();
        session
            .uid_store(&(1..=8).collect::<Vec<_>>(), Flags::SEEN, Flags::empty())
            .await
            .unwrap();
        assert!(
            uids(&fake, "INBOX")
                .iter()
                .all(|(_, flags)| flags == &["\\Seen"]),
            "hidden: {hidden}"
        );
        let expected = if hidden {
            // Sent again below where it stopped.
            [
                "UID STORE 1:8 +FLAGS.SILENT (\\Seen)",
                "UID STORE 1:5 +FLAGS.SILENT (\\Seen)",
                "UID STORE 1:2 +FLAGS.SILENT (\\Seen)",
            ]
        } else {
            // Three at a time, the highest first, as the server would.
            [
                "UID STORE 6:8 +FLAGS.SILENT (\\Seen)",
                "UID STORE 3:5 +FLAGS.SILENT (\\Seen)",
                "UID STORE 1:2 +FLAGS.SILENT (\\Seen)",
            ]
        };
        assert_eq!(fake.commands_since(start), expected);

        // A COPY of too many is refused, and sent three at a time instead.
        let start = fake.state().log.len();
        let copied = session
            .uid_copy(&[1, 2, 3, 4, 5], "Archive")
            .await
            .unwrap()
            .unwrap();
        let mut pairs = copied.uids.clone();
        pairs.sort_unstable();
        assert_eq!(
            pairs.iter().map(|p| p.0).collect::<Vec<_>>(),
            [1, 2, 3, 4, 5]
        );
        let copies = fake.commands_since(start);
        let expected: &[&str] = if hidden {
            &[
                "UID COPY 1:5 Archive",
                "UID COPY 3:5 Archive",
                "UID COPY 1:2 Archive",
            ]
        } else {
            &["UID COPY 3:5 Archive", "UID COPY 1:2 Archive"]
        };
        assert_eq!(copies, expected, "hidden: {hidden}");

        let moved = session.uid_move(&[6, 7, 8], "Archive").await.unwrap();
        assert_eq!(moved.unwrap().uids.len(), 3);
        session.uid_delete(&[1, 2, 3, 4, 5]).await.unwrap();
        assert!(uids(&fake, "INBOX").is_empty(), "hidden: {hidden}");
        assert_eq!(uids(&fake, "Archive").len(), 8, "each copied once");
    }
}

#[tokio::test]
async fn a_copy_refused_after_some_parts_is_not_a_refusal_of_all() {
    let mut state = limited(false);
    state.faults.refuse_copies_after = Some(1);
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.select("INBOX").await.unwrap();

    // Three were copied: the caller must not take the error for "nothing was".
    let err = session
        .uid_copy(&[1, 2, 3, 4, 5], "Archive")
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Truncated("UID COPY")) && !err.is_fatal(),
        "{err}"
    );
    assert_eq!(uids(&fake, "Archive").len(), 3);
    // Refused at once, it is the refusal it is.
    let err = session.uid_copy(&[1, 2], "Archive").await.unwrap_err();
    assert!(matches!(err, Error::Command { .. }), "{err}");
}

#[tokio::test]
async fn a_server_that_stops_without_saying_where_fails_a_change() {
    let mut state = limited(true);
    state.faults.message_limit_without_uid = true;
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.select("INBOX").await.unwrap();
    let err = session
        .uid_store(&[1, 2, 3, 4], Flags::SEEN, Flags::empty())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Truncated("UID STORE")), "{err}");
    // The connection is fine.
    session
        .uid_store(&[1], Flags::SEEN, Flags::empty())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_server_that_says_zero_where_it_stopped_fails_the_command() {
    // `[MESSAGELIMIT 0 0]` violates RFC 9738 (limits must be nonzero); it still signals
    // truncation, though the cutoff cannot be parsed. Since no limit is advertised, every
    // command hits it.
    let mut state = limited(true);
    state.faults.message_limit_zero = true;
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.select("INBOX").await.unwrap();

    let err = session.uid_search_all().await.unwrap_err();
    assert!(matches!(err, Error::Truncated("UID SEARCH")), "{err}");
    let err = session
        .fetch_flags(&[1..=8], None, Items::Standard)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Truncated("UID FETCH")), "{err}");
    let err = session
        .uid_store(&(1..=8).collect::<Vec<_>>(), Flags::SEEN, Flags::empty())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Truncated("UID STORE")), "{err}");
    // A COPY of too many is refused all the same, and nothing copied.
    let err = session
        .uid_copy(&[1, 2, 3, 4, 5], "Archive")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Command { .. }), "{err}");
    assert!(uids(&fake, "Archive").is_empty());
    // The connection is fine.
    assert_eq!(session.uid_search_uids(&[1, 2]).await.unwrap(), [1, 2]);
}

#[tokio::test]
async fn a_server_refusing_utf_8_refuses_only_the_search() {
    let mut state = sample_state();
    state.faults.refuse_search_charset = true;
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();
    let terms = SearchTerm::parse("你好");
    assert!(needs_charset(&terms));
    let err = session.uid_search_text(&terms).await.unwrap_err();
    assert!(
        matches!(
            err,
            Error::BadCharset {
                command: "UID SEARCH",
                ..
            }
        ) && !err.is_fatal(),
        "{err}"
    );
    let terms = SearchTerm::parse("body");
    assert!(!needs_charset(&terms));
    assert_eq!(
        session.uid_search_text(&terms).await.unwrap(),
        Some(vec![1])
    );
}

/// `OK` alone doesn't say that nothing was found: a server says so with a `SEARCH`
/// response that names nothing.
#[tokio::test]
async fn a_search_without_its_answer_found_nothing_we_know_of() {
    let fake = FakeImap::start(sample_state()).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();
    let incomplete = |result: Result<Vec<u32>, Error>| {
        let err = result.unwrap_err();
        assert!(matches!(err, Error::Incomplete("UID SEARCH")), "{err:?}");
    };
    let omit = || fake.state().faults.omit = Some("* SEARCH".into());

    omit();
    incomplete(session.uid_search_all().await);
    omit();
    incomplete(session.uid_search_from(9).await);
    omit();
    incomplete(
        session
            .last_uid()
            .await
            .map(|uid| uid.into_iter().collect()),
    );
    omit();
    incomplete(session.uid_search_uids(&[1]).await);
    omit();
    incomplete(session.uid_search_message_id("<none@example.com>").await);
    fake.state().faults.omit = None;

    // Answered, they say what is there and what isn't.
    assert_eq!(session.uid_search_all().await.unwrap(), [1, 2]);
    assert!(session.uid_search_from(9).await.unwrap().is_empty());
    assert_eq!(session.last_uid().await.unwrap(), Some(2));
    assert_eq!(session.uid_search_uids(&[1, 7]).await.unwrap(), [1]);
    assert!(session.uid_search_uids(&[7]).await.unwrap().is_empty());
    let found = session.uid_search_message_id("<none@example.com>").await;
    assert!(found.unwrap().is_empty());
}

/// Searches that say what the mailbox holds are held against what is known of it.
#[tokio::test]
async fn an_answer_that_cant_be_right_is_not_taken() {
    let fake = FakeImap::start(sample_state()).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();
    let incomplete = |result: Result<Vec<u32>, Error>| {
        let err = result.unwrap_err();
        assert!(matches!(err, Error::Incomplete("UID SEARCH")), "{err:?}");
    };

    // A message left out of the answer, or one too many: not as many as the mailbox has.
    fake.state().faults.search_hides = vec![1];
    incomplete(session.uid_search_all().await);
    fake.state().faults.search_hides.clear();
    fake.state().faults.search_adds = vec![9];
    incomplete(session.uid_search_all().await);
    // More than one highest message, and a message that wasn't asked about.
    incomplete(
        session
            .last_uid()
            .await
            .map(|uid| uid.into_iter().collect()),
    );
    incomplete(session.uid_search_uids(&[1]).await);
    fake.state().faults.search_adds.clear();

    // A message that arrives is announced with the answer that names it.
    fake.state().inbox().append_simple("three");
    assert_eq!(session.uid_search_all().await.unwrap(), [1, 2, 3]);
    // One that goes isn't, while searching: the count is off until the server says so.
    fake.state().inbox().expunge(1);
    incomplete(session.uid_search_all().await);
    session.noop().await.unwrap();
    assert_eq!(session.uid_search_all().await.unwrap(), [2, 3]);
}

/// One page of a search the server answers in pages (RFC 9738) is lost: the pages that
/// came must not pass for the whole answer.
#[tokio::test]
async fn a_lost_page_of_a_search_is_noticed() {
    let every: Vec<u32> = (1..=8).collect();
    for page in ["* SEARCH 6 7 8", "* SEARCH 3 4 5", "* SEARCH 1 2"] {
        let fake = FakeImap::start(limited(false)).await;
        let mut session = login(&fake).await;
        session.examine("INBOX").await.unwrap();
        fake.state().faults.omit = Some(page.into());
        let err = session.uid_search_all().await.unwrap_err();
        assert!(
            matches!(err, Error::Incomplete("UID SEARCH")),
            "{page}: {err:?}"
        );
        // A search that looks for something, too: the count wouldn't give it away.
        fake.state().faults.omit = Some(page.into());
        let err = session.uid_search_uids(&every).await.unwrap_err();
        assert!(
            matches!(err, Error::Incomplete("UID SEARCH")),
            "{page}: {err:?}"
        );
    }
}

/// A server that says "nothing found" with `OK` alone, as iCloud's does, is found out by
/// a search that can't find anything, once for the connection.
#[tokio::test]
async fn a_server_silent_on_empty_searches_is_taken_at_its_word() {
    let mut state = sample_state();
    state.faults.silent_empty_search = true;
    let fake = FakeImap::start(state).await;
    let mut session = login(&fake).await;
    session.examine("INBOX").await.unwrap();

    let start = fake.state().log.len();
    let found = session.uid_search_message_id("<none@example.com>").await;
    assert!(found.unwrap().is_empty());
    assert!(session.uid_search_uids(&[7]).await.unwrap().is_empty());
    assert!(session.uid_search_from(9).await.unwrap().is_empty());
    assert_eq!(session.uid_search_uids(&[1, 7]).await.unwrap(), [1]);
    assert_eq!(session.uid_search_all().await.unwrap(), [1, 2]);
    let controls = fake
        .commands_since(start)
        .iter()
        .filter(|c| *c == "UID SEARCH UID 4294967295")
        .count();
    assert_eq!(controls, 1, "asked once");

    // What says the mailbox's contents still has to add up on such a server.
    fake.state().faults.omit = Some("* SEARCH".into());
    let err = session.uid_search_all().await.unwrap_err();
    assert!(matches!(err, Error::Incomplete("UID SEARCH")), "{err:?}");
}
