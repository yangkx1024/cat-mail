//! Rules: listed and previewed by any token, drafted by the organize tier, and applied
//! only by the user.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn agents_draft_rules_for_the_user_to_apply() {
    let f = Fixture::new(ServeOptions::default()).await;
    let archive = f.folder(1, "Archive").await;
    let preview = f
        .call(
            "preview_rule",
            json!({"account": 1, "criteria": {"subject": "two"}}),
        )
        .await;
    assert_eq!(preview["total"], 1, "{preview}");
    assert_eq!(preview["messages"][0]["subject"], "two");

    let drafted = f
        .call(
            "draft_rule",
            json!({
                "account": 1, "name": "Twos away",
                "criteria": {"subject": "two"},
                "actions": {"folder": archive, "mark_read": true},
            }),
        )
        .await;
    let rule = &drafted["rule"];
    assert_eq!(rule["state"], "draft", "{drafted}");
    assert_eq!(rule["proposed_by"], "test");
    assert_eq!(rule["actions"]["folder_name"], "Archive");
    assert!(drafted["note"].as_str().unwrap().contains("applies it"));
    let id = rule["id"].as_i64().unwrap();

    // Never run as a draft.
    let listed = f.call("list_rules", json!({})).await;
    assert_eq!(listed["rules"].as_array().unwrap().len(), 1);
    let by_rule = f.call("preview_rule", json!({"rule": id})).await;
    assert_eq!(by_rule["total"], 1);

    // Only its own: another token's draft isn't there for it.
    let other = f.token(
        "other",
        Access {
            tier: Tier::Organize,
            accounts: None,
        },
    );
    let theirs = f
        .call_result_as(&other, "discard_rule_draft", json!({"rule": id}))
        .await;
    assert_eq!(theirs["isError"], true);
    let text = theirs["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("not_found"), "{text}");

    let updated = f
        .call(
            "update_rule_draft",
            json!({
                "rule": id, "name": "Twos read",
                "criteria": {"subject": "two"}, "actions": {"mark_read": true},
            }),
        )
        .await;
    assert_eq!(updated["rule"]["name"], "Twos read");
    // Archive and Junk at once.
    let both = f
        .call_result(
            "update_rule_draft",
            json!({
                "rule": id, "name": "x", "criteria": {"subject": "two"},
                "actions": {"archive": true, "junk": true},
            }),
        )
        .await;
    assert_eq!(both["isError"], true);

    // The user applies it; agents can't.
    let draft = f.client.rules(None).await.unwrap().remove(0);
    f.client
        .activate_rule(draft.id, draft.revision, None, false)
        .await
        .unwrap();
    let listed = f.call("list_rules", json!({})).await;
    assert_eq!(listed["rules"][0]["state"], "active");
    let gone = f
        .call_result("discard_rule_draft", json!({"rule": id}))
        .await;
    assert_eq!(gone["isError"], true, "an active rule isn't a draft");
}

#[tokio::test(flavor = "multi_thread")]
async fn drafting_needs_the_organize_tier_and_stops_at_the_limit() {
    let f = Fixture::new(ServeOptions::default()).await;
    let reader = f.token(
        "reader",
        Access {
            tier: Tier::Read,
            accounts: None,
        },
    );
    let tools = f.tool_names(&reader).await;
    assert!(tools.contains(&"list_rules".to_owned()));
    assert!(tools.contains(&"preview_rule".to_owned()));
    assert!(!tools.contains(&"draft_rule".to_owned()));

    let draft = json!({
        "account": 1, "name": "n", "criteria": {"from": "a.example"},
        "actions": {"mark_read": true},
    });
    for _ in 0..catmail_core::MAX_RULE_DRAFTS {
        f.call("draft_rule", draft.clone()).await;
    }
    let over = f.call_result("draft_rule", draft).await;
    let text = over["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("over_limit"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_is_previewed_in_its_own_account() {
    let f = Fixture::new(ServeOptions::default()).await;
    let bob_server = FakeImap::start(ServerState::new("bob", "pw")).await;
    let bob = add_account(&f.client, &bob_server, "bob").await;
    let drafted = f
        .call(
            "draft_rule",
            json!({
                "account": 1, "name": "Twos read",
                "criteria": {"subject": "two"}, "actions": {"mark_read": true},
            }),
        )
        .await;
    let id = drafted["rule"]["id"].as_i64().unwrap();
    let mixed = f
        .call_result("preview_rule", json!({"rule": id, "account": bob}))
        .await;
    assert_eq!(mixed["isError"], true, "{mixed}");
    let text = mixed["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("invalid"), "{text}");
    let own = f
        .call("preview_rule", json!({"rule": id, "account": 1}))
        .await;
    assert_eq!(own["total"], 1);
}

#[test]
fn whom_a_rule_looks_for_is_not_logged() {
    let arguments = json!({
        "account": 1, "name": "Mail from boss@example.com",
        "criteria": {"from": "boss@example.com", "to": "me@example.com", "has_attachment": true},
        "actions": {"mark_read": true},
    });
    let logged = crate::tools::logged("draft_rule", arguments.as_object());
    assert!(!logged.contains("example.com"), "{logged}");
    assert!(logged.contains(r#""from":"<16 chars>""#), "{logged}");
    assert!(logged.contains(r#""name":"<26 chars>""#), "{logged}");
    assert!(logged.contains(r#""has_attachment":true"#), "{logged}");
    // Logged before it is checked: a shape that is no criteria's is no exception, nor
    // are a draft's arguments given to a rule's tool.
    let arguments = json!({
        "criteria": {"from": {"to": "boss@example.com"}, "has_words": ["me@example.com"]},
        "to": ["boss@example.com"],
        "attachments": [{"name": "boss@example.com"}],
    });
    for tool in ["draft_rule", "update_rule_draft"] {
        let logged = crate::tools::logged(tool, arguments.as_object());
        assert!(!logged.contains("example.com"), "{logged}");
    }
}

/// A failure's kind is beside its text, not read back out of it: the text starts with
/// it for the agent, and the log takes it from where the result says it.
#[test]
fn a_failure_says_its_kind_beside_its_text() {
    use crate::tools::{Failed, KIND_META, logged_outcome};
    let text = "the content of boss@example.com isn't base64";
    for (failed, kind) in [
        (Failed::invalid(text), "invalid"),
        (Failed::not_found(text), "not_found"),
        (Failed::over_limit(text), "over_limit"),
        (Failed::internal(text), "internal"),
        (Failed::declined(text), "declined"),
        (Failed::cannot_ask(text), "cannot_ask"),
    ] {
        let result = failed.into_result();
        assert_eq!(result.is_error, Some(true));
        let said = result.content[0].as_text().unwrap().text.clone();
        assert_eq!(said, format!("{kind}: {text}"));
        assert_eq!(result.meta.as_ref().unwrap().0[KIND_META], kind);
        assert_eq!(
            logged_outcome(&Ok(result.into())),
            format!("failed: {kind}")
        );
    }
    // What the text starts with is not its kind, and a kind that is none isn't kept.
    let mut result = Failed::invalid(text).into_result();
    let meta = result.meta.as_mut().unwrap();
    meta.0.insert(KIND_META.into(), "boss@example.com".into());
    assert_eq!(logged_outcome(&Ok(result.clone().into())), "failed");
    result.meta = None;
    assert_eq!(logged_outcome(&Ok(result.into())), "failed");
}

/// Nor how a change went: a failure's text can repeat what the agent sent.
#[tokio::test(flavor = "multi_thread")]
async fn how_a_change_went_is_logged_as_its_kind() {
    let f = Fixture::new(ServeOptions::default()).await;
    let outcome = async |arguments: Value| {
        let result = f.call_result("draft_rule", arguments).await;
        let result: rmcp::model::CallToolResult = serde_json::from_value(result).unwrap();
        crate::tools::logged_outcome(&Ok(result.into()))
    };
    // rmcp's error for arguments that don't parse repeats them, as a tool's failure.
    let unparsed = json!({
        "account": 1, "name": "n", "criteria": {"has_attachment": "boss@example.com"},
        "actions": {"mark_read": true},
    });
    let text = f.call_result("draft_rule", unparsed.clone()).await["content"][0]["text"].clone();
    assert!(
        text.as_str().unwrap().contains("boss@example.com"),
        "{text}"
    );
    assert_eq!(outcome(unparsed).await, "failed");
    let elsewhere = json!({
        "account": 99, "name": "n", "criteria": {"from": "boss@example.com"},
        "actions": {"mark_read": true},
    });
    assert_eq!(outcome(elsewhere).await, "failed: not_found");
    let good = json!({
        "account": 1, "name": "n", "criteria": {"from": "boss@example.com"},
        "actions": {"mark_read": true},
    });
    assert_eq!(outcome(good).await, "done");
}
