//! Tests client shutdown behavior while callers still hold handles.

use std::sync::Arc;
use std::time::Duration;

use catmail_core::test_support::local_account;
use catmail_core::{Config, Error, MailClient, MemorySecrets, Verify};
use catmail_testkit::{FakeImap, ServerState};
use tokio::sync::broadcast::error::RecvError;

use crate::common::env;

#[tokio::test(flavor = "multi_thread")]
async fn shutting_down_a_client_on_its_own_runtime_stops_the_work_under_way() {
    let mut state = ServerState::new("alice", "pw");
    state.inbox().append_simple("Lunch?");
    let fake = FakeImap::start(state).await;
    let dir = tempfile::tempdir().unwrap();
    // Without an external runtime, the client creates its own (as in the GUI).
    let client = MailClient::builder(Config::with_data_dir(dir.path()))
        .secrets(Arc::new(MemorySecrets::default()))
        .open()
        .unwrap();
    let account = client
        .add_account(
            local_account("alice", fake.port(), fake.port()),
            "pw".into(),
            Verify::Skip,
        )
        .await
        .unwrap()
        .id;
    let _gate = fake.state().hold("EXAMINE INBOX");
    let syncing = tokio::spawn({
        let client = client.clone();
        async move { client.sync_account(account).await }
    });
    fake.wait_until(|st| st.received("EXAMINE INBOX") > 0).await;

    client.shut_down();
    let synced = syncing.await.unwrap();
    assert!(matches!(synced, Err(Error::Closed)), "{synced:?}");
    // The server never answered.
    tokio::time::timeout(Duration::from_secs(5), client.closed())
        .await
        .expect("closed with the sync held");
}

#[tokio::test(flavor = "multi_thread")]
async fn shutting_down_closes_the_engine_for_every_handle_once_its_work_is_done() {
    let mut state = ServerState::new("alice", "pw");
    state.inbox().append_simple("Lunch?");
    let env = env(state).await;
    let account = env.account;
    let mut events = env.client.subscribe();
    let closed = env.client.closed();

    let held = env
        .while_held("EXAMINE INBOX", move |client| async move {
            client.sync_account(account).await
        })
        .await;
    let other = env.client.clone();
    env.client.shut_down();
    assert!(matches!(other.list_accounts().await, Err(Error::Closed)));
    // Even local-only writes to the data directory fail once another engine could own it.
    let handed_off = other.hand_off("eml", b"Lunch?".to_vec()).await;
    assert!(matches!(handed_off, Err(Error::Closed)), "{handed_off:?}");
    assert!(matches!(
        other.subscribe().recv().await,
        Err(RecvError::Closed)
    ));

    // On a borrowed runtime, the active sync finishes before the engine closes.
    tokio::pin!(closed);
    let open = tokio::time::timeout(Duration::from_millis(100), &mut closed).await;
    assert!(open.is_err(), "closed while a sync still held it");
    held.finish().await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), closed)
        .await
        .expect("closed once the sync was done");
    while !matches!(events.recv().await, Err(RecvError::Closed)) {}

    // The data directory is free again.
    Config::with_data_dir(env.dir.path()).lock().unwrap();
}
