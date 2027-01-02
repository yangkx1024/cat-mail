//! `catmail ls` and `catmail search`: list folders and paginate messages.

use std::collections::BTreeSet;

use anyhow::{Context, Result};
use catmail_core::{
    AccountId, FlagFilter, ListFilter, ListQuery, MailClient, MessageSummary, SearchQuery,
};
use clap::{Args, ValueEnum};

use crate::cmd::{account_folders, cursor_after, one_account, resolve_account};
use crate::json::{self, JsonFolder, JsonSummary};
use crate::output::{ALL_MAIL_HIDDEN, outln, print_folders, print_message_table, printable};

#[derive(Args)]
pub(crate) struct Ls {
    /// Folder name (e.g. INBOX); omit to list folders
    folder: Option<String>,
    /// Account ID or email address [default: the only account]
    #[arg(short, long)]
    account: Option<String>,
    /// Maximum number of messages
    #[arg(short = 'n', long, default_value_t = 50)]
    limit: u32,
    /// Only list messages older than this message ID (last ID of the previous page)
    #[arg(long)]
    after: Option<i64>,
    /// Filter by flag state (unread, read, flagged, or unflagged)
    #[arg(long, value_enum)]
    only: Option<Only>,
}

#[derive(Args)]
pub(crate) struct Search {
    /// Words or "quoted phrases" (all must match); prefix with `from:`, `to:`, or
    /// `subject:` to restrict to one field. CJK text matches as substrings
    #[arg(required = true, num_args = 1..)]
    query: Vec<String>,
    /// Account ID or email address [default: all accounts]
    #[arg(short, long)]
    account: Option<String>,
    /// Restrict to this folder (requires --account when multiple accounts exist)
    #[arg(long)]
    folder: Option<String>,
    /// Maximum number of messages
    #[arg(short = 'n', long, default_value_t = 50)]
    limit: u32,
    /// Only list matches older than this message ID (last ID of the previous page)
    #[arg(long)]
    after: Option<i64>,
    /// Also query IMAP servers for messages whose bodies are not downloaded locally
    #[arg(long)]
    server: bool,
    /// Filter matches by flag state (unread, read, flagged, or unflagged)
    #[arg(long, value_enum)]
    only: Option<Only>,
}

/// Flag filter accepted by `--only`.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum Only {
    Unread,
    Read,
    Flagged,
    Unflagged,
}

impl Only {
    fn filter(only: Option<Self>) -> ListFilter {
        ListFilter::new(match only {
            None => FlagFilter::All,
            Some(Self::Unread) => FlagFilter::Unread,
            Some(Self::Read) => FlagFilter::Read,
            Some(Self::Flagged) => FlagFilter::Flagged,
            Some(Self::Unflagged) => FlagFilter::Unflagged,
        })
    }

    /// Trailing-space adjective (e.g. `"unread "`) for empty-state messages, or empty
    /// when `--only` is omitted.
    fn word(only: Option<Self>) -> String {
        only.and_then(|o| o.to_possible_value())
            .map_or_else(String::new, |v| format!("{} ", v.get_name()))
    }
}

pub(crate) async fn ls(client: &MailClient, args: Ls, json: bool) -> Result<()> {
    let account = one_account(client, args.account.as_deref()).await?;
    let Some(name) = args.folder else {
        let folders = client.list_folders(account.id).await?;
        if json {
            json::print_list::<JsonFolder, _>("folders", &folders)?;
        } else if folders.is_empty() {
            outln!("No folders yet. Run `catmail sync` first.")?;
        } else {
            print_folders(&folders)?;
            if account.all_mail_hidden() {
                outln!("\n{ALL_MAIL_HIDDEN}")?;
            }
        }
        return Ok(());
    };
    let folder = client
        .find_folder(account.id, &name)
        .await?
        .with_context(|| format!("no folder `{name}` in {}", account.email))?;
    let query = list_query(client, args.limit, args.after, args.only).await?;
    let messages = client.list_messages(folder.id, query).await?;
    if json {
        print_messages(&messages)
    } else if messages.is_empty() {
        let only = Only::word(args.only);
        outln!("No {only}messages in {}.", printable(&folder.name))?;
        Ok(())
    } else {
        let folders = account_folders(client, [account.id]).await?;
        print_message_table(&messages, &folders, Some(folder.id))?;
        Ok(())
    }
}

pub(crate) async fn search(client: &MailClient, args: Search, json: bool) -> Result<()> {
    let page = list_query(client, args.limit, args.after, args.only).await?;
    let mut query = SearchQuery::paged(args.query.join(" "), page);
    if let Some(name) = &args.folder {
        let account = one_account(client, args.account.as_deref()).await?;
        let folder = client
            .find_folder(account.id, name)
            .await?
            .with_context(|| format!("no folder `{name}` in {}", account.email))?;
        query.accounts = Some(vec![account.id]);
        query.folder = Some(folder.id);
    } else if let Some(selector) = &args.account {
        query.accounts = Some(vec![resolve_account(client, selector).await?.id]);
    }
    if args.server {
        query.found_on_server = client.search_server(query.clone()).await?;
    }
    let messages = client.search(query).await?;
    if json {
        return print_messages(&messages);
    }
    if messages.is_empty() {
        outln!("No {}matches.", Only::word(args.only))?;
        return Ok(());
    }
    let accounts: BTreeSet<AccountId> = messages.iter().map(|m| m.account_id).collect();
    let folders = account_folders(client, accounts).await?;
    print_message_table(&messages, &folders, None)?;
    Ok(())
}

async fn list_query(
    client: &MailClient,
    limit: u32,
    after: Option<i64>,
    only: Option<Only>,
) -> Result<ListQuery> {
    Ok(ListQuery {
        limit,
        after: cursor_after(client, after).await?,
        filter: Only::filter(only),
    })
}

fn print_messages(messages: &[MessageSummary]) -> Result<()> {
    json::print_list::<JsonSummary, _>("messages", messages)
}

#[cfg(test)]
mod tests {
    use catmail_core::{Flags, MessageId};
    use catmail_testkit::{FakeImap, FakeMailbox, ServerState};
    use clap::Parser;
    use serde_json::json;

    use super::*;
    use crate::test_support::{add_synced, printed, printed_json, synced};

    #[derive(Parser)]
    struct Cmd {
        #[command(flatten)]
        ls: Ls,
    }

    fn only(args: &[&str]) -> Result<Option<Only>, clap::Error> {
        let args = ["ls", "INBOX"].iter().chain(args);
        Ok(Cmd::try_parse_from(args)?.ls.only)
    }

    #[test]
    fn only_lists_the_messages_with_some_flags() {
        let filter = |args: &[&str]| Only::filter(only(args).unwrap()).flags;
        assert_eq!(filter(&[]), FlagFilter::All);
        assert_eq!(filter(&["--only", "unread"]), FlagFilter::Unread);
        assert_eq!(filter(&["--only", "read"]), FlagFilter::Read);
        assert_eq!(filter(&["--only", "flagged"]), FlagFilter::Flagged);
        assert_eq!(filter(&["--only", "unflagged"]), FlagFilter::Unflagged);
        assert!(only(&["--only", "starred"]).is_err());

        assert_eq!(Only::word(None), "");
        assert_eq!(Only::word(Some(Only::Unflagged)), "unflagged ");
    }

    /// INBOX with "one" and the newer "two" from Alice, both unread, and an empty Archive.
    async fn synced_inbox() -> (FakeImap, tempfile::TempDir, MailClient) {
        let mut state = ServerState::new("alice", "pw");
        state.inbox().append_simple("one");
        state.inbox().append_simple("two");
        state.mailboxes.push(FakeMailbox::new("Archive"));
        let fake = FakeImap::start(state).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, _) = synced(&fake, dir.path()).await;
        (fake, dir, client)
    }

    /// The cells of each line of a table, its header left out.
    fn rows(table: &str) -> Vec<Vec<&str>> {
        let lines = table.lines().skip(1);
        lines
            .map(|line| line.split_whitespace().collect())
            .collect()
    }

    fn subjects(listed: &serde_json::Value) -> Vec<&str> {
        let messages = listed["messages"].as_array().unwrap();
        messages
            .iter()
            .map(|m| m["subject"].as_str().unwrap())
            .collect()
    }

    fn ls_args(folder: Option<&str>) -> Ls {
        Ls {
            folder: folder.map(Into::into),
            account: None,
            limit: 50,
            after: None,
            only: None,
        }
    }

    fn search_args(query: &str) -> Search {
        Search {
            query: query.split(' ').map(Into::into).collect(),
            account: None,
            folder: None,
            limit: 50,
            after: None,
            server: false,
            only: None,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ls_lists_the_folders_or_the_messages_of_one() {
        let (_fake, _dir, client) = synced_inbox().await;
        let text = printed(ls(&client, ls_args(None), false)).await;
        assert_eq!(
            text.lines()
                .next()
                .unwrap()
                .split_whitespace()
                .collect::<Vec<_>>(),
            ["FOLDER", "ROLE", "UNREAD", "TOTAL"]
        );
        assert_eq!(
            rows(&text),
            [
                ["INBOX", "inbox", "2", "2"],
                ["Archive", "archive", "0", "0"]
            ]
        );
        let folders = printed_json(ls(&client, ls_args(None), true)).await;
        let inbox = &folders["folders"][0];
        assert_eq!(
            (
                &inbox["name"],
                &inbox["role"],
                &inbox["unread"],
                &inbox["total"]
            ),
            (&json!("INBOX"), &json!("inbox"), &json!(2), &json!(2)),
            "{folders}"
        );
        assert_eq!(folders["folders"][1]["name"], "Archive");

        // Newest first; `*` marks the unread.
        let text = printed(ls(&client, ls_args(Some("INBOX")), false)).await;
        assert!(text.starts_with("ID "), "{text}");
        let listed = rows(&text);
        assert_eq!(listed.len(), 2, "{text}");
        for (row, subject) in listed.iter().zip(["two", "one"]) {
            // The ID, the marks, the date and its time, the sender, the subject.
            assert_eq!([row[1], row[4], row[5]], ["*", "Alice", subject], "{text}");
        }
        let (two, one): (i64, i64) = (listed[0][0].parse().unwrap(), listed[1][0].parse().unwrap());
        let json_listed = printed_json(ls(&client, ls_args(Some("INBOX")), true)).await;
        assert_eq!(subjects(&json_listed), ["two", "one"]);
        assert_eq!(json_listed["messages"][0]["id"], two);
        assert_eq!(json_listed["messages"][0]["flags"], json!([]));

        // A page at a time, going on after the last one shown.
        let page = |after| Ls {
            limit: 1,
            after,
            ..ls_args(Some("INBOX"))
        };
        let first = printed_json(ls(&client, page(None), true)).await;
        assert_eq!(subjects(&first), ["two"]);
        let second = printed_json(ls(&client, page(Some(two)), true)).await;
        assert_eq!(subjects(&second), ["one"]);
        let text = printed(ls(&client, page(Some(one)), false)).await;
        assert_eq!(text, "No messages in INBOX.\n");

        let only = |only| Ls {
            only: Some(only),
            ..ls_args(Some("INBOX"))
        };
        let text = printed(ls(&client, only(Only::Read), false)).await;
        assert_eq!(text, "No read messages in INBOX.\n");
        let none = printed_json(ls(&client, only(Only::Flagged), true)).await;
        assert_eq!(none["messages"], json!([]));
        client
            .set_flags(vec![MessageId(one)], Flags::SEEN, Flags::empty())
            .await
            .unwrap();
        let read = printed(ls(&client, only(Only::Read), false)).await;
        // The same line without its mark.
        let mut unmarked = listed[1].clone();
        unmarked.remove(1);
        assert_eq!(rows(&read), [unmarked]);
        let unread = printed_json(ls(&client, only(Only::Unread), true)).await;
        assert_eq!(subjects(&unread), ["two"]);

        assert_eq!(
            printed(ls(&client, ls_args(Some("Archive")), false)).await,
            "No messages in Archive.\n"
        );
        let err = ls(&client, ls_args(Some("Nowhere")), false)
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "no folder `Nowhere` in alice@example.com");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn search_finds_messages_here_and_on_the_server_when_asked() {
        let (fake, _dir, client) = synced_inbox().await;
        let text = printed(search(&client, search_args("subject:one"), false)).await;
        assert_eq!(
            text.lines()
                .next()
                .unwrap()
                .split_whitespace()
                .collect::<Vec<_>>(),
            ["ID", "DATE", "FOLDER", "FROM", "SUBJECT"]
        );
        let found = rows(&text);
        assert_eq!(found.len(), 1, "{text}");
        assert_eq!(found[0][1], "*");
        assert_eq!(found[0][4..], ["INBOX", "Alice", "one"]);
        let found = printed_json(search(&client, search_args("subject:one"), true)).await;
        assert_eq!(subjects(&found), ["one"]);
        // Every word has to match.
        let found = printed_json(search(&client, search_args("alice one"), true)).await;
        assert_eq!(subjects(&found), ["one"]);
        let found = printed_json(search(&client, search_args("alice"), true)).await;
        assert_eq!(subjects(&found), ["two", "one"]);
        let two = found["messages"][0]["id"].as_i64().unwrap();
        let page = |after| Search {
            limit: 1,
            after,
            ..search_args("alice")
        };
        let first = printed_json(search(&client, page(None), true)).await;
        assert_eq!(subjects(&first), ["two"]);
        let second = printed_json(search(&client, page(Some(two)), true)).await;
        assert_eq!(subjects(&second), ["one"]);

        assert_eq!(
            printed(search(&client, search_args("pelican"), false)).await,
            "No matches.\n"
        );
        let flagged = Search {
            only: Some(Only::Flagged),
            ..search_args("alice")
        };
        assert_eq!(
            printed(search(&client, flagged, false)).await,
            "No flagged matches.\n"
        );
        let none = printed_json(search(&client, search_args("pelican"), true)).await;
        assert_eq!(none["messages"], json!([]));

        // "Hello" is in the bodies, which are on the server only.
        let searches = || {
            let state = fake.state();
            let searches = state.log.iter().filter(|c| c.line.contains("SEARCH"));
            searches.count()
        };
        let before = searches();
        assert_eq!(
            printed(search(&client, search_args("hello"), false)).await,
            "No matches.\n"
        );
        assert_eq!(searches(), before);
        let on_server = Search {
            server: true,
            ..search_args("hello")
        };
        let found = printed_json(search(&client, on_server, true)).await;
        assert_eq!(subjects(&found), ["two", "one"]);
        assert!(searches() > before);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn search_stays_within_the_account_and_folder_named() {
        let (_fake, _dir, client) = synced_inbox().await;
        let mut state = ServerState::new("bob", "pw");
        state.inbox().append_simple("three");
        let bob_server = FakeImap::start(state).await;
        add_synced(&client, bob_server.port(), bob_server.port(), "bob").await;

        let within = |account: Option<&str>, folder: Option<&str>| Search {
            account: account.map(Into::into),
            folder: folder.map(Into::into),
            ..search_args("alice")
        };
        // By subject, in the order of the alphabet: Bob's message is as old as one of Alice's.
        let found = async |args| {
            let found = printed_json(search(&client, args, true)).await;
            let mut subjects: Vec<String> = subjects(&found).into_iter().map(Into::into).collect();
            subjects.sort();
            subjects
        };
        assert_eq!(found(within(None, None)).await, ["one", "three", "two"]);
        assert_eq!(
            found(within(Some("bob@example.com"), None)).await,
            ["three"]
        );
        assert_eq!(found(within(Some("1"), None)).await, ["one", "two"]);
        assert_eq!(
            found(within(Some("alice@example.com"), Some("INBOX"))).await,
            ["one", "two"]
        );
        assert_eq!(
            found(within(Some("alice@example.com"), Some("Archive"))).await,
            Vec::<String>::new()
        );

        // A folder is one account's: with several, which one has to be said.
        let err = search(&client, within(None, Some("INBOX")), true)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("--account"), "{err}");
        let err = search(
            &client,
            within(Some("bob@example.com"), Some("Archive")),
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(err.to_string(), "no folder `Archive` in bob@example.com");
        let err = search(&client, within(Some("carol@example.com"), None), true)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("no account matches"), "{err}");
    }
}
