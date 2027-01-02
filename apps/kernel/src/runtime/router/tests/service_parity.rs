// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Rows 1139–1141: the `files`, `notifications` and `machines` room commands.
//! Every command executes the same kernel request path the person's UI uses, is found through
//! chariox.commands.docs/search rather than listed as a tool, and preserves Vault-locked /
//! state-guard / Trash-boundary refusals.
use super::*;
use crate::config::PersistedMachineRegistration;
use crate::local::{
    GetPersonInboxRequest, KernelConnectionClass, ListKernelDirectoryRequest,
    ListNotificationSubscriptionsRequest, ListRemoteMachinesRequest, LocalDaemonRequest,
    LocalDaemonResponse, PersonInboxCardBody,
};
use crate::test_support::TestTempDir;
use crate::transport::runtime_tools::RuntimeToolResult;

struct ParityFixture {
    _temp: TestTempDir,
    _env_guard: crate::env_lock::EnvGuard,
    root: std::path::PathBuf,
    workspace: std::path::PathBuf,
    router: Arc<CommandRouter>,
    auth: String,
    session_id: String,
    agent_id: String,
}

fn fixture(label: &str) -> ParityFixture {
    let env_guard = crate::env_lock::lock();
    let temp = TestTempDir::new(&format!("parity-{label}"));
    let root = temp.path().to_path_buf();
    let home = root.join("home");
    let chariox_home = root.join("chariox-home");
    let workspace = home.join("work");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(chariox_home.join("logs")).unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("CHARIOX_HOME", &chariox_home);
    std::env::remove_var("XDG_DATA_HOME");

    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let run = launch_test_provider(
        &mut app,
        session.id(),
        agent.id(),
        "dev-stub",
        "dev-stub",
        "parity-model",
    );
    let auth = run.runtime_mcp_auth_token().unwrap().to_string();
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        8,
    ));
    ParityFixture {
        _temp: temp,
        _env_guard: env_guard,
        root,
        workspace,
        router,
        auth,
        session_id: session.id().to_string(),
        agent_id: agent.id().to_string(),
    }
}

impl ParityFixture {
    async fn call_tool(
        &self,
        tool: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        self.router
            .dispatch_authenticated_runtime_tool_call(&self.auth, tool, arguments)
            .await
    }

    /// Runs `<family> <action> '<json>'` through chariox.room.run_command; a refusal is its error text.
    async fn run(
        &self,
        family: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, String> {
        let mut arguments = arguments.as_object().cloned().unwrap_or_default();
        let action = arguments
            .remove("action")
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap();
        let command = format!(
            "{family} {action} '{}'",
            serde_json::Value::Object(arguments)
        );
        let result = self
            .router
            .dispatch_authenticated_runtime_tool_call(
                &self.auth,
                "chariox.room.run_command",
                serde_json::json!({ "command": command }),
            )
            .await
            .map_err(|error| error.to_string())?;
        // A refusal comes back as the room command's failure ({command, error}); a result the
        // action itself reports (ok false with its own payload) stays a result.
        match (
            result.ok,
            result.payload.get("command"),
            result.payload["error"].as_str(),
        ) {
            (false, Some(_), Some(error)) => Err(error.to_owned()),
            _ => Ok(result),
        }
    }

    /// Runs one raw command line through chariox.room.run_command.
    async fn run_line(&self, command: &str) -> RuntimeToolResult {
        self.router
            .dispatch_authenticated_runtime_tool_call(
                &self.auth,
                "chariox.room.run_command",
                serde_json::json!({ "command": command }),
            )
            .await
            .unwrap()
    }

    async fn person_request(
        &self,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let mut command = KernelCommand::from_local_request("person-parity", None, None, &request);
        command.caller = command
            .caller
            .with_connection_class(KernelConnectionClass::Terminal);
        self.router.dispatch(command, request).await
    }

    async fn external_request(
        &self,
        grant: &str,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let mut command =
            KernelCommand::from_local_request("external-parity", None, None, &request);
        command.caller.caller_id = grant.into();
        command.caller.connection_class = Some(KernelConnectionClass::ExternalAgent);
        command.caller.user_id = Some(crate::session::DEFAULT_LOCAL_USER_ID.into());
        self.router.dispatch(command, request).await
    }
}

/// An agent finds each command by what it wants to do, and reads its actions in the docs.
#[tokio::test]
async fn service_commands_are_found_through_command_search_and_docs() {
    let f = fixture("discovery");
    for (query, family, action) in [
        ("empty the trash", "files", "empty_trash"),
        (
            "snooze or dismiss a notification",
            "notifications",
            "list_inbox",
        ),
        ("forget an offline machine", "machines", "undo_forget"),
    ] {
        let found = f
            .call_tool(
                "chariox.commands.search",
                serde_json::json!({ "query": query }),
            )
            .await
            .unwrap();
        let names: Vec<&str> = found.payload["commands"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|doc| doc["name"].as_str())
            .collect();
        assert!(names.contains(&family), "{query}: {names:?}");
        let docs = f
            .call_tool(
                "chariox.commands.docs",
                serde_json::json!({ "command": family }),
            )
            .await
            .unwrap();
        assert!(docs.ok, "{:?}", docs.payload);
        assert!(
            docs.payload["description"]
                .as_str()
                .unwrap()
                .contains(action),
            "{family}: {:?}",
            docs.payload
        );
    }
}

#[tokio::test]
async fn row_1139_files_mkdir_move_conflict_and_empty_trash() {
    let f = fixture("files");
    let created_dir = f.workspace.join("reports/q4");
    let mkdir_res = f
        .run(
            "files",
            serde_json::json!({ "action": "mkdir", "path": created_dir.display().to_string() }),
        )
        .await
        .unwrap();
    assert!(mkdir_res.ok, "{:?}", mkdir_res.payload);
    assert!(created_dir.is_dir());

    // Kernel state / Vault paths are refused.
    let state_dir = f.root.join("chariox-home/evil");
    let refused = f
        .run(
            "files",
            serde_json::json!({ "action": "mkdir", "path": state_dir.display().to_string() }),
        )
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("state"), "{refused}");
    assert!(!state_dir.exists());

    // Rename / move + conflict resolution (fail, keep_both, replace).
    let src1 = f.workspace.join("draft.txt");
    let src2 = f.workspace.join("draft2.txt");
    let src3 = f.workspace.join("draft3.txt");
    std::fs::write(&src1, b"v1").unwrap();
    std::fs::write(&src2, b"v2").unwrap();
    std::fs::write(&src3, b"v3").unwrap();

    let moved = f
        .run(
            "files",
            serde_json::json!({
                "action": "move",
                "source": src1.display().to_string(),
                "destination_folder": created_dir.display().to_string(),
                "name": "final.txt",
            }),
        )
        .await
        .unwrap();
    assert!(moved.ok, "{:?}", moved.payload);
    assert!(!src1.exists());
    assert_eq!(std::fs::read(created_dir.join("final.txt")).unwrap(), b"v1");

    // Name clash with conflict=fail leaves source and destination untouched.
    let clash_fail = f
        .run(
            "files",
            serde_json::json!({
                "action": "move",
                "source": src2.display().to_string(),
                "destination_folder": created_dir.display().to_string(),
                "name": "final.txt",
                "conflict": "fail",
            }),
        )
        .await
        .unwrap();
    assert!(!clash_fail.ok);
    assert!(src2.exists());
    assert_eq!(std::fs::read(created_dir.join("final.txt")).unwrap(), b"v1");

    // Resolve with keep_both.
    let keep_both = f
        .run(
            "files",
            serde_json::json!({
                "action": "move",
                "source": src2.display().to_string(),
                "destination_folder": created_dir.display().to_string(),
                "name": "final.txt",
                "conflict": "keep_both",
            }),
        )
        .await
        .unwrap();
    assert!(keep_both.ok, "{:?}", keep_both.payload);
    assert!(!src2.exists());

    // Resolve with replace.
    let replaced = f
        .run(
            "files",
            serde_json::json!({
                "action": "move",
                "source": src3.display().to_string(),
                "destination_folder": created_dir.display().to_string(),
                "name": "final.txt",
                "conflict": "replace",
            }),
        )
        .await
        .unwrap();
    assert!(replaced.ok, "{:?}", replaced.payload);
    assert_eq!(std::fs::read(created_dir.join("final.txt")).unwrap(), b"v3");

    // Person's ListKernelDirectory sees the exact moved & conflict-resolved entries.
    let listed = f
        .person_request(LocalDaemonRequest::ListKernelDirectory(
            ListKernelDirectoryRequest {
                path: created_dir.display().to_string(),
                offset: 0,
            },
        ))
        .await
        .unwrap();
    let names: Vec<String> = match listed {
        LocalDaemonResponse::KernelDirectoryListed { entries, .. } => {
            entries.into_iter().map(|e| e.name).collect()
        }
        other => panic!("expected directory listing, got {other:?}"),
    };
    assert!(names.contains(&"final.txt".to_string()), "{names:?}");
    assert_eq!(names.len(), 2, "keep_both created a second file: {names:?}");

    // Trash + empty_trash (and refusal outside Trash).
    let to_trash = created_dir.join("final.txt");
    let trashed = f
        .call_tool(
            "chariox.files.trash",
            serde_json::json!({ "paths": [to_trash.display().to_string()] }),
        )
        .await
        .unwrap();
    assert!(trashed.ok, "{:?}", trashed.payload);
    let trash_path = trashed.payload["trashed"][0]["trash_path"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(std::path::Path::new(&trash_path).exists());

    let outside = f.workspace.join("outside.txt");
    std::fs::write(&outside, b"keep").unwrap();
    let outside_res = f
        .run(
            "files",
            serde_json::json!({
                "action": "empty_trash",
                "trash_paths": [outside.display().to_string()],
            }),
        )
        .await
        .unwrap();
    assert!(!outside_res.ok, "{:?}", outside_res.payload);
    assert!(outside.exists());

    let emptied = f
        .run(
            "files",
            serde_json::json!({ "action": "empty_trash", "all": true }),
        )
        .await
        .unwrap();
    assert!(emptied.ok, "{:?}", emptied.payload);
    assert!(!std::path::Path::new(&trash_path).exists());
    assert!(outside.exists());
}

#[tokio::test]
async fn row_1140_notifications_inbox_and_subscriptions() {
    let f = fixture("notifications");

    let notified = f
        .call_tool(
            "chariox.notify_person",
            serde_json::json!({ "title": "Build finished", "body": "All checks passed" }),
        )
        .await
        .unwrap();
    assert!(notified.ok, "{:?}", notified.payload);
    let card_id = notified.payload["card_id"].as_str().unwrap().to_string();

    let listed = f
        .run(
            "notifications",
            serde_json::json!({ "action": "list_inbox" }),
        )
        .await
        .unwrap();
    assert!(listed.ok);
    let cards = listed.payload["cards"].as_array().unwrap();
    assert!(cards.iter().any(|c| c["card_id"] == card_id));

    let read = f
        .run(
            "notifications",
            serde_json::json!({ "action": "mark_read", "card_ids": [card_id] }),
        )
        .await
        .unwrap();
    assert!(read.ok);
    match f
        .person_request(LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest))
        .await
        .unwrap()
    {
        LocalDaemonResponse::PersonInbox { cards, .. } => {
            let card = cards.iter().find(|c| c.card_id == card_id).unwrap();
            match &card.body {
                PersonInboxCardBody::Notice(notice) => assert!(notice.read),
                other => panic!("expected notice, got {other:?}"),
            }
        }
        other => panic!("unexpected {other:?}"),
    }

    let muted = f
        .run(
            "notifications",
            serde_json::json!({
                "action": "mute",
                "agent_id": f.agent_id,
            }),
        )
        .await
        .unwrap();
    assert!(muted.ok);
    match f
        .person_request(LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest))
        .await
        .unwrap()
    {
        LocalDaemonResponse::PersonInbox { mutes, .. } => {
            assert_eq!(mutes.len(), 1);
            assert_eq!(mutes[0].agent_id, f.agent_id);
        }
        other => panic!("unexpected {other:?}"),
    }

    let unmuted = f
        .run(
            "notifications",
            serde_json::json!({
                "action": "unmute",
                "agent_id": f.agent_id,
            }),
        )
        .await
        .unwrap();
    assert!(unmuted.ok);

    let dismissed = f
        .run(
            "notifications",
            serde_json::json!({ "action": "dismiss", "card_ids": [card_id] }),
        )
        .await
        .unwrap();
    assert!(dismissed.ok);
    match f
        .person_request(LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest))
        .await
        .unwrap()
    {
        LocalDaemonResponse::PersonInbox { cards, mutes, .. } => {
            assert!(cards.is_empty());
            assert!(mutes.is_empty());
        }
        other => panic!("unexpected {other:?}"),
    }

    let subs = f
        .run(
            "notifications",
            serde_json::json!({ "action": "list_subscriptions" }),
        )
        .await
        .unwrap();
    assert!(subs.ok);
    let person_subs = f
        .person_request(LocalDaemonRequest::ListNotificationSubscriptions(
            ListNotificationSubscriptionsRequest,
        ))
        .await
        .unwrap();
    assert_eq!(subs.payload, serde_json::to_value(person_subs).unwrap());
}

fn notice_is_read(cards: &[crate::local::PersonInboxCard], card_id: &str) -> Option<bool> {
    cards
        .iter()
        .find(|card| card.card_id == card_id)
        .map(|card| match &card.body {
            PersonInboxCardBody::Notice(notice) => notice.read,
            other => panic!("expected a notice, got {other:?}"),
        })
}

impl ParityFixture {
    async fn person_inbox(&self) -> Vec<crate::local::PersonInboxCard> {
        match self
            .person_request(LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest))
            .await
            .unwrap()
        {
            LocalDaemonResponse::PersonInbox { cards, .. } => cards,
            other => panic!("unexpected {other:?}"),
        }
    }

    async fn notify(&self, title: &str, body: &str) -> String {
        // Each notice a distinct millisecond, so newest first is one order.
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        let notified = self
            .call_tool(
                "chariox.notify_person",
                serde_json::json!({ "title": title, "body": body }),
            )
            .await
            .unwrap();
        notified.payload["card_id"].as_str().unwrap().to_string()
    }

    /// The `notifications` room command, as an agent runs it.
    async fn inbox_tool(&self, arguments: serde_json::Value) -> Result<serde_json::Value, String> {
        self.run("notifications", arguments)
            .await
            .map(|result| result.payload)
    }
}

/// Row 1247: an agent acting for the person lists the Notification Center as the person sees it,
/// opens a card, answers a decision, marks a notice read, dismisses one and clears a group.
#[tokio::test]
async fn row_1247_agent_reads_and_acts_on_the_notification_center() {
    let f = fixture("inbox-1247");
    let long = "x".repeat(300);
    let build = f.notify("Build finished", &long).await;
    let deploy = f.notify("Deploy done", "Production is on 1.2").await;
    let mut passkey_rx = f
        .router
        .runtime_state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &f.session_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::session::RuntimeInteraction::for_kernel_operation(
                "passkey-1247",
                "operation-passkey-1247",
                "Approve transfer?",
                "Requires the passkey",
                vec![
                    crate::session::RuntimeInteractionChoice::new("deny", "Cancel", "deny", None),
                    crate::session::RuntimeInteractionChoice::new(
                        "allow", "Approve", "allow", None,
                    )
                    .requiring_passkey(),
                ],
            ),
        )
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    f.router
        .runtime_state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &f.session_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::session::RuntimeInteraction::for_kernel_operation(
                "ask-1247",
                "operation-ask-1247",
                "Run the tests?",
                "The suite takes ten minutes",
                vec![
                    crate::session::RuntimeInteractionChoice::new("deny", "Cancel", "deny", None),
                    crate::session::RuntimeInteractionChoice::new(
                        "allow", "Approve", "allow", None,
                    ),
                ],
            ),
        )
        .await
        .unwrap();

    // The list puts what needs the person first, every card naming its machine, group and actions.
    let listed = f
        .inbox_tool(serde_json::json!({ "action": "list_inbox" }))
        .await
        .unwrap();
    let cards = listed["cards"].as_array().unwrap();
    let ids = cards
        .iter()
        .map(|card| card["card_id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        ids,
        ["ask-1247", "passkey-1247", deploy.as_str(), build.as_str()],
        "{listed}"
    );
    assert_eq!(cards[0]["section"], "needs_you");
    assert_eq!(listed["mutes"], serde_json::json!([]), "{listed}");
    assert_eq!(
        cards[0]["actions"],
        serde_json::json!(["Cancel (id deny)", "Approve (id allow)"])
    );
    assert_eq!(cards[1]["section"], "needs_you");
    assert_eq!(
        cards[1]["actions"],
        serde_json::json!([
            "Cancel (the person only: it needs the passkey)",
            "Approve (the person only: it needs the passkey)"
        ]),
        "the listing marks every choice of a person-only decision with its reason"
    );
    assert_eq!(cards[3]["section"], "information");
    assert_eq!(
        cards[3]["actions"],
        serde_json::json!(["Mark read (id read)", "Dismiss (id dismiss)"])
    );
    assert_eq!(
        cards[3]["preview"].as_str().unwrap().len(),
        200,
        "a list row previews the text"
    );
    let machine = cards[3]["machine"].as_str().unwrap().to_owned();
    assert!(
        cards[3]["group"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{machine} › ")),
        "{listed}"
    );

    // This machine named as listed is asked here.
    let mine = f
        .inbox_tool(serde_json::json!({ "action": "list_inbox", "machine": machine }))
        .await
        .unwrap();
    assert_eq!(mine["cards"].as_array().unwrap().len(), 4, "{mine}");

    // Acting on a person-only decision is refused with the listing's reason, leaving it open.
    let refused = f
        .inbox_tool(
            serde_json::json!({ "action": "act", "card_ids": ["passkey-1247"], "choice": "allow" }),
        )
        .await
        .unwrap_err();
    assert!(
        refused.contains("Only the person can answer this card (it needs the passkey)"),
        "{refused}"
    );
    assert!(passkey_rx.try_recv().is_err());

    let unread_notices = f
        .inbox_tool(
            serde_json::json!({ "action": "list_inbox", "section": "information", "unread": true }),
        )
        .await
        .unwrap();
    assert_eq!(unread_notices["cards"].as_array().unwrap().len(), 2);

    // Show gives the full text and the actions act takes.
    let shown = f
        .inbox_tool(serde_json::json!({ "action": "show", "card_ids": [build] }))
        .await
        .unwrap();
    assert_eq!(shown["card"]["body"]["notice"]["body"], long.as_str());
    assert_eq!(shown["actions"][0], "Mark read (id read)");
    let two = f
        .inbox_tool(serde_json::json!({ "action": "show", "card_ids": [build, deploy] }))
        .await
        .unwrap_err()
        .to_string();
    assert!(two.contains("names one card"), "{two}");

    // Read it: the person's Inbox shows it read.
    f.inbox_tool(serde_json::json!({ "action": "act", "card_ids": [build], "choice": "read" }))
        .await
        .unwrap();
    assert_eq!(notice_is_read(&f.person_inbox().await, &build), Some(true));

    // A reply on a choice that takes none is refused, not dropped.
    let dropped = f
        .inbox_tool(serde_json::json!({ "action": "act", "card_ids": ["ask-1247"], "choice": "approve", "reply": "only staging" }))
        .await
        .unwrap_err()
        .to_string();
    assert!(dropped.contains("takes no typed answer"), "{dropped}");

    // Approve by its label: the decision is answered and leaves the Inbox.
    f.inbox_tool(
        serde_json::json!({ "action": "act", "card_ids": ["ask-1247"], "choice": "approve" }),
    )
    .await
    .unwrap();
    assert!(f
        .person_inbox()
        .await
        .iter()
        .all(|card| card.card_id != "ask-1247"));

    // An action the card does not take is refused with the ones it does.
    let wrong = f
        .inbox_tool(
            serde_json::json!({ "action": "act", "card_ids": [deploy], "choice": "approve" }),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        wrong.contains("Mark read (id read), Dismiss (id dismiss)"),
        "{wrong}"
    );

    // A batch finds every card's machine in one listing and names the ids it did not find.
    let marked = f
        .inbox_tool(serde_json::json!({ "action": "mark_read", "card_ids": [deploy, " gone "] }))
        .await
        .unwrap();
    assert_eq!(
        marked["changed"][0]["card_ids"],
        serde_json::json!([deploy])
    );
    assert_eq!(marked["not_found"], serde_json::json!(["gone"]));
    let stale = f
        .inbox_tool(serde_json::json!({ "action": "mark_read", "card_ids": ["gone"] }))
        .await
        .unwrap_err()
        .to_string();
    assert!(stale.contains("No card gone"), "{stale}");
    assert_eq!(notice_is_read(&f.person_inbox().await, &deploy), Some(true));

    // Dismiss one, then Clear the rest of its group: notices clear, needs-you stays open.
    f.inbox_tool(serde_json::json!({ "action": "act", "card_ids": [deploy], "choice": "dismiss" }))
        .await
        .unwrap();
    assert_eq!(notice_is_read(&f.person_inbox().await, &deploy), None);
    let group = cards[3]["group"].as_str().unwrap();
    let unknown = f
        .inbox_tool(serde_json::json!({ "action": "clear_group", "group": "nowhere" }))
        .await
        .unwrap_err()
        .to_string();
    assert!(unknown.contains(group), "{unknown}");
    let cleared = f
        .inbox_tool(serde_json::json!({ "action": "clear_group", "group": group }))
        .await
        .unwrap();
    assert_eq!(
        cleared["cleared"][0]["card_ids"],
        serde_json::json!([build])
    );
    assert_eq!(cleared["failed"], serde_json::json!([]));
    let remaining = f.person_inbox().await;
    assert_eq!(
        remaining
            .iter()
            .map(|card| card.card_id.as_str())
            .collect::<Vec<_>>(),
        ["passkey-1247"],
        "clear_group never dismisses a needs-you card"
    );
    let only_needs_you = f
        .inbox_tool(serde_json::json!({ "action": "clear_group", "group": group }))
        .await
        .unwrap_err();
    assert!(
        only_needs_you.contains("holds only cards that wait for an answer"),
        "{only_needs_you}"
    );
    assert!(passkey_rx.try_recv().is_err());
}

/// Row 3229: the owner's agent answers the question about an App update the kernel began, which is in no
/// Room. An install question stays with the person: the agent may have begun that install itself.
#[tokio::test]
async fn row_3229_an_agent_of_the_owner_answers_an_update_question_but_no_install_question() {
    let f = fixture("inbox-3229");
    let ask = |request_id: &str, card: &str| {
        let interaction = crate::session::RuntimeInteraction::for_kernel_operation(
            card,
            format!("install:{card}"),
            "Update App",
            "Board 1.1.0 asks for new rights:\n- Write to your clipboard",
            vec![
                crate::session::RuntimeInteractionChoice::new("approve", "Update", "approve", None),
                crate::session::RuntimeInteractionChoice::new(
                    "decline", "Not now", "decline", None,
                ),
            ],
        )
        .with_app_install(crate::local::AppInstallPresentation {
            request_id: request_id.into(),
            operation: crate::local::AppInstallPromptOperation::Update,
            review: serde_json::json!({}),
        })
        .without_timeout();
        f.router.runtime_state.create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("app_update"),
            "",
            crate::session::DEFAULT_LOCAL_USER_ID,
            interaction,
        )
    };
    let mut update = ask("store-auto-update-3229", "app_install_3229a")
        .await
        .unwrap();
    let mut asked_for = ask("asked-for-3229", "app_install_3229b").await.unwrap();
    let act = |card: &str| {
        f.inbox_tool(
            serde_json::json!({ "action": "act", "card_ids": [card], "choice": "approve" }),
        )
    };
    let refused = act("app_install_3229b").await;
    assert!(refused.is_err(), "{refused:?}");
    assert!(asked_for.try_recv().is_err(), "the person is still asked");
    act("app_install_3229a").await.unwrap();
    assert_eq!(
        update.try_recv().unwrap().explicit_choice(),
        Some("approve")
    );
    assert!(f
        .person_inbox()
        .await
        .iter()
        .all(|card| card.card_id != "app_install_3229a"));

    // The same press from a turn a guest wrote in is not the owner's yes.
    let mut third = ask("store-auto-update-3229-c", "app_install_3229c")
        .await
        .unwrap();
    let LocalDaemonResponse::SessionAttached { attachment } = f
        .person_request(LocalDaemonRequest::AttachToSession(
            crate::local::AttachToSessionRequest {
                session_id: f.session_id.clone(),
                client_id: "guest-turn-3229".into(),
                capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
            },
        ))
        .await
        .unwrap()
    else {
        panic!("attached");
    };
    f.router
        .app
        .lock()
        .await
        .prompt_owner_submit_prepared_prompt(
            &f.session_id,
            crate::session::PromptQueueItem::new(
                "guest-prompt-3229",
                attachment.id(),
                &f.agent_id,
                "Update that App",
                crate::session::PromptStatus::Queued,
            ),
            false,
        )
        .unwrap();
    f.router
        .runtime_state
        .note_someone_writes(
            &f.session_id,
            &f.agent_id,
            Ok((crate::session::PromptWriter::Guest, None)),
        )
        .unwrap();
    let refused = act("app_install_3229c").await;
    assert!(refused.is_err(), "{refused:?}");
    assert!(third.try_recv().is_err(), "the person is still asked");
}

/// Row 1247: an App's `person_confirmed` card is the person's alone — both `notifications act`
/// (Room agent) and the outside-agent `chariox inbox act` path (`ListInboxCards` +
/// `RespondToInteraction`) list it person-only and refuse every choice, leaving only the person
/// able to confirm it.
#[tokio::test]
async fn row_1247_app_confirmation_is_person_only_for_notifications_and_inbox_cli() {
    use crate::local::{
        AppConfirmationFrame, InboxCardActionRun, InboxCardFilter, ListInboxCardsRequest,
        RespondToInteractionRequest,
    };

    let f = fixture("inbox-1247-app-confirm");
    let interaction = crate::session::RuntimeInteraction::new(
        "app-confirm-1247",
        f.agent_id.clone(),
        crate::session::RuntimeInteractionKind::Choice,
        crate::session::RuntimeInteractionLevel::Warning,
        Some("Confirm send_wire".to_string()),
        "Billing by Chariox asks you to confirm send_wire.".to_string(),
        vec![
            crate::session::RuntimeInteractionChoice::new("confirm", "Confirm", "confirm", None),
            crate::session::RuntimeInteractionChoice::new("cancel", "Cancel", "cancel", None),
        ],
        None,
        Some(300),
        Some("cancel".into()),
    )
    .with_app_confirmation(AppConfirmationFrame {
        installation_id: "inst-billing".into(),
        app_id: "com.chariox.billing".into(),
        app_name: "Billing".into(),
        publisher_id: "com.chariox".into(),
        publisher_name: "Chariox".into(),
        action_name: "send_wire".into(),
        group_name: "Send wire transfers".into(),
        labels: Default::default(),
        input: "{\n  \"amount\": 1200\n}".into(),
        preview: None,
    });
    let mut receiver = f
        .router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("app_view_confirmation"),
            &f.session_id,
            interaction,
        )
        .await
        .unwrap();

    // 1. Room agent (`notifications list_inbox` and `notifications act`): listed person-only and
    // refused with the reason for every choice.
    let listed = f
        .inbox_tool(serde_json::json!({ "action": "list_inbox" }))
        .await
        .unwrap();
    let card = listed["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|card| card["card_id"] == "app-confirm-1247")
        .unwrap_or_else(|| panic!("app confirmation not listed: {listed}"));
    assert_eq!(card["section"], "needs_you");
    assert_eq!(
        card["actions"],
        serde_json::json!([
            "Confirm (the person only: it confirms an App action)",
            "Cancel (the person only: it confirms an App action)",
        ]),
        "{listed}"
    );
    for choice in ["confirm", "cancel"] {
        let refused = f
            .inbox_tool(serde_json::json!({
                "action": "act",
                "card_ids": ["app-confirm-1247"],
                "choice": choice,
            }))
            .await
            .unwrap_err();
        assert!(
            refused.contains("Only the person can answer this card (it confirms an App action)"),
            "{choice}: {refused}"
        );
    }

    // 2. Outside agent (`chariox inbox act` path): `ListInboxCards` marks every action person-only
    // so `chariox inbox act` refuses without sending, and a direct `RespondToInteraction` over the
    // grant is also refused as `kernel_access_human_only`.
    let grant = f
        .router
        .runtime_state
        .insert_access_grant_for_test(&f.session_id);
    let listed = f
        .external_request(
            &grant,
            LocalDaemonRequest::ListInboxCards(ListInboxCardsRequest {
                filter: InboxCardFilter {
                    card_ids: vec!["app-confirm-1247".into()],
                    ..InboxCardFilter::default()
                },
            }),
        )
        .await
        .unwrap();
    let entries = match listed {
        LocalDaemonResponse::InboxCards { entries, .. } => entries,
        other => panic!("expected InboxCards, got {other:?}"),
    };
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].actions.len(), 2);
    for action in &entries[0].actions {
        assert_eq!(
            action.run,
            InboxCardActionRun::PersonOnly {
                reason: "it confirms an App action".into(),
            },
            "{}: outside-agent listing must mark App confirmation person-only",
            action.label
        );
    }
    for choice in ["confirm", "cancel"] {
        let error = f
            .external_request(
                &grant,
                LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
                    session_id: f.session_id.clone(),
                    interaction_id: "app-confirm-1247".into(),
                    choice_id: choice.into(),
                    custom_reply: None,
                    username: None,
                    passkey: None,
                    passkey_remember_minutes: None,
                    files: None,
                }),
            )
            .await
            .expect_err("external grant must not answer an App confirmation");
        assert_eq!(
            crate::runtime::kernel_access::Refusal::exact(&error),
            Some(crate::runtime::kernel_access::Refusal::PersonCard),
            "{choice}: {error}"
        );
    }

    assert!(
        receiver.try_recv().is_err(),
        "none of the agent attempts may resolve the App confirmation"
    );

    // 3. Control: the person confirms the card in their terminal, and the waiting call resolves.
    f.person_request(LocalDaemonRequest::RespondToInteraction(
        RespondToInteractionRequest {
            session_id: f.session_id.clone(),
            interaction_id: "app-confirm-1247".into(),
            choice_id: "confirm".into(),
            custom_reply: None,
            username: None,
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        },
    ))
    .await
    .unwrap();
    let resolution = receiver.await.unwrap();
    assert_eq!(resolution.status, "answered");
    assert_eq!(resolution.choice_id.as_deref(), Some("confirm"));
}

#[tokio::test]
async fn row_1141_machines_processes_context_copy_and_forget_undo() {
    let f = fixture("machines");

    let procs = f
        .run(
            "machines",
            serde_json::json!({ "action": "list_processes", "session_id": f.session_id }),
        )
        .await
        .unwrap();
    assert!(procs.ok, "{:?}", procs.payload);
    assert!(procs.payload["telemetry"]["KernelResourceTelemetry"].is_object());
    assert_eq!(procs.payload["rooms"].as_array().unwrap().len(), 1);

    // Forget and undo-forget an offline remote machine, preserving pairing metadata.
    DaemonConfig::update_machine_registry(|machines| {
        machines.push(PersistedMachineRegistration {
            machine_id: "offline-laptop-1".into(),
            display_name: Some("Offline Laptop".into()),
            approved: true,
            last_seen_ms: 1_700_000_000_000,
            directory: Some("cloud:realm-1".into()),
            public_key_thumbprint: Some("thumb-abc-123".into()),
            paired_at_ms: Some(1_699_000_000_000),
        });
    })
    .unwrap();
    f.router
        .remote_relay_inventory_projection
        .restore_offline_machine(crate::local::OfflineMachineRecord {
            machine_id: "offline-laptop-1".into(),
            display_name: "Offline Laptop".into(),
            last_seen_ms: 1_700_000_000_000,
            directory: Some("cloud:realm-1".into()),
        });

    let forgot = f
        .run(
            "machines",
            serde_json::json!({ "action": "forget", "machine_ref": "offline-laptop-1" }),
        )
        .await
        .unwrap();
    assert!(forgot.ok, "{:?}", forgot.payload);
    assert_eq!(
        forgot.payload["RemoteMachineForgotten"]["machine_id"],
        "offline-laptop-1"
    );
    match f
        .person_request(LocalDaemonRequest::ListRemoteMachines(
            ListRemoteMachinesRequest,
        ))
        .await
        .unwrap()
    {
        LocalDaemonResponse::RemoteMachinesListed {
            offline_machines, ..
        } => {
            assert!(
                !offline_machines
                    .iter()
                    .any(|m| m.machine_id == "offline-laptop-1"),
                "forgotten machine must disappear from person's ListRemoteMachines"
            );
        }
        other => panic!("unexpected {other:?}"),
    }

    let undone = f
        .run(
            "machines",
            serde_json::json!({ "action": "undo_forget", "machine_ref": "offline-laptop-1" }),
        )
        .await
        .unwrap();
    assert!(undone.ok, "{:?}", undone.payload);
    assert_eq!(
        undone.payload["RemoteMachineApproved"]["machine"]["machine_id"],
        "offline-laptop-1"
    );
    assert!(!DaemonConfig::worker_machine_revoked("offline-laptop-1"));
    let restored_entry = DaemonConfig::machine_registry_entries()
        .into_iter()
        .find(|m| m.machine_id == "offline-laptop-1")
        .expect("restored registration persisted");
    assert_eq!(
        restored_entry.public_key_thumbprint.as_deref(),
        Some("thumb-abc-123")
    );
    assert_eq!(restored_entry.paired_at_ms, Some(1_699_000_000_000));
    assert_eq!(restored_entry.directory.as_deref(), Some("cloud:realm-1"));
    match f
        .person_request(LocalDaemonRequest::ListRemoteMachines(
            ListRemoteMachinesRequest,
        ))
        .await
        .unwrap()
    {
        LocalDaemonResponse::RemoteMachinesListed {
            offline_machines, ..
        } => {
            assert!(
                offline_machines
                    .iter()
                    .any(|m| m.machine_id == "offline-laptop-1"),
                "undo_forget must restore the offline machine in person's ListRemoteMachines"
            );
        }
        other => panic!("unexpected {other:?}"),
    }

    // Gateway-forwarded path (another kernel receiving ForgetRemoteMachine then
    // ApproveRemoteMachine) restores an offline machine and its pairing metadata identically.
    f.person_request(LocalDaemonRequest::ForgetRemoteMachine(
        crate::local::ForgetRemoteMachineRequest {
            machine_ref: "offline-laptop-1".into(),
        },
    ))
    .await
    .unwrap();
    let forwarded_undo = f
        .person_request(LocalDaemonRequest::ApproveRemoteMachine(
            crate::local::ApproveRemoteMachineRequest {
                machine_ref: "offline-laptop-1".into(),
                forgotten_only: false,
            },
        ))
        .await
        .unwrap();
    match forwarded_undo {
        LocalDaemonResponse::RemoteMachineApproved { machine } => {
            assert_eq!(machine.machine_id, "offline-laptop-1");
            assert_eq!(machine.directory.as_deref(), Some("cloud:realm-1"));
        }
        other => panic!("unexpected {other:?}"),
    }
    let restored_again = DaemonConfig::machine_registry_entries()
        .into_iter()
        .find(|m| m.machine_id == "offline-laptop-1")
        .expect("forwarded restore persisted");
    assert_eq!(
        restored_again.public_key_thumbprint.as_deref(),
        Some("thumb-abc-123")
    );
    assert_eq!(restored_again.paired_at_ms, Some(1_699_000_000_000));

    // Context copy rejects missing payload cleanly and routes real owner_managed transfers through
    // the exact StartManagedContextTransfer kernel path.
    let bad_copy = f
        .run("machines", serde_json::json!({ "action": "copy_context" }))
        .await
        .unwrap_err();
    assert!(bad_copy.to_string().contains("ticket"), "{bad_copy}");

    let owner_managed_json = serde_json::json!({
        "target": {
            "relayRealmId": "realm-1",
            "machineId": "offline-laptop-1",
            "kernelId": "kernel-remote-1",
            "relayPublicKey": "pk-test",
            "keyThumbprint": "thumb-test"
        },
        "contextSelection": {
            "kernelContext": "source_kernel_without_credentials",
            "developmentSetup": { "kind": "empty" }
        }
    });
    let owner_copy = f
        .run(
            "machines",
            serde_json::json!({
                "action": "copy_context",
                "owner_managed": owner_managed_json,
            }),
        )
        .await
        .unwrap_err();
    let person_copy = f
        .person_request(LocalDaemonRequest::StartManagedContextTransfer(Box::new(
            crate::local::StartManagedContextTransferRequest {
                ticket: None,
                owner_managed: Some(serde_json::from_value(owner_managed_json).unwrap()),
                interactive: true,
                launch_id: None,
            },
        )))
        .await
        .unwrap_err();
    assert_eq!(
        owner_copy,
        crate::error::runtime_tool::message(&person_copy)
    );
    assert!(
        owner_copy
            .to_string()
            .contains("source kernel is not connected to Chariox Cloud"),
        "{owner_copy}"
    );
}

/// Trashes a new file named `name` in the workspace and returns where it sits in the Trash.
async fn trash_file(f: &ParityFixture, name: &str) -> std::path::PathBuf {
    let file = f.workspace.join(name);
    std::fs::write(&file, name.as_bytes()).unwrap();
    let trashed = f
        .call_tool(
            "chariox.files.trash",
            serde_json::json!({ "paths": [file.display().to_string()] }),
        )
        .await
        .unwrap();
    assert!(trashed.ok, "{:?}", trashed.payload);
    std::path::PathBuf::from(
        trashed.payload["trashed"][0]["trash_path"]
            .as_str()
            .unwrap(),
    )
}

/// Review P1: a malformed targeted empty never empties the whole Trash.
#[tokio::test]
async fn empty_trash_refuses_a_malformed_target_and_keeps_every_item() {
    let f = fixture("trash-target");
    let first = trash_file(&f, "first.txt").await;
    let second = trash_file(&f, "second.txt").await;
    for arguments in [
        serde_json::json!({ "action": "empty_trash" }),
        serde_json::json!({ "action": "empty_trash", "path": first.display().to_string() }),
        serde_json::json!({ "action": "empty_trash", "trash_paths": null }),
        serde_json::json!({ "action": "empty_trash", "trash_paths": [] }),
        serde_json::json!({ "action": "empty_trash", "all": false }),
        serde_json::json!({ "action": "empty_trash", "all": true, "trash_paths": [first.display().to_string()] }),
    ] {
        let refused = f.run("files", arguments.clone()).await.unwrap_err();
        assert!(!refused.is_empty(), "{arguments}");
        assert!(
            first.exists() && second.exists(),
            "{arguments} removed a Trash item"
        );
    }
    let removed = f
        .run(
            "files",
            serde_json::json!({ "action": "empty_trash", "trash_paths": [first.display().to_string()] }),
        )
        .await
        .unwrap();
    assert!(removed.ok, "{:?}", removed.payload);
    assert!(!first.exists());
    assert!(
        second.exists(),
        "a targeted empty removes only what it names"
    );
}

/// Review P2: a selector a request cannot honour is refused, never dropped.
#[tokio::test]
async fn machines_refuse_selectors_that_would_broaden_or_redirect_the_request() {
    let f = fixture("machines-selectors");
    for arguments in [
        serde_json::json!({ "action": "teardown_providers", "agent_id": f.agent_id }),
        serde_json::json!({ "action": "copy_context", "destination_machine": "laptop" }),
        serde_json::json!({ "action": "stop_processes", "session_id": f.session_id }),
        serde_json::json!({ "action": "list_remote", "machine_ref": "laptop" }),
    ] {
        let refused = f.run("machines", arguments.clone()).await.unwrap_err();
        assert!(!refused.is_empty(), "{arguments}");
    }
}

/// Review P2: mute is a setting of the caller's own Room, never another Room of the same owner.
#[tokio::test]
async fn notifications_mute_stays_in_the_callers_room() {
    let f = fixture("mute-room");
    let (other_room, other_agent) = match f
        .person_request(LocalDaemonRequest::CreateSession(
            CreateSessionRequest::new(f.workspace.to_string_lossy(), f.workspace.to_string_lossy()),
        ))
        .await
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session.id().to_owned(), agent.id().to_owned()),
        other => panic!("unexpected {other:?}"),
    };
    assert_ne!(other_room, f.session_id);
    let refused = f
        .run(
            "notifications",
            serde_json::json!({ "action": "mute", "agent_id": other_agent }),
        )
        .await
        .unwrap_err();
    assert!(refused.contains("not an agent of your Room"), "{refused}");
    let with_room = f
        .run(
            "notifications",
            serde_json::json!({ "action": "mute", "session_id": other_room, "agent_id": other_agent }),
        )
        .await
        .unwrap_err();
    assert!(!with_room.is_empty());
    match f
        .person_request(LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest))
        .await
        .unwrap()
    {
        LocalDaemonResponse::PersonInbox { mutes, .. } => assert!(mutes.is_empty(), "{mutes:?}"),
        other => panic!("unexpected {other:?}"),
    }
}

/// Review P2: undo restores only a machine forgotten here, named without ambiguity.
#[tokio::test]
async fn undo_forget_needs_an_unambiguous_forgotten_machine() {
    let f = fixture("undo-forget");
    DaemonConfig::update_machine_registry(|machines| {
        machines.push(PersistedMachineRegistration {
            machine_id: "pending-1".into(),
            display_name: Some("Pending Desktop".into()),
            approved: false,
            last_seen_ms: 1_700_000_000_000,
            directory: Some("cloud:realm-1".into()),
            public_key_thumbprint: None,
            paired_at_ms: None,
        });
    })
    .unwrap();
    let never_forgotten = f
        .run(
            "machines",
            serde_json::json!({ "action": "undo_forget", "machine_ref": "pending-1" }),
        )
        .await
        .unwrap_err();
    assert!(never_forgotten.contains("forgotten"), "{never_forgotten}");
    assert!(DaemonConfig::machine_registry_entries()
        .into_iter()
        .any(|m| m.machine_id == "pending-1" && !m.approved));

    for id in ["twin-a", "twin-b"] {
        f.router
            .runtime_state()
            .remember_forgotten_remote_machine(PersistedMachineRegistration {
                machine_id: id.into(),
                display_name: Some("Twin Laptop".into()),
                approved: true,
                last_seen_ms: 1_700_000_000_000,
                directory: Some("cloud:realm-1".into()),
                public_key_thumbprint: None,
                paired_at_ms: None,
            });
    }
    let ambiguous = f
        .run(
            "machines",
            serde_json::json!({ "action": "undo_forget", "machine_ref": "Twin Laptop" }),
        )
        .await
        .unwrap_err();
    assert!(
        ambiguous.contains("twin-a") && ambiguous.contains("twin-b"),
        "{ambiguous}"
    );
    for id in ["twin-a", "twin-b"] {
        assert_eq!(
            f.router
                .runtime_state()
                .forgotten_remote_machine_id(id)
                .as_deref(),
            Ok(id),
            "a refused undo keeps both forgotten"
        );
    }
}

/// Review P2: a Room whose resources cannot be read is a failure, not an empty success.
#[tokio::test]
async fn list_processes_reports_a_room_it_cannot_read() {
    let f = fixture("list-processes");
    let missing = f
        .run(
            "machines",
            serde_json::json!({ "action": "list_processes", "session_id": "no-such-room" }),
        )
        .await
        .unwrap_err();
    assert!(!missing.is_empty());
    let all = f
        .run(
            "machines",
            serde_json::json!({ "action": "list_processes" }),
        )
        .await
        .unwrap();
    assert!(all.ok, "{:?}", all.payload);
    assert!(all.payload["room_failures"].is_array(), "{:?}", all.payload);
    assert!(all.payload["rooms"]
        .as_array()
        .unwrap()
        .iter()
        .any(|room| room["session_id"] == f.session_id.as_str()));
}

/// The JSON is free text: an apostrophe needs no escape, quoted or not, and the family name is
/// read as the registry reads it, whatever its case.
#[tokio::test]
async fn service_command_arguments_are_the_rest_of_the_line() {
    let f = fixture("command-line");
    let quoted = f.workspace.join("Miguel's notes");
    let bare = f.workspace.join("it's done");
    for (line, dir) in [
        (
            format!("files mkdir '{{\"path\":\"{}\"}}'", quoted.display()),
            &quoted,
        ),
        (
            format!("Files mkdir {{\"path\":\"{}\"}}", bare.display()),
            &bare,
        ),
    ] {
        let made = f.run_line(&line).await;
        assert!(made.ok, "{line}: {:?}", made.payload);
        assert!(dir.is_dir(), "{line}");
    }
}

/// The audit keeps the command and its outcome, not what it returned.
#[tokio::test]
async fn service_command_audit_keeps_the_outcome_not_the_result() {
    let f = fixture("command-audit");
    assert!(f.run_line("notifications list_inbox").await.ok);
    let events = f
        .router
        .app
        .lock()
        .await
        .durable_state_store()
        .load_events_after(0)
        .unwrap();
    let audit = events
        .iter()
        .find(|event| {
            event.kind == "metaagent.command.executed"
                && event.payload["command"] == "notifications list_inbox"
        })
        .expect("the command is audited");
    assert_eq!(audit.payload["status"], "succeeded");
    assert_eq!(audit.payload["result"], serde_json::json!({ "ok": true }));
}

/// The agent's run, inserted with no turn running, so a completion check can be its active turn.
fn fixture_in_completion_check(label: &str) -> ParityFixture {
    let env_guard = crate::env_lock::lock();
    let temp = TestTempDir::new(&format!("parity-{label}"));
    let root = temp.path().to_path_buf();
    let home = root.join("home");
    let workspace = home.join("work");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(root.join("chariox-home/logs")).unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("CHARIOX_HOME", root.join("chariox-home"));
    std::env::remove_var("XDG_DATA_HOME");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let auth = format!("parity-token-{label}");
    let launch = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "dev-stub",
        "dev-stub",
        "default",
        "parity-model",
    )
    .with_agent_id(agent.id())
    .with_client_interface(crate::provider::ProviderClientInterface::Chariox)
    .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
        "http://127.0.0.1:1/mcp",
        &auth,
    ));
    let launched = crate::provider::ProviderLaunchResult {
        endpoint_mode: crate::provider::AgentEndpointMode::External,
        process_label: "dev-stub".into(),
        pty_target: None,
        pty_program: None,
        pty_args: Vec::new(),
        pty_env: std::collections::BTreeMap::new(),
        pty_env_remove: Vec::new(),
        working_directory: None,
        structured_endpoint: Some("stdio://dev-stub".into()),
    };
    let mut run = crate::provider::RuntimeProviderRun::new("run-parity-check", &launch, launched);
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        8,
    ));
    router.provider_run_projection.update(run);
    router
        .runtime_state()
        .start_completion_check_for_test(session.id(), agent.id());
    ParityFixture {
        _temp: temp,
        _env_guard: env_guard,
        root,
        workspace,
        router,
        auth,
        session_id: session.id().to_string(),
        agent_id: agent.id().to_string(),
    }
}

/// A completion check judges the turn: no room command runs in it, whatever its family, and
/// nothing it names happens.
#[tokio::test]
async fn a_completion_check_runs_no_room_command() {
    let f = fixture_in_completion_check("completion-check");
    let folder = f.workspace.join("made-in-a-check");
    for line in [
        format!("files mkdir '{{\"path\":\"{}\"}}'", folder.display()),
        "notifications list_inbox".to_owned(),
        "machines list_remote".to_owned(),
        "room list".to_owned(),
        "agent list".to_owned(),
        "skills list".to_owned(),
        "prompt agent-1 hello".to_owned(),
    ] {
        let refused = f.run_line(&line).await;
        assert!(!refused.ok, "{line}: {:?}", refused.payload);
        assert!(
            refused.payload["error"]
                .as_str()
                .is_some_and(|error| error.contains("completion_check")),
            "{line}: {:?}",
            refused.payload
        );
    }
    assert!(!folder.exists(), "a refused command made its folder");
}

#[tokio::test]
async fn row_1172_files_sync_on_demand_command_and_zero_budget_impact() {
    let f = fixture("files-sync-on-demand");

    // Folder sync is an on-demand `files` service command, never listed as a top-level MCP tool.
    assert!(
        !crate::runtime::state::machine_files_tools::is_files_tool("chariox.files.sync"),
        "chariox.files.sync must not be registered as a top-level MCP tool"
    );
    assert!(
        !crate::runtime::state::machine_files_tools::files_tool_specs()
            .iter()
            .any(|spec| spec.name == "chariox.files.sync"),
        "chariox.files.sync must not appear in files_tool_specs()"
    );

    // Command docs expose the six folder sync actions under `files`.
    let docs = f
        .call_tool(
            "chariox.commands.docs",
            serde_json::json!({ "command": "files" }),
        )
        .await
        .unwrap();
    assert!(docs.ok, "{docs:?}");
    let docs_text = docs.payload.to_string();
    for action in [
        "sync_create",
        "sync_list",
        "sync_status",
        "sync_pause",
        "sync_resume",
        "sync_remove",
    ] {
        assert!(
            docs_text.contains(action),
            "files command docs must document {action}: {docs_text}"
        );
    }

    // `files sync_list` executes through chariox.room.run_command -> ListFolderSyncs.
    let listed = f
        .run("files", serde_json::json!({ "action": "sync_list" }))
        .await
        .unwrap();
    assert!(listed.ok, "{listed:?}");
    assert_eq!(
        listed.payload["FolderSyncs"]["syncs"],
        serde_json::json!([])
    );

    // Validation errors on missing required fields.
    let missing_path = f
        .run("files", serde_json::json!({ "action": "sync_create" }))
        .await
        .unwrap_err();
    assert!(missing_path.contains("path"), "{missing_path}");
    let missing_machines = f
        .run(
            "files",
            serde_json::json!({ "action": "sync_create", "path": "~/docs" }),
        )
        .await
        .unwrap_err();
    assert!(missing_machines.contains("machines"), "{missing_machines}");

    // Missing sync_id errors match the person's LocalDaemonRequest path verbatim.
    for (action, person_req) in [
        (
            "sync_status",
            LocalDaemonRequest::GetFolderSyncStatus(crate::local::GetFolderSyncStatusRequest {
                sync_id: "missing-sync".into(),
            }),
        ),
        (
            "sync_pause",
            LocalDaemonRequest::SetFolderSyncPaused(crate::local::SetFolderSyncPausedRequest {
                sync_id: "missing-sync".into(),
                paused: true,
            }),
        ),
        (
            "sync_resume",
            LocalDaemonRequest::SetFolderSyncPaused(crate::local::SetFolderSyncPausedRequest {
                sync_id: "missing-sync".into(),
                paused: false,
            }),
        ),
        (
            "sync_remove",
            LocalDaemonRequest::RemoveFolderSync(crate::local::RemoveFolderSyncRequest {
                sync_id: "missing-sync".into(),
            }),
        ),
    ] {
        let agent_err = f
            .run(
                "files",
                serde_json::json!({ "action": action, "sync_id": "missing-sync" }),
            )
            .await
            .unwrap_err();
        let person_err = f.person_request(person_req).await.unwrap_err();
        assert_eq!(
            agent_err,
            crate::error::runtime_tool::message(&person_err),
            "{action} must match person LocalDaemonRequest error"
        );
    }
}

/// Row 1141 (o#2282 review P2): `machines forget` and `machines undo_forget` act on the same
/// target kernel. Forgetting an offline machine on a second kernel (`machine: "kernel-b"`) and
/// undoing it there restores the forgotten registration via `ApproveRemoteMachine { forgotten_only: true }`,
/// while refusing never-forgotten pending machines and ambiguous names on that target kernel.
#[tokio::test]
async fn row_1141_undo_forget_restores_machine_forgotten_on_another_kernel_and_refuses_unforgotten()
{
    use crate::transport::relay_crypto;
    use chariox_relay::protocol::{RelayEnvelope, RelayError, RelayKernelPresence};
    use futures_util::{SinkExt, StreamExt};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::tungstenite::Message;

    let f = fixture("remote-undo-forget");
    // Target kernel B has its own KernelRuntimeState (so its own forgotten_remote_machines map),
    // completely separate from caller kernel A's forgotten_remote_machines.
    let target_app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let target_router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(target_app)),
        4,
    ));

    // Register one approved offline machine and one pending (never forgotten) machine.
    DaemonConfig::update_machine_registry(|machines| {
        machines.push(PersistedMachineRegistration {
            machine_id: "offline-laptop-b".into(),
            display_name: Some("Remote Laptop".into()),
            approved: true,
            last_seen_ms: 1_700_000_000_000,
            directory: Some("cloud:realm-b".into()),
            public_key_thumbprint: Some("thumb-remote-b".into()),
            paired_at_ms: Some(1_699_500_000_000),
        });
        machines.push(PersistedMachineRegistration {
            machine_id: "pending-b".into(),
            display_name: Some("Pending Remote".into()),
            approved: false,
            last_seen_ms: 1_700_000_000_000,
            directory: Some("cloud:realm-b".into()),
            public_key_thumbprint: None,
            paired_at_ms: None,
        });
    })
    .unwrap();
    // Seed two ambiguous forgotten entries ONLY on target kernel B.
    for id in ["twin-b1", "twin-b2"] {
        target_router
            .runtime_state()
            .remember_forgotten_remote_machine(PersistedMachineRegistration {
                machine_id: id.into(),
                display_name: Some("Twin Remote".into()),
                approved: true,
                last_seen_ms: 1_700_000_000_000,
                directory: Some("cloud:realm-b".into()),
                public_key_thumbprint: None,
                paired_at_ms: None,
            });
    }

    // Minimal loopback Cloud API (/kernels/gateway-client + /relay/token) for kernel A's gateway.
    let relay_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_url = format!("ws://{}/", relay_listener.local_addr().unwrap());
    let relay_aud = relay_url.clone();

    let api_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", api_listener.local_addr().unwrap());
    let api_task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = api_listener.accept().await else {
                break;
            };
            let relay_aud = relay_aud.clone();
            tokio::spawn(async move {
                let mut bytes = Vec::new();
                let header_end = loop {
                    let mut chunk = [0u8; 4096];
                    let Ok(n) = socket.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    bytes.extend_from_slice(&chunk[..n]);
                    if let Some(end) = bytes.windows(4).position(|p| p == b"\r\n\r\n") {
                        break end + 4;
                    }
                };
                let head = String::from_utf8_lossy(&bytes[..header_end]);
                let length: usize = head
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse().unwrap_or(0))
                    })
                    .unwrap_or(0);
                let path = head
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("")
                    .to_owned();
                while bytes.len() < header_end + length {
                    let mut chunk = [0u8; 4096];
                    let Ok(n) = socket.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    bytes.extend_from_slice(&chunk[..n]);
                }
                let body: serde_json::Value =
                    serde_json::from_slice(&bytes[header_end..header_end + length])
                        .unwrap_or_default();
                let reply = if path == "/relay/token" {
                    let claims = serde_json::json!({
                        "realm_id": "realm",
                        "aud": relay_aud,
                        "public_key_thumbprint": body["publicKeyThumbprint"],
                        "exp": 4_102_444_800_u64,
                    });
                    let encoded = base64::Engine::encode(
                        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
                        claims.to_string(),
                    );
                    serde_json::json!({
                        "token": format!("header.{encoded}.signature"),
                        "expiresAt": "2100-01-01T00:00:00Z",
                    })
                } else {
                    serde_json::json!({})
                };
                let json = reply.to_string();
                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    json.len(),
                    json
                );
                let _ = socket.write_all(http.as_bytes()).await;
            });
        }
    });

    // Loopback encrypted relay that forwards ClientRequest directly to target kernel B's CommandRouter.
    let target_private_key = relay_crypto::generate_private_key_base64();
    let target_public_key =
        relay_crypto::public_key_from_private_key_base64(&target_private_key).unwrap();
    let relay_target = Arc::clone(&target_router);
    let relay_priv = target_private_key.clone();
    let relay_pub = target_public_key.clone();
    let relay_task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = relay_listener.accept().await else {
                break;
            };
            let target_router = Arc::clone(&relay_target);
            let priv_key = relay_priv.clone();
            let pub_key = relay_pub.clone();
            tokio::spawn(async move {
                let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                let Some(Ok(Message::Text(connect))) = socket.next().await else {
                    return;
                };
                let Ok(RelayEnvelope::ClientConnect { target, .. }) =
                    serde_json::from_str(&connect)
                else {
                    return;
                };
                let connected = RelayEnvelope::ClientConnected {
                    target,
                    daemon_public_key: pub_key,
                    ice_servers: Vec::new(),
                };
                socket
                    .send(Message::Text(
                        serde_json::to_string(&connected).unwrap().into(),
                    ))
                    .await
                    .unwrap();
                while let Some(Ok(Message::Text(frame))) = socket.next().await {
                    let Ok(RelayEnvelope::ClientRequest {
                        request_id,
                        encrypted_request,
                        ..
                    }) = serde_json::from_str(&frame)
                    else {
                        continue;
                    };
                    let decrypted = relay_crypto::decrypt_payload_for_private_key(
                        &priv_key,
                        &encrypted_request,
                    )
                    .unwrap();
                    let client_pub = decrypted.sender_public_key;
                    let envelope: serde_json::Value =
                        serde_json::from_slice(&decrypted.plaintext).unwrap();
                    let req: LocalDaemonRequest =
                        serde_json::from_value(envelope["request"].clone()).unwrap();
                    let caller = target_router
                        .local_command_caller(
                            KernelCommandSource::LocalCli,
                            KernelConnectionClass::Terminal,
                        )
                        .await;
                    let command = KernelCommand::from_local_request_with_caller(
                        format!("gw-{request_id}"),
                        KernelCommandSource::LocalCli,
                        caller,
                        None,
                        None,
                        &req,
                    );
                    let response = match target_router.dispatch(command, req).await {
                        Ok(resp) => {
                            let payload = serde_json::to_string(&resp).unwrap();
                            RelayEnvelope::ClientResponse {
                                request_id,
                                encrypted_response: Some(
                                    relay_crypto::encrypt_payload_for_peer(
                                        &priv_key,
                                        &client_pub,
                                        payload.as_bytes(),
                                    )
                                    .unwrap(),
                                ),
                                error: None,
                            }
                        }
                        Err(err) => RelayEnvelope::ClientResponse {
                            request_id,
                            encrypted_response: None,
                            error: Some(RelayError {
                                code: "machines".into(),
                                message: err.to_string(),
                                retryable: false,
                            }),
                        },
                    };
                    if socket
                        .send(Message::Text(
                            serde_json::to_string(&response).unwrap().into(),
                        ))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });

    // Configure caller kernel A with the loopback Cloud API, relay, and kernel-b presence.
    let state_a = f.router.runtime_state();
    let owner_id = f
        .router
        .app
        .lock()
        .await
        .sessions()
        .get_session(&f.session_id)
        .unwrap()
        .owner_user_id()
        .to_owned();
    let mut cfg = f.router.config_projection.snapshot();
    cfg.relay_url = Some(relay_url.clone());
    cfg.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        kernel_id: Some(cfg.daemon_id.clone()),
        kernel_credential: Some("synthetic-test-credential".into()),
        kernel_public_key_thumbprint: None,
        api_url,
        email: "user@example.test".into(),
        account_id: "account".into(),
        user_id: owner_id,
        account_slug: "account".into(),
        realm_id: "realm".into(),
        relay_url,
        issuer_id: "issuer".into(),
        client_id: None,
        client_alias: None,
        machine_id: None,
        machine_credential: None,
        cloud_session_token: None,
        cloud_session_expires_at_ms: None,
        kernel_unlinked: false,
        kernel_removal_pending: false,
        token_expires_at_ms: None,
        direct_lease_public_key: None,
    });
    f.router.config_projection.update(cfg);
    f.router.remote_relay_inventory_projection.update(
        Default::default(),
        vec![RelayKernelPresence {
            kernel_id: "kernel-b".into(),
            machine_id: "machine-b".into(),
            public_key: target_public_key,
            machine_alias: Some("kernel-b".into()),
            relay_alias: None,
            kernel_alias: None,
            capabilities: vec!["kernel_gateway_v1".into()],
            available_providers: vec![],
            provider_accounts: vec![],
            accepting_remote_leases: false,
            leased_agent_count: 0,
            local_session_count: 0,
            local_protocol: Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION),
            kernel_started_at_ms: None,
        }],
    );

    // 1) Forget `offline-laptop-b` on kernel-b through the agent room command.
    let forgot = f
        .run(
            "machines",
            serde_json::json!({
                "action": "forget",
                "machine_ref": "offline-laptop-b",
                "machine": "kernel-b",
            }),
        )
        .await
        .unwrap();
    assert!(forgot.ok, "{:?}", forgot.payload);
    assert!(
        state_a
            .forgotten_remote_machine_id("offline-laptop-b")
            .is_err(),
        "forget on kernel-b must not populate kernel-a's forgotten map"
    );
    assert_eq!(
        target_router
            .runtime_state()
            .forgotten_remote_machine_id("offline-laptop-b")
            .as_deref(),
        Ok("offline-laptop-b"),
        "kernel-b holds the forgotten registration"
    );

    // 2) `undo_forget` on kernel-b refuses a never-forgotten pending machine and leaves it unapproved.
    let never_forgotten = f
        .run(
            "machines",
            serde_json::json!({
                "action": "undo_forget",
                "machine_ref": "pending-b",
                "machine": "kernel-b",
            }),
        )
        .await
        .unwrap_err();
    assert!(
        never_forgotten.contains("forgotten"),
        "expected forgotten-only refusal on kernel-b, got: {never_forgotten}"
    );
    assert!(DaemonConfig::machine_registry_entries()
        .into_iter()
        .any(|m| m.machine_id == "pending-b" && !m.approved));

    // 3) `undo_forget` on kernel-b refuses an ambiguous forgotten name and leaves both forgotten.
    let ambiguous = f
        .run(
            "machines",
            serde_json::json!({
                "action": "undo_forget",
                "machine_ref": "Twin Remote",
                "machine": "kernel-b",
            }),
        )
        .await
        .unwrap_err();
    assert!(
        ambiguous.contains("twin-b1") && ambiguous.contains("twin-b2"),
        "{ambiguous}"
    );

    // 4) `undo_forget` on kernel-b restores `offline-laptop-b` by its unique display name and keeps
    //    its pairing metadata intact.
    let undone = f
        .run(
            "machines",
            serde_json::json!({
                "action": "undo_forget",
                "machine_ref": "Remote Laptop",
                "machine": "kernel-b",
            }),
        )
        .await
        .unwrap();
    assert!(undone.ok, "{:?}", undone.payload);
    assert_eq!(
        undone.payload["RemoteMachineApproved"]["machine"]["machine_id"],
        "offline-laptop-b"
    );
    let restored = DaemonConfig::machine_registry_entries()
        .into_iter()
        .find(|m| m.machine_id == "offline-laptop-b")
        .expect("restored registration persisted");
    assert_eq!(
        restored.public_key_thumbprint.as_deref(),
        Some("thumb-remote-b")
    );
    assert_eq!(restored.paired_at_ms, Some(1_699_500_000_000));
    assert_eq!(restored.directory.as_deref(), Some("cloud:realm-b"));

    relay_task.abort();
    api_task.abort();
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row242_files_path_in_use_lists_holder_names_and_pids_only_and_reports_idle() {
    struct ChildGuard(std::process::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let f = fixture("row242-path-in-use");
    let busy_dir = f.workspace.join("busy-folder");
    let idle_dir = f.workspace.join("idle-folder");
    std::fs::create_dir_all(&busy_dir).unwrap();
    std::fs::create_dir_all(&idle_dir).unwrap();

    // Command discovery finds `files path_in_use`.
    let search = f
        .call_tool(
            "chariox.commands.search",
            serde_json::json!({ "query": "path in use" }),
        )
        .await
        .unwrap();
    assert!(
        search.payload.to_string().contains("files"),
        "expected files command in search result: {}",
        search.payload
    );

    // Idle folder reports "not in use".
    let idle = f
        .run(
            "files",
            serde_json::json!({ "action": "path_in_use", "path": idle_dir.to_str().unwrap() }),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(idle["in_use"], false);
    assert_eq!(idle["status"], "not in use");
    assert_eq!(idle["processes"].as_array().unwrap().len(), 0);

    // Unrelated process with an open file inside busy_dir is reported with pid and name only.
    let busy_file = busy_dir.join("held.txt");
    let open_handle = std::fs::File::create(&busy_file).unwrap();
    let child = ChildGuard(
        std::process::Command::new("sleep")
            .arg("30")
            .stdin(std::process::Stdio::from(open_handle))
            .spawn()
            .expect("spawn process holding open file"),
    );
    let child_pid = child.0.id();

    let active = f
        .run(
            "files",
            serde_json::json!({ "action": "path_in_use", "path": busy_dir.to_str().unwrap() }),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(active["in_use"], true);
    assert_eq!(active["status"], "in use");
    let procs = active["processes"].as_array().unwrap();
    let matched = procs
        .iter()
        .find(|entry| entry["pid"].as_u64() == Some(u64::from(child_pid)))
        .expect("holder pid must be reported");
    let keys: Vec<&str> = matched
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys.len(), 2, "must expose pid and name only: {matched}");
    assert!(matched["name"].as_str().is_some_and(|n| !n.is_empty()));

    drop(child);

    let cleared = f
        .run(
            "files",
            serde_json::json!({ "action": "path_in_use", "path": busy_dir.to_str().unwrap() }),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(cleared["in_use"], false);
    assert_eq!(cleared["status"], "not in use");
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row609_machines_identity_reports_process_identity_protocol_and_executable_sha256() {
    let f = fixture("row609-identity");

    let search = f
        .call_tool(
            "chariox.commands.search",
            serde_json::json!({ "query": "kernel identity binary sha" }),
        )
        .await
        .unwrap();
    assert!(
        search.payload.to_string().contains("machines"),
        "expected machines command in search result: {}",
        search.payload
    );

    let identity = f.run_line("machines identity").await;
    assert!(
        identity.ok,
        "machines identity failed: {}",
        identity.payload
    );
    let payload = &identity.payload;
    assert_eq!(payload["pid"].as_u64(), Some(u64::from(std::process::id())));
    assert_eq!(
        payload["local_daemon_protocol_version"].as_u64(),
        Some(u64::from(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION))
    );
    assert_eq!(
        payload["release_version"].as_str(),
        Some(crate::release_version())
    );
    assert!(payload["started_at_ms"].as_u64().is_some_and(|v| v > 0));
    assert!(payload["linux_boot_id"]
        .as_str()
        .is_some_and(|b| b.len() == 36));
    assert!(payload["start_time_ticks"]
        .as_str()
        .is_some_and(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())));
    let sha = payload["executable_sha256"]
        .as_str()
        .expect("executable_sha256 must be present on Linux");
    assert_eq!(sha.len(), 64);
    assert!(sha
        .bytes()
        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
}

/// Row 1459: `notifications` command docs and phone-settings guide show JSON object syntax
/// (`{"card_ids":[...]}`) rather than positional `mark_read <card_id>` so agents following docs
/// never hit `arguments must be one JSON object`.
#[tokio::test]
async fn row_1459_notifications_docs_use_json_object_syntax() {
    let f = fixture("row-1459-notifications-docs");
    let docs = f
        .call_tool(
            "chariox.commands.docs",
            serde_json::json!({ "command": "notifications" }),
        )
        .await
        .expect("notifications docs available");
    let examples: Vec<&str> = docs.payload["examples"]
        .as_array()
        .expect("notifications docs examples array")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        examples.contains(&r#"notifications mark_read '{"card_ids":["c1"]}'"#),
        "notifications docs must show JSON object syntax for mark_read: {examples:?}"
    );
    assert!(
        !examples
            .iter()
            .any(|example| example.contains("notifications mark_read <card_id>")),
        "notifications docs must not show positional mark_read <card_id>: {examples:?}"
    );
    let usage = docs.payload["usage"].as_str().unwrap_or("");
    assert!(
        !usage.contains("[card_id]"),
        "notifications usage must not show positional [card_id]: {usage}"
    );
    let guide = include_str!("../../metaagent_guides/device/phone-settings.md");
    assert!(
        !guide.contains("notifications mark_read <id>"),
        "phone-settings guide must not show positional mark_read <id>"
    );
}
