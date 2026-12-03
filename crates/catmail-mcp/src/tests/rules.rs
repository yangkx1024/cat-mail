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
