//! Headless tests for user-defined account groups, their ordering, counters, and actions.

use catmail_core::{DraftBody, DraftContent};
use catmail_testkit::{FakeMailbox, ServerState};
use nsh_core::geometry::{Point, Points};
use nsh_testing::{DragOptions, Headless};

use super::{QUESTION, TestMail, WAIT, answer, open_message, wait_until};
use crate::shell;

fn create_group(app: &mut Headless, on: &str, name: &str) {
    app.right_click(on).unwrap();
    app.choose_menu_item("New group").unwrap();
    app.type_text("label:New group", name).unwrap();
    app.press("Create").unwrap();
    app.wait_for_gone("label:New group", WAIT).unwrap();
    app.wait_for_within(&format!("text:{name}"), WAIT).unwrap();
}

fn add_account_to_group(app: &mut Headless, account: &str, group: &str) {
    app.right_click(account).unwrap();
    app.choose_menu_item(&format!("Add to group > {group}"))
        .unwrap();
}

fn middle(app: &Headless, selector: &str) -> (f32, f32) {
    let bounds = app.screen().layout(selector).unwrap().unwrap().bounds;
    (
        bounds.origin.x.0 + bounds.size.width.0 / 2.0,
        bounds.origin.y.0 + bounds.size.height.0 / 2.0,
    )
}

/// Vertical drag offset from `from` to the upper/lower half (`below` positive) of `onto`.
fn way(app: &Headless, from: &str, onto: &str, below: f32) -> Point<Points> {
    let from = middle(app, from);
    let onto = middle(app, onto).1 + below;
    point(0.0, onto - from.1)
}

fn point(x: f32, y: f32) -> Point<Points> {
    nsh_core::geometry::point(Points(x), Points(y))
}

fn group_by_name(name: &str) -> catmail_frontend::settings::sidebar::AccountGroup {
    shell::settings()
        .sidebar
        .groups
        .into_iter()
        .find(|group| group.name == name)
        .unwrap_or_else(|| panic!("no group {name}"))
}

#[test]
fn groups_are_created_filled_renamed_deleted_and_remember_collapse() {
    let mail = TestMail::start();
    let account = mail.account.unwrap();
    let (mut desktop, main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    // Right-clicking empty sidebar space creates a new expanded group at the end.
    create_group(app, "id:sidebar-scroll", "Work");
    wait_until("Work is saved", || {
        shell::settings()
            .sidebar
            .groups
            .iter()
            .any(|group| group.name == "Work")
    });
    let work = group_by_name("Work").id;

    // The account context menu toggles its membership in a group.
    add_account_to_group(app, "text:alice@example.com >> nth=0", "Work");
    wait_until("the account joins Work", || {
        shell::settings().sidebar.includes(work, account)
    });
    app.wait_for_within("label:Collapse Work", WAIT).unwrap();
    app.press("id:sidebar-scroll >> text:Work").unwrap();
    app.wait_for_within("id:item-count >> nth=0", WAIT).unwrap();

    // Collapsing a group is saved and restored when the main window is reopened.
    app.press("label:Collapse Work").unwrap();
    app.wait_for_within("label:Expand Work", WAIT).unwrap();
    wait_until("Work stays collapsed", || {
        !shell::settings().sidebar.group_open(work)
    });
    desktop.close(&main);
    desktop.wait_closed(&main);
    shell::show_at(None);
    let reopened = desktop.window(shell::APP_NAME);
    let app = &mut desktop.app;
    app.wait_for_within(&reopened.at("text:Work"), WAIT)
        .unwrap();
    app.wait_for_within(&reopened.at("label:Expand Work"), WAIT)
        .unwrap();

    // Renaming from the group menu updates its label.
    app.right_click("id:sidebar-scroll >> text:Work").unwrap();
    app.choose_menu_item("Rename").unwrap();
    let rename = "label:Rename “Work”";
    app.wait_for_within(rename, WAIT).unwrap();
    app.clear(rename).unwrap();
    app.type_text(rename, "Office").unwrap();
    app.submit(rename).unwrap();
    app.wait_for_within("text:Office", WAIT).unwrap();
    app.wait_for_gone("text:Work", WAIT).unwrap();
    wait_until("the group is renamed", || {
        shell::settings()
            .sidebar
            .groups
            .iter()
            .any(|group| group.name == "Office")
    });

    // The group menu can also add another group; it lands at the end.
    create_group(app, "id:sidebar-scroll >> text:Office", "Contacts");
    wait_until("Contacts is saved after Office", || {
        shell::settings()
            .sidebar
            .root_order()
            .iter()
            .map(|root| format!("{root:?}"))
            .collect::<Vec<_>>()
            == ["AllInboxes", "Group(GroupId(1))", "Group(GroupId(2))"]
    });
    let office_y = middle(app, "id:sidebar-scroll >> text:Office").1;
    let contacts_y = middle(app, "id:sidebar-scroll >> text:Contacts").1;
    assert!(office_y < contacts_y, "new group lands at the end");

    // An account may belong to several groups; the menu toggles one membership at a time.
    add_account_to_group(app, "text:alice@example.com >> nth=0", "Contacts");
    wait_until("the account is in both groups", || {
        let sidebar = shell::settings().sidebar;
        let office = sidebar.groups.iter().find(|g| g.id == work).unwrap().id;
        let contacts = sidebar
            .groups
            .iter()
            .find(|g| g.name == "Contacts")
            .unwrap()
            .id;
        sidebar.includes(office, account) && sidebar.includes(contacts, account)
    });
    add_account_to_group(app, "text:alice@example.com >> nth=0", "Contacts");
    wait_until("Contacts no longer holds the account", || {
        let sidebar = shell::settings().sidebar;
        let contacts = sidebar
            .groups
            .iter()
            .find(|g| g.name == "Contacts")
            .unwrap()
            .id;
        !sidebar.includes(contacts, account) && sidebar.includes(work, account)
    });

    // Deleting asks first, then leaves the account untouched.
    app.right_click("id:sidebar-scroll >> text:Contacts")
        .unwrap();
    app.choose_menu_item("Delete").unwrap();
    app.wait_for_within(QUESTION, WAIT).unwrap();
    answer(app, "Delete");
    app.wait_for_gone("text:Contacts", WAIT).unwrap();
    wait_until("Contacts is removed", || {
        !shell::settings()
            .sidebar
            .groups
            .iter()
            .any(|group| group.name == "Contacts")
    });
    assert!(shell::settings().sidebar.includes(work, account));
}

#[test]
fn a_group_shows_only_its_accounts_and_scopes_unified_folders() {
    let mail = TestMail::start();
    let account = mail.account.unwrap();
    let projects =
        pollster::block_on(mail.client.create_folder(account, None, "Projects")).unwrap();
    assert_eq!(projects.name, "Projects");
    mail.imap
        .state()
        .mailbox_mut("Projects")
        .append_simple("Alice project");
    pollster::block_on(mail.client.sync_account(account)).unwrap();

    let mut bob = ServerState::new("bob", "pw");
    bob.inbox().append_simple("Bob inbox");
    let mut bob_projects = FakeMailbox::new("Projects");
    bob_projects.append_simple("Bob project");
    bob.mailboxes.push(bob_projects);
    let (_bob_server, bob_account) = mail.add_account(bob);
    let draft = |subject: &str| DraftContent {
        subject: subject.into(),
        to: Vec::new(),
        cc: Vec::new(),
        bcc: Vec::new(),
        body: DraftBody::plain("body"),
        quote: None,
    };
    pollster::block_on(
        mail.client
            .create_draft(account, None, draft("Alice draft"), Vec::new()),
    )
    .unwrap();
    pollster::block_on(
        mail.client
            .create_draft(bob_account, None, draft("Bob draft"), Vec::new()),
    )
    .unwrap();

    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("4 unread").unwrap();

    create_group(app, "id:sidebar-scroll", "Work");
    let work = group_by_name("Work").id;
    add_account_to_group(app, "text:bob@example.com >> nth=0", "Work");
    wait_until("Bob joins Work", || {
        shell::settings().sidebar.includes(work, bob_account)
    });

    // Selecting the group lists only Bob's INBOX messages.
    app.press("text:Work").unwrap();
    app.wait_for_within("Bob inbox", WAIT).unwrap();
    assert!(
        !app.screen().shows("Lunch on Friday"),
        "Work listed another account's mail"
    );

    // All Inboxes lists a merged Inbox folder; the group's Inbox is scoped to its accounts.
    app.press("id:sidebar-scroll >> text:Inbox >> nth=0")
        .unwrap();
    app.wait_for_within("Lunch on Friday", WAIT).unwrap();
    app.wait_for_within("Bob inbox", WAIT).unwrap();
    app.press("id:sidebar-scroll >> text:Inbox >> nth=1")
        .unwrap();
    app.wait_for_within("Bob inbox", WAIT).unwrap();
    assert!(
        !app.screen().shows("Lunch on Friday"),
        "Work's Inbox listed another account's mail"
    );

    // All Inboxes has the merged Projects folder; Work has only Bob's copy.
    app.wait_for_within("text:Projects >> nth=0", WAIT).unwrap();
    app.press("text:Projects >> nth=0").unwrap();
    app.wait_for_within("Alice project", WAIT).unwrap();
    app.wait_for_within("Bob project", WAIT).unwrap();
    app.press("text:Projects >> nth=1").unwrap();
    app.wait_for_within("Bob project", WAIT).unwrap();
    assert!(
        !app.screen().shows("Alice project"),
        "Work's Projects listed another account's mail"
    );

    // Drafts is a combined folder under both All Inboxes and Work, scoped the same way.
    app.press("id:sidebar-scroll >> text:Drafts >> nth=1")
        .unwrap();
    app.wait_for_within("Bob draft", WAIT).unwrap();
    assert!(
        !app.screen().shows("Alice draft"),
        "Work's Drafts listed another account's drafts"
    );
    app.press("id:sidebar-scroll >> text:Drafts >> nth=0")
        .unwrap();
    app.wait_for_within("Alice draft", WAIT).unwrap();
    app.wait_for_within("Bob draft", WAIT).unwrap();
}

#[test]
fn inbox_count_always_shows_and_drops_as_messages_are_read() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();
    // The Inbox counter is visible without selecting or hovering it.
    wait_until("the Inbox counter shows 3", || {
        app.screen()
            .count("id:sidebar-scroll >> id:item-count")
            .unwrap()
            == 1
            && app.screen().shows("3")
    });
    for (subject, remaining) in [
        ("Lunch on Friday", 2),
        ("Quarterly report", 1),
        ("Weekend plans", 0),
    ] {
        open_message(app, subject);
        wait_until("the engine unread count follows", || {
            pollster::block_on(mail.client.count_unread_in_inboxes()).unwrap() as i32 == remaining
        });
        if remaining > 0 {
            let value = remaining.to_string();
            app.wait_for_within(&format!("id:sidebar-scroll >> text:{value}"), WAIT)
                .unwrap();
        } else {
            app.wait_for_gone("id:sidebar-scroll >> id:item-count", WAIT)
                .unwrap();
        }
    }
}

#[test]
fn mark_all_as_read_on_a_folder_marks_the_server_messages_read() {
    let mail = TestMail::start();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    app.right_click("id:sidebar-scroll >> text:Inbox").unwrap();
    app.choose_menu_item("Mark All as Read").unwrap();
    app.wait_for_gone("3 unread", WAIT).unwrap();
    wait_until("the server INBOX is read", || {
        mail.imap
            .state()
            .inbox()
            .messages
            .iter()
            .all(|message| message.flags.iter().any(|flag| flag == "\\Seen"))
    });
    assert_eq!(mail.on_server("INBOX").len(), 3);
}

#[test]
fn mark_all_as_read_on_a_folder_inside_a_group_marks_only_that_folder() {
    let mail = TestMail::start();
    let account = mail.account.unwrap();
    pollster::block_on(mail.client.create_folder(account, None, "Projects")).unwrap();
    mail.imap
        .state()
        .mailbox_mut("Projects")
        .append_simple("Group plan");
    pollster::block_on(mail.client.sync_account(account)).unwrap();
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("3 unread").unwrap();

    create_group(app, "id:sidebar-scroll", "Work");
    let work = group_by_name("Work").id;
    add_account_to_group(app, "text:alice@example.com >> nth=0", "Work");
    wait_until("the account joins Work", || {
        shell::settings().sidebar.includes(work, account)
    });
    // The group's unified Projects folder is listed before the account's copy.
    app.right_click("id:sidebar-scroll >> text:Projects >> nth=0")
        .unwrap();
    app.choose_menu_item("Mark All as Read").unwrap();
    wait_until("the server Projects folder is read", || {
        let state = mail.imap.state();
        let projects = state
            .mailboxes
            .iter()
            .find(|m| m.name == "Projects")
            .unwrap();
        !projects.messages.is_empty()
            && projects
                .messages
                .iter()
                .all(|message| message.flags.iter().any(|flag| flag == "\\Seen"))
    });
    // INBOX was not touched by the folder action.
    assert!(
        mail.imap
            .state()
            .inbox()
            .messages
            .iter()
            .any(|message| !message.flags.iter().any(|flag| flag == "\\Seen"))
    );
}

#[test]
fn groups_reorder_by_dragging_above_accounts() {
    let mail = TestMail::start();
    let alice = mail.account.unwrap();
    let mut bob = ServerState::new("bob", "pw");
    bob.inbox().append_simple("Bob inbox");
    let (_bob_server, bob_account) = mail.add_account(bob);
    let (mut desktop, _main) = mail.open();
    let app = &mut desktop.app;
    app.wait_for("4 unread").unwrap();

    shell::update_settings(|settings| {
        let work = settings.sidebar.create_group("Work".into());
        settings.sidebar.toggle_account(work, alice);
        let contacts = settings.sidebar.create_group("Contacts".into());
        settings.sidebar.toggle_account(contacts, bob_account);
    });
    app.wait_for_within("text:Work", WAIT).unwrap();
    app.wait_for_within("text:Contacts", WAIT).unwrap();

    let roots = || {
        shell::settings()
            .sidebar
            .root_order()
            .into_iter()
            .map(|root| format!("{root:?}"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        roots(),
        ["AllInboxes", "Group(GroupId(1))", "Group(GroupId(2))"]
    );

    // Drop Contacts on the upper half of Work: Contacts goes first.
    let drag_to = way(app, "text:Contacts", "text:Work", -6.0);
    app.drag("text:Contacts", drag_to, DragOptions::default())
        .unwrap();
    wait_until("Contacts moves above Work", || {
        roots() == ["AllInboxes", "Group(GroupId(2))", "Group(GroupId(1))"]
    });
    app.wait_for_within("text:Work", WAIT).unwrap();
    wait_until("the group rows follow the new order", || {
        middle(app, "text:Contacts").1 < middle(app, "text:Work").1
    });
    let top = |app: &Headless, selector: &str| middle(app, selector).1;
    assert!(top(app, "text:Contacts") < top(app, "text:Work"));
    assert!(top(app, "text:Work") < top(app, "id:sidebar-scroll >> text:alice@example.com"));
}
