//! Row 1370: Assistants and Room agents reach phone surfaces (Recents/call history,
//! Contacts, Notifications/Inbox, Settings) through contained on-demand room commands
//! with zero context-budget growth, and reply in the language of the latest user message.
use super::*;
use crate::local::{CallCommand, CallHandlerChoice, CallRequest};

struct PhoneSurfaceRoom {
    _env: TestMetaRuntimeEnv,
    router: CommandRouter,
    auth: String,
}

fn setup_room(label: &str) -> PhoneSurfaceRoom {
    let env = TestMetaRuntimeEnv::new(label);
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, actor) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let run = launch_test_provider(
        &mut app,
        session.id(),
        actor.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );
    PhoneSurfaceRoom {
        _env: env,
        auth: run.runtime_mcp_auth_token().unwrap().to_string(),
        router: CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4),
    }
}

impl PhoneSurfaceRoom {
    async fn tool(
        &self,
        name: &str,
        arguments: serde_json::Value,
    ) -> crate::transport::runtime_tools::RuntimeToolResult {
        self.router
            .dispatch_authenticated_runtime_tool_call(&self.auth, name, arguments)
            .await
            .expect("tool call should return a structured result")
    }

    async fn run_cmd(&self, command: &str) -> crate::transport::runtime_tools::RuntimeToolResult {
        self.tool(
            "chariox.room.run_command",
            serde_json::json!({ "command": command }),
        )
        .await
    }

    async fn search_cmds(&self, query: &str) -> Vec<String> {
        let res = self
            .tool(
                "chariox.commands.search",
                serde_json::json!({ "query": query }),
            )
            .await;
        assert!(res.ok, "commands.search({query}) failed: {:?}", res.payload);
        res.payload["commands"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["name"].as_str().map(str::to_owned))
            .collect()
    }
}

#[tokio::test]
async fn commands_search_discovers_recents_contacts_settings_and_notifications() {
    let room = setup_room("r1370-search");
    for (query, expected) in [
        ("recents", "calls"),
        ("call history", "calls"),
        ("missed calls", "calls"),
        ("contacts", "contacts"),
        ("phonebook", "contacts"),
        ("address book", "contacts"),
        ("notifications", "notifications"),
        ("inbox", "notifications"),
        ("battery", "settings"),
        ("volume", "settings"),
        ("do not disturb", "settings"),
    ] {
        let names = room.search_cmds(query).await;
        assert!(
            names.iter().any(|name| name == expected),
            "commands.search({query:?}) should find `{expected}`; got {names:?}"
        );
    }
}

#[tokio::test]
async fn room_run_command_reaches_calls_contacts_notifications_and_settings_and_refuses_unsafe() {
    let room = setup_room("r1370-dispatch");

    // 1. Recents / call history + call status
    let history = room.run_cmd("calls history").await;
    assert!(history.ok, "calls history failed: {:?}", history.payload);
    assert!(
        history.payload.get("Call").is_some(),
        "expected Call response payload: {:?}",
        history.payload
    );
    let status = room.run_cmd("recents status").await;
    assert!(status.ok, "recents status failed: {:?}", status.payload);

    // 2. Active call mutation stays refused through the contained calls command
    let place = room
        .run_cmd(r#"calls place '{"number":"+15551234567","handler":"person"}'"#)
        .await;
    assert!(
        !place.ok,
        "calls place must be refused by contained calls command: {:?}",
        place.payload
    );

    // 3. Notifications list + mark_read + dismiss end-to-end
    let sent = room
        .tool(
            "mcp__chariox__chariox_notify_person",
            serde_json::json!({ "title": "Call Ana back" }),
        )
        .await;
    let card_id = sent.payload["card_id"].as_str().unwrap().to_owned();
    let listed = room.run_cmd("notifications list").await;
    assert!(listed.ok, "notifications list failed: {:?}", listed.payload);
    let cards = listed.payload["PersonInbox"]["cards"]
        .as_array()
        .expect("PersonInbox.cards array");
    assert!(
        cards.iter().any(|c| c["card_id"] == card_id),
        "notifications list must include {card_id}: {:?}",
        listed.payload
    );
    let marked = room
        .run_cmd(&format!("notifications mark_read {card_id}"))
        .await;
    assert!(
        marked.ok,
        "notifications mark_read failed: {:?}",
        marked.payload
    );
    let dismissed = room.run_cmd(&format!("inbox dismiss {card_id}")).await;
    assert!(
        dismissed.ok,
        "inbox dismiss failed: {:?}",
        dismissed.payload
    );
    let listed_after = room.run_cmd("notifications list").await;
    assert!(
        listed_after.payload["PersonInbox"]["cards"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["card_id"] != card_id),
        "dismissed card should leave notifications list"
    );

    // 4. Settings areas (always works on every platform) + human-only lock PIN refusal
    let areas = room.run_cmd("settings areas").await;
    assert!(areas.ok, "settings areas failed: {:?}", areas.payload);
    let unlock = room
        .run_cmd(r#"settings lock unlock '{"pin":"1234"}'"#)
        .await;
    assert!(
        !unlock.ok,
        "settings lock unlock must be refused: {:?}",
        unlock.payload
    );
    let set_pin = room
        .run_cmd(r#"settings lock set_pin '{"new_pin":"1234"}'"#)
        .await;
    assert!(
        !set_pin.ok,
        "settings lock set_pin must be refused: {:?}",
        set_pin.payload
    );

    // 5. Contacts command routes cleanly to Device::Contacts (may return Device absent in test env,
    // never command-unrouted/admission-denied)
    let contacts = room.run_cmd("contacts search Ana").await;
    let payload_str = contacts.payload.to_string();
    assert!(
        !payload_str.contains("not registered")
            && !payload_str.contains("room_tool_denied")
            && !payload_str.contains("Usage: contacts"),
        "contacts search should route to Device::Contacts, got: {payload_str}"
    );
}

#[test]
fn call_request_open_to_agents_allows_reads_and_refuses_mutations() {
    assert!(CallRequest {
        command: CallCommand::History {
            before_ms: None,
            limit: 20,
        },
    }
    .open_to_agents());
    assert!(CallRequest {
        command: CallCommand::Read {
            call_id: "call-1".into(),
            after_seq: 0,
        },
    }
    .open_to_agents());
    assert!(CallRequest {
        command: CallCommand::Status,
    }
    .open_to_agents());
    assert!(!CallRequest {
        command: CallCommand::Place {
            number: "+15551234567".into(),
            handler: CallHandlerChoice::Person,
        },
    }
    .open_to_agents());
}

#[test]
fn runtime_instructions_require_replying_in_latest_user_language() {
    let base = crate::prompt_assembly::bundled_prompt_template("runtime/base")
        .expect("bundled runtime/base template");
    assert!(
        base.to_lowercase()
            .contains("language of the person's latest message"),
        "runtime instructions must tell agents to reply in the language of the latest message"
    );
}
