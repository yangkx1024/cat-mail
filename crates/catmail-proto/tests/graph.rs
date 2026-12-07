//! Tests reading Microsoft account addresses from a fake Microsoft Graph endpoint.

use catmail_proto::TlsConfig;
use catmail_proto::graph::{Error, Graph, Me};
use catmail_testkit::FakeGraph;
use secrecy::SecretString;

fn graph(fake: &FakeGraph) -> Graph {
    Graph::new(&TlsConfig::with_roots_only([]).unwrap(), &fake.url()).unwrap()
}

#[tokio::test]
async fn reads_a_work_accounts_addresses_and_a_personal_ones() {
    let fake = FakeGraph::start("graph-token").await;
    {
        let mut state = fake.state();
        state.mail = Some("alice@contoso.com".into());
        state.proxy_addresses = vec![
            "SMTP:alice@contoso.com".into(),
            "smtp:a@contoso.com".into(),
            "SIP:alice@contoso.com".into(),
        ];
        state.profile_emails = vec!["alice@outlook.com".into(), "alice@gmail.com".into()];
    }
    let (graph, token) = (graph(&fake), SecretString::from("graph-token"));
    assert_eq!(
        graph.me(&token).await.unwrap(),
        Me {
            mail: Some("alice@contoso.com".into()),
            proxy_addresses: vec![
                "SMTP:alice@contoso.com".into(),
                "smtp:a@contoso.com".into(),
                "SIP:alice@contoso.com".into(),
            ],
        }
    );
    assert_eq!(
        graph.profile_emails(&token).await.unwrap(),
        ["alice@outlook.com", "alice@gmail.com"]
    );
}

#[tokio::test]
async fn a_personal_accounts_me_has_no_addresses() {
    let fake = FakeGraph::start("graph-token").await;
    let me = graph(&fake).me(&"graph-token".into()).await.unwrap();
    assert_eq!(me, Me::default());
}

#[tokio::test]
async fn failures() {
    let fake = FakeGraph::start("graph-token").await;
    let graph = graph(&fake);
    let err = graph.me(&"another".into()).await.unwrap_err();
    assert!(matches!(err, Error::Status(401)), "{err:?}");

    fake.state().fail = Some(503);
    let err = graph
        .profile_emails(&"graph-token".into())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Status(503)), "{err:?}");

    let err = Graph::new(&TlsConfig::with_roots_only([]).unwrap(), "file:///x").err();
    assert!(matches!(err, Some(Error::Endpoint(_))));
}
