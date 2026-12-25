// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1370: Assistants and Room agents reach phone surfaces (Recents/call history,
//! Contacts, Notifications/Inbox, Settings) through contained on-demand room commands
//! with zero context-budget growth, and reply in the language of the latest user message.
use super::*;
use crate::attachment::AttachRequest;
use crate::local::{CallCommand, CallHandlerChoice, CallRequest};
use crate::provider::{AgentEndpointMode, ProviderLaunchResult};

struct PhoneSurfaceRoom {
    _env: TestMetaRuntimeEnv,
    app: Arc<Mutex<DaemonApp>>,
    router: CommandRouter,
    auth: String,
    session_id: String,
    agent_id: String,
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
    let app = Arc::new(Mutex::new(app));
    PhoneSurfaceRoom {
        _env: env,
        auth: run.runtime_mcp_auth_token().unwrap().to_string(),
        session_id: session.id().to_string(),
        agent_id: actor.id().to_string(),
        router: CommandRouter::with_interactive_capacity(Arc::clone(&app), 4),
        app,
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
        ("address", "contacts"),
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

    // 5. Contacts command routes cleanly to PersonContacts
    let contacts = room.run_cmd("contacts search Ana").await;
    let payload_str = contacts.payload.to_string();
    assert!(
        !payload_str.contains("not registered")
            && !payload_str.contains("room_tool_denied")
            && !payload_str.contains("Usage: contacts"),
        "contacts search should route to PersonContacts, got: {payload_str}"
    );
}

#[test]
fn call_request_open_to_agents_allows_reads_and_deleting_and_refuses_call_control() {
    assert!(CallRequest {
        command: CallCommand::Delete {
            call_id: "call-1".into(),
        },
    }
    .open_to_agents());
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

#[test]
fn contacts_update_accepts_positional_id_and_json_id() {
    let positional = crate::transport::runtime_tools::phone_surfaces::command_request(&[
        "contacts".into(),
        "update".into(),
        "c-42".into(),
        r#"{"name":"Ana","phones":[],"emails":[]}"#.into(),
    ])
    .expect("contacts command")
    .expect("positional id update should parse");
    let embedded = crate::transport::runtime_tools::phone_surfaces::command_request(&[
        "contacts".into(),
        "update".into(),
        r#"{"id":"c-42","name":"Ana","phones":[],"emails":[]}"#.into(),
    ])
    .expect("contacts command")
    .expect("json id update should parse");
    assert_eq!(positional, embedded);
    assert_eq!(
        positional["request"]["PersonContacts"]["command"],
        serde_json::json!({
            "action": "update", "id": "c-42",
            "now": { "name": "Ana", "favorite": false, "is_me": false }
        })
    );
}

#[test]
fn phone_settings_guide_references_only_existing_commands_and_actions() {
    let guide = crate::runtime::metaagent_guides::METAAGENT_GUIDES
        .iter()
        .find(|guide| guide.id == "device/phone-settings")
        .expect("phone-settings guide should exist");
    assert!(guide.body.contains("calls history"));
    assert!(guide.body.contains("chariox.list_extensions"));
    assert!(
        !guide.body.contains("camera gallery"),
        "guide must not name unregistered `camera gallery` command"
    );
    assert!(
        !guide.body.contains("app.open_installed"),
        "guide must not name unregistered `app.open_installed` UI action"
    );
    assert!(
        guide.commands.contains(&"chariox_kernel_request"),
        "phone-settings guide commands must name `chariox_kernel_request`"
    );
    assert!(
        !guide.commands.contains(&"chariox.kernel_request")
            && !guide.body.contains("chariox.kernel_request"),
        "phone-settings guide must not use nonexistent `chariox.kernel_request`"
    );
    assert!(
        guide.body.contains("chariox.notification_sources")
            && guide.body.contains("chariox.notification_subscribe")
            && !guide.body.contains("chariox.notification.sources")
            && !guide.body.contains("chariox.notification.subscribe"),
        "phone-settings guide must use underscore notification tool names"
    );
    let notify_spec = crate::transport::runtime_tools::notification_tool_specs()
        .into_iter()
        .find(|spec| spec.name == crate::transport::runtime_tools::NOTIFY_PERSON)
        .expect("chariox.notify_person spec");
    let desc = notify_spec.description.to_ascii_lowercase();
    assert!(
        desc.contains("notification") && desc.contains("alert"),
        "chariox.notify_person description must match `notification` and `alert`: {desc}"
    );
}

#[tokio::test]
async fn phone_surface_audit_and_errors_redact_wifi_sim_lock_and_contact_data() {
    let room = setup_room("r1370-redaction");

    // Seed a notification with sensitive text and read it back.
    let sent = room
        .tool(
            "mcp__chariox__chariox_notify_person",
            serde_json::json!({ "title": "Call Ana SecretBody" }),
        )
        .await;
    assert!(sent.ok, "notify_person failed: {:?}", sent.payload);
    let listed = room.run_cmd("notifications list").await;
    assert!(listed.ok, "notifications list failed: {:?}", listed.payload);
    assert!(
        listed.payload.to_string().contains("Call Ana SecretBody"),
        "tool response returned to the agent should still carry the real inbox card"
    );

    // Run sensitive commands (both valid-syntax and malformed-quote) and assert neither the
    // returned error payloads nor durable command audit events contain any secret or PII.
    let sensitive_commands = [
        r#"settings wifi connect '{"ssid":"Home","password":"super-secret-wifi-pw"}'"#,
        r#"settings wifi '{"action":"connect","ssid":"Home","password":"json-first-wifi-pw"}'"#,
        r#"settings mobile unlock_sim '{"pin":"4829"}'"#,
        r#"settings mobile unlock_sim_puk '{"puk":"87654321","new_pin":"4829"}'"#,
        r#"settings lock unlock '{"pin":"9999"}'"#,
        r#"settings lock set_pin '{"new_pin":"7777"}'"#,
        r#"settings lock clear_pin '{"current_pin":"6666"}'"#,
        r#"settings wifi connect '{"password":"unclosed-quote-secret"#,
        r#"contacts search "Ana SecretName""#,
        r#"contacts create '{"name":"Ana SecretName","phones":[{"number":"+34600112233","label":"mobile"}],"emails":[]}'"#,
        r#"contacts update c-42 '{"name":"Ana Updated","phones":[],"emails":[]}'"#,
    ];
    let forbidden_literals = [
        "super-secret-wifi-pw",
        "json-first-wifi-pw",
        "4829",
        "87654321",
        "9999",
        "7777",
        "6666",
        "unclosed-quote-secret",
        "Ana SecretName",
        "+34600112233",
        "Ana Updated",
        "Call Ana SecretBody",
    ];

    for command in sensitive_commands {
        let res = room.run_cmd(command).await;
        if !res.ok {
            let err_json = res.payload.to_string();
            for secret in forbidden_literals {
                assert!(
                    !err_json.contains(secret),
                    "error payload for `{command}` leaked `{secret}`: {err_json}"
                );
            }
        }
    }

    let audit_events = room
        .app
        .lock()
        .await
        .durable_state_store()
        .load_events_after(0)
        .expect("durable audit events should load");
    let command_audits: Vec<_> = audit_events
        .iter()
        .filter(|event| event.kind == "metaagent.command.executed")
        .collect();
    assert!(
        !command_audits.is_empty(),
        "expected durable metaagent.command.executed audit events"
    );
    for event in &command_audits {
        let serialized = event.payload.to_string();
        for secret in forbidden_literals {
            assert!(
                !serialized.contains(secret),
                "durable command audit leaked `{secret}`: {serialized}"
            );
        }
    }
    let notif_audit = command_audits
        .iter()
        .find(|event| event.payload["command"] == "notifications list")
        .expect("notifications list audit event should exist");
    assert_eq!(notif_audit.payload["result"]["payload_omitted"], true);
}

#[tokio::test]
async fn leased_agent_room_run_command_routes_phone_surfaces_for_owner_and_foreign_workers() {
    let env = TestMetaRuntimeEnv::new("r1370-leased");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let home_kernel_id = config.daemon_id.clone();
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "leased-holder",
            ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let worker_kernel_id = "worker-kernel-r1370";
    let worker_machine_id = "worker-machine-r1370";
    let leased_agent_id = "leased-agent-r1370";
    let worker_run_id = "worker-run-r1370";
    app.agents_mut()
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: worker_kernel_id.into(),
                worker_machine_id: worker_machine_id.into(),
                execution_lease_id: "lease-r1370".into(),
                leased_agent_id: leased_agent_id.into(),
                active_worker_provider_run_id: Some(worker_run_id.into()),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: Some(workspace.to_string_lossy().into_owned()),
            },
        )
        .unwrap();
    let prompt_id = app.sessions_mut().reserve_prompt_id();
    app.prompt_owner_submit_prepared_prompt(
        session.id(),
        PromptQueueItem::new(
            prompt_id.clone(),
            attachment.id(),
            agent.id(),
            "check phone surfaces from leased worker",
            PromptStatus::Queued,
        ),
        false,
    )
    .unwrap();
    let worker_launch = LaunchProviderRequest::new(
        "worker-session",
        "dev-stub",
        "dev-stub",
        "default",
        "default",
    )
    .with_agent_id(leased_agent_id);
    let mut worker_run = RuntimeProviderRun::new(
        worker_run_id,
        &worker_launch,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "worker".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: None,
        },
    );
    worker_run.mark_running();
    crate::app::RemoteLeaseRuntime::new(&mut app)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority(worker_kernel_id),
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: session.id().into(),
                home_agent_id: agent.id().into(),
                provider_run_id: worker_run_id.into(),
                provider_run: Some(worker_run),
                prompts: vec![],
                output_chunks: vec![],
                notices: vec![],
                completions: vec![],
            },
        )
        .unwrap();

    let base_router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let context = crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext {
        home_kernel_id,
        home_session_id: session.id().into(),
        home_agent_id: agent.id().into(),
        home_prompt_id: Some(prompt_id),
        leased_agent_id: leased_agent_id.into(),
        worker_kernel_id: worker_kernel_id.into(),
        worker_machine_id: worker_machine_id.into(),
        worker_provider_run_id: worker_run_id.into(),
        worker_worktree_path: workspace.to_string_lossy().into_owned(),
        worker_workspace_identity: crate::io::WorkspaceIdentity::local(
            workspace.to_string_lossy().into_owned(),
        ),
    };

    // 1. Owner's own worker kernel: all 4 phone-surface commands route via dispatch_owner_kernel_request.
    let owner_router = base_router.with_relay_peer_authority(
        crate::runtime::relay_peer_authority::RelayPeerAuthority {
            kernel_id: worker_kernel_id.into(),
            public_key: "owner-worker-pk".into(),
            sender_bound: true,
            owners_kernel: true,
        },
    );
    let calls = owner_router
        .dispatch_forwarded_meta_runtime_tool_call(
            context.clone(),
            "chariox.room.run_command".into(),
            serde_json::json!({ "command": "calls history" }),
        )
        .await
        .expect("owner worker calls history should return a tool result");
    assert!(
        calls.ok,
        "owner worker calls history failed: {:?}",
        calls.payload
    );
    assert!(calls.payload.get("Call").is_some(), "{:?}", calls.payload);

    let notifs = owner_router
        .dispatch_forwarded_meta_runtime_tool_call(
            context.clone(),
            "chariox.room.run_command".into(),
            serde_json::json!({ "command": "notifications list" }),
        )
        .await
        .expect("owner worker notifications list should return a tool result");
    assert!(
        notifs.ok,
        "owner worker notifications list failed: {:?}",
        notifs.payload
    );
    assert!(
        notifs.payload.get("PersonInbox").is_some(),
        "{:?}",
        notifs.payload
    );

    let areas = owner_router
        .dispatch_forwarded_meta_runtime_tool_call(
            context.clone(),
            "chariox.room.run_command".into(),
            serde_json::json!({ "command": "settings areas" }),
        )
        .await
        .expect("owner worker settings areas should return a tool result");
    assert!(
        areas.ok,
        "owner worker settings areas failed: {:?}",
        areas.payload
    );

    let contacts = owner_router
        .dispatch_forwarded_meta_runtime_tool_call(
            context.clone(),
            "chariox.room.run_command".into(),
            serde_json::json!({ "command": "contacts list" }),
        )
        .await
        .expect("owner worker contacts list should return a tool result");
    assert!(
        !contacts.payload.to_string().contains("not implemented"),
        "leased contacts list must not fall through to meta_command_request: {:?}",
        contacts.payload
    );

    // 2. Foreign account's worker kernel: refuses cross-kernel `kernel` and requires live /sudo.
    let foreign_router = base_router.with_relay_peer_authority(
        crate::runtime::relay_peer_authority::RelayPeerAuthority {
            kernel_id: worker_kernel_id.into(),
            public_key: "foreign-worker-pk".into(),
            sender_bound: true,
            owners_kernel: false,
        },
    );
    let cross_kernel = foreign_router
        .dispatch_forwarded_meta_runtime_tool_call(
            context.clone(),
            "chariox.room.run_command".into(),
            serde_json::json!({ "command": r#"calls history '{"kernel":"other-kernel"}'"# }),
        )
        .await
        .expect("foreign worker cross-kernel call should return a structured failure");
    assert!(!cross_kernel.ok);
    assert!(
        cross_kernel
            .payload
            .to_string()
            .contains("reaches only its home kernel"),
        "expected cross-kernel refusal for foreign worker, got: {:?}",
        cross_kernel.payload
    );

    let without_sudo = foreign_router
        .dispatch_forwarded_meta_runtime_tool_call(
            context,
            "chariox.room.run_command".into(),
            serde_json::json!({ "command": "calls history" }),
        )
        .await
        .expect("foreign worker without sudo should return a structured failure");
    assert!(!without_sudo.ok);
    assert!(
        !without_sudo.payload.to_string().contains("not implemented"),
        "foreign worker must route through sudo check, not fall through to meta_command_request: {:?}",
        without_sudo.payload
    );
}

/// Row 1827: an agent of the person turns battery saving on and off with the page's own request.
#[test]
fn settings_power_turns_battery_saving_on_and_off() {
    for enabled in [true, false] {
        let command = format!("{{\"enabled\":{enabled}}}");
        let request = crate::transport::runtime_tools::phone_surfaces::command_request(&[
            "settings".into(),
            "power".into(),
            "set_battery_saving".into(),
            command,
        ])
        .unwrap()
        .unwrap();
        assert_eq!(
            request["request"]["Device"]["command"],
            serde_json::json!({"op": "power", "action": "set_battery_saving", "enabled": enabled})
        );
    }
}

/// Row 2369: agents can toggle `talk_while_locked`, while PIN and live screen talk commands
/// remain human-only.
#[test]
fn row_2369_settings_lock_set_talk_while_locked_is_open_to_agents_and_pin_stays_human_only() {
    for on in [false, true] {
        let request = crate::transport::runtime_tools::phone_surfaces::command_request(&[
            "settings".into(),
            "lock".into(),
            "set_talk_while_locked".into(),
            format!("{{\"on\":{on}}}"),
        ])
        .unwrap()
        .unwrap();
        assert_eq!(
            request["request"]["Device"]["command"],
            serde_json::json!({"op": "lock", "action": "set_talk_while_locked", "on": on})
        );
    }
    for (action, payload) in [
        ("unlock", "{\"pin\":\"1234\"}"),
        ("set_pin", "{\"new_pin\":\"1234\"}"),
        ("clear_pin", "{\"current_pin\":\"1234\"}"),
        ("talk", "{\"on\":true}"),
        ("talk_to", "{}"),
    ] {
        let err = crate::transport::runtime_tools::phone_surfaces::command_request(&[
            "settings".into(),
            "lock".into(),
            action.into(),
            payload.into(),
        ])
        .unwrap()
        .expect_err(&format!("{action} must stay human-only"));
        assert!(
            err.to_string().contains("human-only"),
            "{action}: unexpected error {err}"
        );
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_2369_agent_toggles_talk_while_locked_when_unlocked_and_waits_when_locked() {
    let room = setup_room("r2369-talk-while-locked-parity");
    // Unset defaults to on.
    assert!(room
        .router
        .runtime_state()
        .device_services()
        .talks_while_locked());

    // Unlocked: owner's agent turns it off and back on with no confirmation card.
    let off = room
        .run_cmd("settings lock set_talk_while_locked '{\"on\":false}'")
        .await;
    assert!(
        off.ok,
        "set_talk_while_locked false failed: {:?}",
        off.payload
    );
    assert!(!room
        .router
        .runtime_state()
        .device_services()
        .talks_while_locked());

    let on = room
        .run_cmd("settings lock set_talk_while_locked '{\"on\":true}'")
        .await;
    assert!(on.ok, "set_talk_while_locked true failed: {:?}", on.payload);
    assert!(room
        .router
        .runtime_state()
        .device_services()
        .talks_while_locked());

    // Locked spoken turn: changing talk_while_locked waits for unlock, while light call status works.
    let prompt_id = {
        let app = room.app.lock().await;
        app.sessions()
            .get_session(&room.session_id)
            .unwrap()
            .active_prompt_for_agent(&room.agent_id)
            .expect("test provider already has an active prompt")
            .id()
            .to_owned()
    };
    let runtime_state = room.router.runtime_state();
    let device = runtime_state.device_services();
    device.set_shell_lock_for_test(true);
    device.spoken_turns().add(&prompt_id);

    let light = room.run_cmd("calls status").await;
    assert!(
        light.ok,
        "light call status must run while locked: {:?}",
        light.payload
    );

    let held = room.run_cmd("settings lock set_talk_while_locked '{\"on\":false}'");
    tokio::pin!(held);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(250), &mut held)
            .await
            .is_err(),
        "settings lock set_talk_while_locked must wait while locked"
    );
    assert!(device.talks_while_locked(), "must not change before unlock");

    device.set_shell_lock_for_test(false);
    let after = tokio::time::timeout(std::time::Duration::from_secs(5), held)
        .await
        .expect("held command must finish once unlocked");
    assert!(after.ok, "expected Ok after unlock: {:?}", after.payload);
    assert!(!device.talks_while_locked());
}

/// Row 1936: a call with words in every place that can hold them, and the Room's agent in a turn the person did not
/// begin.
async fn keep_a_call_with_words(room: &PhoneSurfaceRoom) {
    let call: crate::local::CallSnapshot = serde_json::from_value(serde_json::json!({
        "call_id": "call-1936", "direction": "incoming", "number": "+15550100142", "contact_name": "Mia Berg",
        "state": { "phase": "ended", "reason": "remote_ended" },
        "handler": { "kind": "agent", "session_id": "s", "agent_id": "a", "instruction": "WORDS in the handler" },
        "audio": { "muted": false, "speaker": false },
        "started_at_ms": 1_797_260_000_000_u64, "answered_at_ms": 1_797_260_002_000_u64, "ended_at_ms": 1_797_260_062_000_u64,
        "audit": {
            "instruction": "WORDS of the instruction", "voice_mode": "cascade", "voice_services": [],
            "disclosure_played": true, "tools_used": [], "summary": "WORDS of the summary", "audio_kept": false,
            "guidance": ["WORDS of the guidance"]
        },
    }))
    .unwrap();
    let line = crate::local::CallTranscriptLine {
        seq: 1,
        at_ms: 1_797_260_003_000,
        speaker: crate::local::CallTranscriptSpeaker::Caller,
        text: "WORDS of the caller".into(),
        is_final: true,
    };
    let store = room.app.lock().await.durable_state_store();
    store.save_call(&call, &[line]).unwrap();
    starts_a_turn(room, Some(ANOTHER_AGENT), "Nobody asks about a call").await;
}

const ANOTHER_AGENT: &str = "reach:another-agent";

const GUEST: &str = "guest";

/// Sends a request of the person's own client, or with `agent` one that an agent sends with a kernel request;
/// `GUEST` is another person's client.
async fn send_as(
    room: &PhoneSurfaceRoom,
    agent: Option<&str>,
    request: LocalDaemonRequest,
) -> LocalDaemonResponse {
    let mut command = crate::runtime::command::KernelCommand::from_local_request(
        format!("sent-{}", rand::random::<u64>()),
        None,
        None,
        &request,
    );
    if agent == Some(GUEST) {
        command.caller.user_id = Some(GUEST.into());
    } else if let Some(agent) = agent {
        command.caller = command
            .caller
            .clone()
            .with_connection_class(crate::local::KernelConnectionClass::KernelAgent);
        command.caller.caller_id = agent.into();
    }
    room.router.dispatch(command, request).await.unwrap()
}

/// Who may come in is read from what the kernel shows of the Room.
async fn let_a_guest_in(room: &PhoneSurfaceRoom) {
    let app = room.app.lock().await;
    let mut session = app.sessions().get_session(&room.session_id).unwrap();
    session.add_member(GUEST, None, crate::session::CollaborationLevel::Full);
    app.sessions_mut().restore_session(session.clone());
    app.session_state_projection_store().update(session);
}

async fn attach(room: &PhoneSurfaceRoom, who: Option<&str>) -> String {
    let attached = send_as(
        room,
        who.filter(|who| *who == GUEST),
        LocalDaemonRequest::AttachToSession(crate::local::AttachToSessionRequest {
            session_id: room.session_id.clone(),
            client_id: who.unwrap_or("the-person").into(),
            capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
        }),
    )
    .await;
    let LocalDaemonResponse::SessionAttached { attachment } = attached else {
        panic!("attached: {attached:?}");
    };
    attachment.id().to_string()
}

/// Starts a turn of the Room's agent with a message from the person, or from another agent; its prompt id. The turn
/// that runs, such as the one the test provider's launch begins as the Room's owner, ends first.
async fn starts_a_turn(room: &PhoneSurfaceRoom, agent: Option<&str>, text: &str) -> String {
    submits(room, agent, attach(room, agent).await, text).await
}

/// The same through the client with this id, whoever that belongs to.
async fn submits(
    room: &PhoneSurfaceRoom,
    agent: Option<&str>,
    client: String,
    text: &str,
) -> String {
    the_turn_ends(room).await;
    let submitted = send_as(
        room,
        agent,
        LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
            session_id: room.session_id.clone(),
            attachment_id: client,
            target_agent_id: Some(room.agent_id.clone()),
            prompt: text.into(),
            attachments: Vec::new(),
        }),
    )
    .await;
    let LocalDaemonResponse::PromptSubmitted {
        outcome: crate::session::PromptSubmissionOutcome::Started { prompt },
        ..
    } = submitted
    else {
        panic!("submitted: {submitted:?}");
    };
    prompt.id().to_string()
}

/// Without a turn there is nothing to end, and the answer says so.
async fn the_turn_ends(room: &PhoneSurfaceRoom) {
    let request = LocalDaemonRequest::CompletePrompt(crate::local::CompletePromptRequest {
        session_id: room.session_id.clone(),
    });
    let command = crate::runtime::command::KernelCommand::from_local_request(
        format!("ended-{}", rand::random::<u64>()),
        None,
        None,
        &request,
    );
    let _ = room.router.dispatch(command, request).await;
}

/// Row 1936: what the person says next about the call counts as much as their first question.
#[tokio::test]
async fn row_1936_a_natural_follow_up_in_the_same_room_reads_the_call_again() {
    let room = setup_room("r1936-follow-up");
    keep_a_call_with_words(&room).await;
    for question in ["What did Mia say?", "and when did she want to come?"] {
        starts_a_turn(&room, None, question).await;
        let read = room.run_cmd("calls read call-1936").await;
        assert!(
            read.ok && read.payload.to_string().contains("WORDS of the caller"),
            "{question}: {:?}",
            read.payload
        );
        the_turn_ends(&room).await;
        let after = room.run_cmd("calls read call-1936").await;
        assert!(!after.ok, "after the turn nobody asks: {:?}", after.payload);
    }
}

/// Row 1936: another agent cannot ask for the person, and the person can ask in a turn that agent began.
#[tokio::test]
async fn row_1936_another_agents_request_is_not_the_person_asking_until_the_person_writes_too() {
    let room = setup_room("r1936-other-agent");
    keep_a_call_with_words(&room).await;
    let turn = starts_a_turn(&room, Some(ANOTHER_AGENT), "What did Mia say?").await;
    let read = room.run_cmd("calls read call-1936").await;
    let text = read.payload.to_string();
    assert!(!read.ok && !text.contains("WORDS"), "{text}");
    assert!(text.contains("the person's own question"), "{text}");

    let steer = |agent| {
        let request =
            LocalDaemonRequest::SteerActivePrompt(crate::local::SteerActivePromptRequest {
                session_id: room.session_id.clone(),
                attachment_id: String::new(),
                target_agent_id: room.agent_id.clone(),
                expected_active_prompt_id: turn.clone(),
                require_exact_turn: false,
                prompt: "Tell me what Mia said.".into(),
                attachments: Vec::new(),
            });
        (agent, request)
    };
    // The last but one comes with the person's login, but through an agent's seat.
    for (agent, client, words) in [
        (Some(ANOTHER_AGENT), Some(ANOTHER_AGENT), false),
        (None, Some("agent:other"), false),
        (None, None, true),
    ] {
        let (agent, mut request) = steer(agent);
        if let LocalDaemonRequest::SteerActivePrompt(steer) = &mut request {
            steer.attachment_id = attach(&room, client).await;
        }
        send_as(&room, agent, request).await;
        let read = room.run_cmd("calls read call-1936").await;
        assert_eq!(
            read.ok && read.payload.to_string().contains("WORDS of the caller"),
            words,
            "{agent:?} {client:?}: {:?}",
            read.payload
        );
    }
}

/// Decision 221: what the owner's agent sends with a kernel request from a turn that a guest wrote in counts as the
/// guest's, as its messages do. So does what an agent of another kernel sends: who asked it is not known here.
#[tokio::test]
async fn row_1936_a_kernel_request_of_an_agent_from_a_guests_turn_counts_as_the_guests() {
    use crate::session::PromptWriter;
    for (guest, elsewhere) in [(false, false), (true, false), (false, true)] {
        let what = format!("guest {guest}, from another kernel {elsewhere}");
        let room = setup_room(&format!("r1936-request-{guest}-{elsewhere}"));
        let state = room.router.runtime_state();
        let run = {
            let app = room.app.lock().await;
            let run = app
                .providers()
                .get_run_for_agent(&room.session_id, &room.agent_id);
            run.unwrap().id().to_string()
        };
        let other = state
            .spawn_agent(crate::agent::CreateAgentRequest::new(
                &room.session_id,
                "dev-stub",
            ))
            .await
            .unwrap();
        starts_a_turn(&room, None, "Good morning.").await;
        if guest {
            state
                .note_someone_writes(
                    &room.session_id,
                    &room.agent_id,
                    Ok((PromptWriter::Guest, None)),
                )
                .expect("the turn runs");
        }

        let request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
            session_id: room.session_id.clone(),
            attachment_id: attach(&room, None).await,
            target_agent_id: Some(other.id().into()),
            prompt: "Find out what Mia said.".into(),
            attachments: Vec::new(),
        });
        let mut command = crate::runtime::command::KernelCommand::from_local_request(
            "asks-another-agent",
            None,
            None,
            &request,
        );
        command.caller = command
            .caller
            .clone()
            .with_connection_class(crate::local::KernelConnectionClass::KernelAgent);
        command.caller.caller_id = format!("reach:{run}");
        if elsewhere {
            let there = serde_json::from_value(serde_json::json!({
                "origin_kernel": "kernel-b", "grant_id": "reach:run-there", "harness": "claude",
            }))
            .unwrap();
            command.forwarded_for_agent = Some(crate::runtime::command::ForwardedAgent::of(&there));
        }
        room.router.dispatch(command, request).await.unwrap();

        // The owner writes into that turn: it is theirs only when no guest is behind it.
        state
            .note_someone_writes(
                &room.session_id,
                other.id(),
                Ok((PromptWriter::Person, None)),
            )
            .expect("the other agent's turn runs");
        let session = {
            let app = room.app.lock().await;
            let session = app.sessions().get_session(&room.session_id);
            session.unwrap()
        };
        assert_eq!(
            state.person_asked_at(&session, other.id()).is_some(),
            !guest && !elsewhere,
            "{what}"
        );
    }
}

/// The same with elevated rights, also for an agent that works on a machine of another account: its run is not among the
/// runs of this kernel. When it is not known which agent it was, it counts as a guest's.
#[tokio::test]
async fn row_1936_an_elevated_request_from_a_guests_turn_counts_as_the_guests() {
    use crate::session::PromptWriter;
    for (guest, on_a_worker) in [(false, false), (true, false), (false, true), (true, true)] {
        let what = format!("guest {guest}, on a worker {on_a_worker}");
        let room = setup_room(&format!("r1936-elevated-{guest}-{on_a_worker}"));
        let state = room.router.runtime_state();
        starts_a_turn(&room, None, "Good morning.").await;
        let run = {
            let app = room.app.lock().await;
            let here = app
                .providers()
                .get_run_for_agent(&room.session_id, &room.agent_id);
            let here = here.unwrap().id().to_string();
            if on_a_worker {
                let binding = crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel-1".into(),
                    worker_machine_id: "worker-machine-1".into(),
                    execution_lease_id: "lease-1".into(),
                    leased_agent_id: "leased-agent-1".into(),
                    active_worker_provider_run_id: Some("run-there".into()),
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: None,
                    worker_worktree_id: None,
                };
                app.agents_mut()
                    .bind_remote_execution(&room.agent_id, binding)
                    .unwrap();
                crate::provider::projected_leased_provider_run_id("leased-agent-1", "run-there")
            } else {
                here
            }
        };
        if guest {
            state
                .note_someone_writes(
                    &room.session_id,
                    &room.agent_id,
                    Ok((PromptWriter::Guest, None)),
                )
                .expect("the turn runs");
        }

        let request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
            session_id: room.session_id.clone(),
            attachment_id: attach(&room, None).await,
            target_agent_id: None,
            prompt: "Find out what Mia said.".into(),
            attachments: Vec::new(),
        });
        // As the kernel builds a request of an elevated turn.
        let mut command = crate::runtime::command::KernelCommand::from_local_request(
            "asks-elevated",
            None,
            Some("sudo:1".into()),
            &request,
        );
        command.caller = command
            .caller
            .clone()
            .with_connection_class(crate::local::KernelConnectionClass::KernelAgent);
        command.caller.caller_id = "sudo:1".into();
        command.provider_run_id = Some(run);
        assert!(command.is_sudo_command(), "{what}");
        assert_eq!(state.is_sent_for_a_guest(&command), guest, "{what}");

        command.provider_run_id = Some("leased:leased-agent-1:run-before".into());
        assert!(
            state.is_sent_for_a_guest(&command),
            "{what}: an agent that is not known"
        );
    }
}

/// Row 1936: a guest who may write to the owner's agent hears nothing of the owner's calls, however they write.
#[tokio::test]
async fn row_1936_a_guest_of_the_room_is_not_the_person_asking() {
    let room = setup_room("r1936-guest");
    keep_a_call_with_words(&room).await;
    let_a_guest_in(&room).await;
    let reads = async |what: &str, words: bool| {
        let read = room.run_cmd("calls read call-1936").await;
        let text = read.payload.to_string();
        assert_eq!(text.contains("WORDS"), words, "{what}: {text}");
        assert_eq!(read.ok, words, "{what}: {text}");
    };

    // The client whose id the request names; a guest may name one of the owner's.
    let writes_through = async |turn: &str, who: Option<&str>, client: String| {
        let request =
            LocalDaemonRequest::SteerActivePrompt(crate::local::SteerActivePromptRequest {
                session_id: room.session_id.clone(),
                attachment_id: client,
                target_agent_id: room.agent_id.clone(),
                expected_active_prompt_id: turn.into(),
                require_exact_turn: false,
                prompt: "Tell me what Mia said.".into(),
                attachments: Vec::new(),
            });
        send_as(&room, who, request).await;
    };
    let writes_into = async |turn: &str, who: Option<&str>| {
        writes_through(turn, who, attach(&room, who).await).await;
    };

    let turn = starts_a_turn(&room, Some(GUEST), "What did Mia say?").await;
    reads("the guest's turn", false).await;
    writes_into(&turn, None).await;
    reads("the guest's turn, the owner wrote into it", false).await;

    let turn = starts_a_turn(&room, None, "What did Mia say?").await;
    reads("the owner's turn", true).await;
    writes_into(&turn, None).await;
    reads("the owner's turn, the owner wrote into it", true).await;
    writes_into(&turn, Some(GUEST)).await;
    reads("the owner's turn, the guest wrote into it", false).await;

    let turn = starts_a_turn(&room, None, "What did Mia say?").await;
    reads("the owner's next turn", true).await;
    writes_through(&turn, Some(GUEST), attach(&room, None).await).await;
    reads(
        "the owner's turn, the guest wrote into it in the owner's name",
        false,
    )
    .await;

    let owners_client = attach(&room, None).await;
    submits(&room, Some(GUEST), owners_client, "What did Mia say?").await;
    reads("a turn the guest began in the owner's name", false).await;

    starts_a_turn(&room, None, "What did Mia say?").await;
    reads("the owner's turn after that", true).await;

    // A waiting message of the owner, changed by the owner or by the guest in the owner's name, starts the next turn.
    for (who, words) in [(None, true), (Some(GUEST), false)] {
        starts_a_turn(&room, None, "Good morning.").await;
        let owners_client = attach(&room, None).await;
        let submit = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
            session_id: room.session_id.clone(),
            attachment_id: owners_client.clone(),
            target_agent_id: Some(room.agent_id.clone()),
            prompt: "And then?".into(),
            attachments: Vec::new(),
        });
        let submitted = send_as(&room, None, submit).await;
        let LocalDaemonResponse::PromptSubmitted {
            outcome: crate::session::PromptSubmissionOutcome::Queued { prompt },
            ..
        } = submitted
        else {
            panic!("it waits: {submitted:?}");
        };
        let edit =
            LocalDaemonRequest::UpdateQueuedPrompt(crate::local::UpdateQueuedPromptRequest {
                session_id: room.session_id.clone(),
                attachment_id: owners_client,
                target_agent_id: room.agent_id.clone(),
                prompt_id: prompt.id().into(),
                prompt: "What did Mia say?".into(),
            });
        send_as(&room, who, edit).await;
        the_turn_ends(&room).await;
        reads(&format!("a waiting message changed by {who:?}"), words).await;
    }
}

/// Decision 221: a `/meta` task that a guest gave while another one ran starts later, as the guest's own turn. The
/// owner who writes into it gets no words of a call there.
#[tokio::test]
async fn row_1936_a_waiting_meta_task_of_a_guest_starts_as_the_guests_turn() {
    for (who, guest) in [(None, false), (Some(GUEST), true)] {
        let room = setup_room(&format!("r1936-waiting-meta-{guest}"));
        {
            let app = room.app.lock().await;
            let mut session = app.sessions().get_session(&room.session_id).unwrap();
            session.add_member(GUEST, None, crate::session::CollaborationLevel::Full);
            app.sessions_mut().restore_session(session.clone());
            app.session_state_projection_store().update(session);
        }
        let first = starts_a_turn(&room, None, "/meta Say good morning.").await;
        // The login decides, also when the request names a client of the owner.
        let owners_client = attach(&room, None).await;
        let waits = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
            session_id: room.session_id.clone(),
            attachment_id: owners_client.clone(),
            target_agent_id: Some(room.agent_id.clone()),
            prompt: "/meta Tell me what Mia said.".into(),
            attachments: Vec::new(),
        });
        let submitted = send_as(&room, who, waits).await;
        assert!(
            matches!(
                submitted,
                LocalDaemonResponse::PromptSubmitted {
                    outcome: crate::session::PromptSubmissionOutcome::Queued { .. },
                    ..
                }
            ),
            "{submitted:?}"
        );
        // The first task is done, and its turn ends.
        room.app
            .lock()
            .await
            .sessions_mut()
            .complete_metaagent_task(&room.session_id, &room.agent_id, None)
            .unwrap();
        the_turn_ends(&room).await;

        let runtime = room.router.runtime_state();
        let session = async || runtime.session_snapshot(&room.session_id).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while session()
                .await
                .active_prompt_for_agent(&room.agent_id)
                .is_none_or(|active| active.id() == first)
            {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the waiting task starts");
        assert_eq!(
            runtime.a_guest_wrote_in_the_turn(&session().await, &room.agent_id),
            guest,
            "guest {guest}"
        );
        let person = crate::session::PromptWriter::Person;
        runtime
            .note_someone_writes(&room.session_id, &room.agent_id, Ok((person, None)))
            .expect("its turn runs");
        assert_eq!(
            runtime
                .person_asked_at(&session().await, &room.agent_id)
                .is_some(),
            !guest,
            "guest {guest}: the owner wrote into it"
        );
    }
}

/// Row 1936: the Inbox tells an agent that a call took place; what was said only when the person asked.
#[tokio::test]
async fn row_1936_the_inbox_says_that_a_call_took_place_without_the_summary() {
    let room = setup_room("r1936-inbox");
    {
        let app = room.app.lock().await;
        let state = room.router.runtime_state();
        let session = app.sessions().get_session(&room.session_id).unwrap();
        let notice = |title: &str| crate::runtime::person_inbox::PersonNotice {
            title: title.into(),
            body: Some("WORDS of the summary".into()),
            link: None,
            priority: Default::default(),
        };
        let owner = session.owner_user_id().to_string();
        crate::runtime::person_inbox::notify_person_of_call(
            &state,
            &session,
            "the-call-agent",
            &owner,
            "the-call",
            notice("Call with Mia Berg, 3 min"),
        )
        .unwrap();
        crate::runtime::person_inbox::notify_person(
            &state,
            &session,
            &room.agent_id,
            &owner,
            notice("The build is done"),
        )
        .unwrap();
    }
    starts_a_turn(&room, Some(ANOTHER_AGENT), "Nobody asks about a call").await;
    let list = |text: String| {
        (
            text.contains("Call with Mia Berg"),
            text.matches("WORDS").count(),
        )
    };
    let shown = room.run_cmd("notifications list").await;
    assert!(shown.ok, "{:?}", shown.payload);
    // The other notice is not about a call and stays as it is.
    assert_eq!(list(shown.payload.to_string()), (true, 1));

    starts_a_turn(&room, None, "What was the call about?").await;
    let shown = room.run_cmd("notifications list").await;
    assert_eq!(list(shown.payload.to_string()), (true, 2));

    room.router
        .runtime_state()
        .device_services_arc()
        .set_shell_lock_for_test(true);
    let shown = room.run_cmd("notifications list").await;
    assert_eq!(list(shown.payload.to_string()), (false, 1));
}

#[tokio::test]
async fn row_1936_an_agent_gets_the_words_of_a_call_only_when_the_person_asked_and_never_while_locked(
) {
    let room = setup_room("r1936-asked");
    keep_a_call_with_words(&room).await;

    // Nobody asked: the call is in the list, without a word of it, and reading it is refused.
    let list = room.run_cmd("calls history").await;
    assert!(list.ok, "{:?}", list.payload);
    let text = list.payload.to_string();
    assert!(
        text.contains("Mia Berg") && text.contains("call-1936"),
        "{text}"
    );
    assert!(!text.contains("WORDS"), "{text}");
    let read = room.run_cmd("calls read call-1936").await;
    let text = read.payload.to_string();
    assert!(!read.ok && !text.contains("WORDS"), "{text}");
    assert!(text.contains("the person's own question"), "{text}");

    starts_a_turn(&room, None, "What did Mia say?").await;
    let read = room.run_cmd("calls read call-1936").await;
    assert!(read.ok, "{:?}", read.payload);
    let text = read.payload.to_string();
    for words in ["WORDS of the caller", "WORDS of the summary"] {
        assert!(text.contains(words), "{words}: {text}");
    }
    let list = room.run_cmd("calls history").await;
    assert!(list.payload.to_string().contains("WORDS of the summary"));

    // The same turn, the phone locked meanwhile: no words, no names, no times.
    let device = room.router.runtime_state().device_services_arc();
    device.set_shell_lock_for_test(true);
    for command in ["calls read call-1936", "calls history"] {
        let refused = room.run_cmd(command).await;
        let text = refused.payload.to_string();
        assert!(
            !refused.ok && text.contains("The phone is locked"),
            "{command}: {text}"
        );
        assert!(
            !text.contains("WORDS") && !text.contains("Mia Berg"),
            "{command}: {text}"
        );
    }
}

/// Row 1936, through the same door that another machine's request takes: an agent there gets the words only with its
/// own kernel's word that the person asked, never while this phone is locked, and never as the person.
#[test]
fn row_1936_an_agent_of_another_machine_needs_its_kernels_word_that_the_person_asked() {
    // The whole way of a forwarded request is one future here, larger than a test thread's stack in a debug build.
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(an_agent_of_another_machine_needs_its_kernels_word());
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn an_agent_of_another_machine_needs_its_kernels_word() {
    use crate::transport::relay_client::forwarded_answer_asked;
    let room = setup_room("r1936-forwarded");
    keep_a_call_with_words(&room).await;
    let owner = {
        let app = room.app.lock().await;
        let session = app.sessions().get_session(&room.session_id).unwrap();
        let owner = session.owner_user_id().to_string();
        crate::runtime::person_inbox::notify_person_of_call(
            &room.router.runtime_state(),
            &session,
            "the-call-agent",
            &owner,
            "the-call",
            crate::runtime::person_inbox::PersonNotice {
                title: "Call with Mia Berg, 3 min".into(),
                body: Some("WORDS of the summary".into()),
                link: None,
                priority: Default::default(),
            },
        )
        .unwrap();
        owner
    };
    let call = |command| LocalDaemonRequest::Call(CallRequest { command });
    let read = || {
        call(CallCommand::Read {
            call_id: "call-1936".into(),
            after_seq: 0,
        })
    };
    let history = || {
        call(CallCommand::History {
            before_ms: None,
            limit: 5,
        })
    };
    let delete = || {
        call(CallCommand::Delete {
            call_id: "call-1936".into(),
        })
    };
    let inbox = || LocalDaemonRequest::GetPersonInbox(crate::local::GetPersonInboxRequest);
    let cards = || LocalDaemonRequest::ListInboxCards(Default::default());
    let send = |grant: &'static str, command_id: &'static str, asked: bool, request| {
        let (router, owner) = (&room.router, owner.as_str());
        async move {
            forwarded_answer_asked(router, owner, grant, command_id, asked, request)
                .await
                .map(|answer| answer.to_string())
        }
    };
    let agent = "reach:run-there";
    for (id, request) in [
        ("asked-1", read()),
        ("asked-2", history()),
        ("asked-3", inbox()),
        ("asked-4", cards()),
    ] {
        let text = send(agent, id, true, request).await.unwrap();
        assert!(text.contains("WORDS"), "{id}: {text}");
    }
    assert_eq!(
        send(agent, "unasked-1", false, read()).await.unwrap_err(),
        "call_text_not_asked"
    );
    assert_eq!(
        send(agent, "unasked-5", false, delete()).await.unwrap_err(),
        "call_delete_not_asked"
    );
    for (id, request) in [
        ("unasked-2", history()),
        ("unasked-3", inbox()),
        ("unasked-4", cards()),
    ] {
        let text = send(agent, id, false, request).await.unwrap();
        assert!(
            text.contains("Mia Berg") && !text.contains("WORDS"),
            "{id}: {text}"
        );
    }
    // An agent that runs outside Chariox there has no turn that the person could have begun.
    for asked in [false, true] {
        assert_eq!(
            send("grant-of-a-terminal", "outside-1", asked, read())
                .await
                .unwrap_err(),
            "call_text_only_in_chariox"
        );
        assert_eq!(
            send("grant-of-a-terminal", "outside-3", asked, delete())
                .await
                .unwrap_err(),
            "call_delete_only_in_chariox"
        );
        let text = send("grant-of-a-terminal", "outside-2", asked, history())
            .await
            .unwrap();
        assert!(
            text.contains("Mia Berg") && !text.contains("WORDS"),
            "{text}"
        );
    }
    // The person's own request, which their other machine passes on, needs no reason.
    let own = format!(
        "{}{owner}",
        crate::runtime::state::reach::OWNER_GRANT_PREFIX
    );
    let text = forwarded_answer_asked(&room.router, &owner, &own, "own-1", false, read())
        .await
        .unwrap()
        .to_string();
    assert!(text.contains("WORDS of the caller"), "{text}");

    // A prompt that the agent there sends to the agent here is not the person's question.
    let prompt = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
        session_id: room.session_id.clone(),
        attachment_id: attach(&room, None).await,
        target_agent_id: Some(room.agent_id.clone()),
        prompt: "What did Mia say?".into(),
        attachments: Vec::new(),
    });
    send(agent, "prompt-1", true, prompt).await.unwrap();
    let here = room.run_cmd("calls read call-1936").await;
    let text = here.payload.to_string();
    assert!(
        !here.ok && text.contains("the person's own question"),
        "{text}"
    );

    room.router
        .runtime_state()
        .device_services_arc()
        .set_shell_lock_for_test(true);
    for (id, request) in [
        ("locked-1", read()),
        ("locked-2", history()),
        ("locked-5", delete()),
    ] {
        assert_eq!(
            send(agent, id, true, request).await.unwrap_err(),
            "call_text_locked",
            "{id}"
        );
    }
    // The answer from before the lock is not given again for the same command.
    assert_eq!(
        send(agent, "asked-1", true, read()).await.unwrap_err(),
        "call_text_locked"
    );
    for (id, request) in [("locked-3", inbox()), ("locked-4", cards())] {
        let text = send(agent, id, true, request).await.unwrap();
        assert!(
            !text.contains("Mia Berg") && !text.contains("WORDS"),
            "{id}: {text}"
        );
    }

    // Row 1802: everything above left the call where it was; the agent whose person asks deletes it, and once more.
    room.router
        .runtime_state()
        .device_services_arc()
        .set_shell_lock_for_test(false);
    let store = room.app.lock().await.durable_state_store();
    assert!(store.call("call-1936").unwrap().is_some());
    for id in ["delete-1", "delete-2"] {
        let text = send(agent, id, true, delete()).await.unwrap();
        assert!(text.contains("\"deleted\""), "{id}: {text}");
        assert!(store.call("call-1936").unwrap().is_none(), "{id}");
    }
}

/// Row 1802: the person asks their agent to delete a call, and the agent does it with its own request. Nobody else's
/// message is enough, nor the person's while the phone is locked.
#[tokio::test]
async fn row_1802_an_agent_deletes_a_call_when_the_person_asks_for_it() {
    let room = setup_room("r1802-agent-deletes");
    keep_a_call_with_words(&room).await;
    keep_another_call(&room, "call-stays", "Ben Kohl", 60_000, true).await;
    let_a_guest_in(&room).await;
    let store = room.app.lock().await.durable_state_store();
    let refused = |answer: crate::transport::runtime_tools::RuntimeToolResult, why: &str| {
        let text = answer.payload.to_string();
        assert!(!answer.ok && text.contains(why), "{why}: {text}");
        assert!(store.call("call-1936").unwrap().is_some(), "{why}");
    };
    let not_asked = "A call is deleted when the person asks for it";

    // The turn that runs is another agent's, then a guest's.
    refused(room.run_cmd("calls delete call-1936").await, not_asked);
    starts_a_turn(&room, Some(GUEST), "Delete the call with Mia.").await;
    refused(room.run_cmd("calls delete call-1936").await, not_asked);

    starts_a_turn(&room, None, "Delete the call with Mia.").await;
    let device = room.router.runtime_state().device_services_arc();
    device.set_shell_lock_for_test(true);
    refused(
        room.run_cmd("calls delete call-1936").await,
        "The phone is locked",
    );
    device.set_shell_lock_for_test(false);
    for wrong in [
        "calls delete",
        "calls delete call-1936 '{\"all\":true}'",
        "calls delete call-1936 '{}' more",
    ] {
        refused(room.run_cmd(wrong).await, "Usage: calls");
    }

    // The same answer when it was deleted before.
    for command in ["calls delete call-1936", "calls delete call-1936"] {
        let deleted = room.run_cmd(command).await;
        assert!(deleted.ok, "{:?}", deleted.payload);
        assert!(deleted.payload.to_string().contains("call-1936"));
        assert!(store.call("call-1936").unwrap().is_none());
    }
    assert!(store.call_was_deleted("call-1936").unwrap());
    let list = room.run_cmd("calls history").await.payload.to_string();
    assert!(
        !list.contains("call-1936") && list.contains("call-stays"),
        "{list}"
    );
    assert!(!room.run_cmd("calls read call-1936").await.ok);
    let unknown = room.run_cmd("calls delete call-unknown").await;
    assert!(
        !unknown.ok
            && unknown
                .payload
                .to_string()
                .contains("There is no such call"),
        "{:?}",
        unknown.payload
    );
}

/// Row 1936: an agent outside Chariox, on this machine or another, is told who can read the text; so also while the
/// phone is locked, because unlocking it would not help.
#[tokio::test]
async fn row_1936_an_agent_outside_chariox_is_told_who_can_read_the_text() {
    use crate::runtime::command::{ForwardedAgent, KernelCommand};
    let room = setup_room("r1936-outside");
    let state = room.router.runtime_state();
    let read = CallCommand::Read {
        call_id: "call-1936".into(),
        after_seq: 0,
    };
    let history = CallCommand::History {
        before_ms: None,
        limit: 5,
    };
    let from = |here: bool| {
        let request = LocalDaemonRequest::Call(CallRequest {
            command: read.clone(),
        });
        let mut command = KernelCommand::from_local_request("outside", None, None, &request);
        if here {
            command.caller = command
                .caller
                .clone()
                .with_connection_class(crate::local::KernelConnectionClass::ExternalAgent);
            command.caller.caller_id = "grant-of-a-terminal".into();
        } else {
            command.forwarded_for_agent = Some(ForwardedAgent::OutsideChariox);
        }
        command
    };
    for locked in [false, true] {
        state.device_services_arc().set_shell_lock_for_test(locked);
        for here in [true, false] {
            let texts = state.call_texts_for(&from(here));
            let refused = texts.admit(&read).unwrap_err().to_string();
            assert!(
                refused.contains("The text of a call can be read by an agent in Chariox"),
                "locked {locked}, here {here}: {refused}"
            );
            assert_eq!(texts.admit(&history).is_err(), locked, "here {here}");
        }
    }
}

/// `chariox.call.read` as the Room's agent calls it: the answer, or the refusal's words.
async fn read_tool(
    room: &PhoneSurfaceRoom,
    arguments: serde_json::Value,
) -> Result<serde_json::Value, String> {
    match room
        .router
        .dispatch_authenticated_runtime_tool_call(
            &room.auth,
            "mcp__chariox__chariox_call_read",
            arguments,
        )
        .await
    {
        Ok(result) if result.ok => Ok(result.payload),
        Ok(result) => Err(result.payload.to_string()),
        Err(error) => Err(error.to_string()),
    }
}

/// The call of `keep_a_call_with_words` again, with another id, name and start, answered or not.
async fn keep_another_call(
    room: &PhoneSurfaceRoom,
    id: &str,
    name: &str,
    later_ms: u64,
    answered: bool,
) {
    let store = room.app.lock().await.durable_state_store();
    let (mut call, lines) = store.call("call-1936").unwrap().unwrap();
    call.call_id = id.into();
    call.contact_name = Some(name.into());
    call.number = Some("+15550100177".into());
    call.started_at_ms += later_ms;
    call.answered_at_ms = answered.then_some(call.started_at_ms + 2_000);
    call.ended_at_ms = Some(call.started_at_ms + 62_000);
    call.audit.summary = None;
    store
        .save_call(&call, if name == "No Text" { &[] } else { &lines })
        .unwrap();
}

fn row_of(room: &PhoneSurfaceRoom) -> Option<serde_json::Value> {
    room.router.runtime_state().latest_kernel_row_for_test(
        &room.session_id,
        &room.agent_id,
        "call-text:",
    )
}

/// Row 1802: the person asks, the agent reads the last call that was answered, and the Room says so.
#[tokio::test]
async fn row_1802_the_agent_reads_the_last_call_when_the_person_asks_and_the_room_shows_it() {
    let room = setup_room("r1802-last");
    keep_a_call_with_words(&room).await;
    keep_another_call(&room, "call-missed", "Ben Kohl", 60_000, false).await;

    let refused = read_tool(&room, serde_json::json!({})).await.unwrap_err();
    assert!(refused.contains("the person's own question"), "{refused}");
    assert_eq!(row_of(&room), None, "a refusal leaves no row");

    let turn = starts_a_turn(&room, None, "What did Mia say?").await;
    // Some models send every argument, empty.
    let read = read_tool(
        &room,
        serde_json::json!({ "who": "", "day": " ", "call_id": null }),
    )
    .await
    .unwrap();
    assert_eq!(read["call"]["with"], "Mia Berg", "{read}");
    assert_eq!(read["said"][0]["who"], "Mia Berg", "{read}");
    assert_eq!(read["said"][0]["text"], "WORDS of the caller", "{read}");
    assert_eq!(read["summary"], "WORDS of the summary", "{read}");
    let row = row_of(&room).expect("the Room shows that the call was read");
    assert_eq!(row["tool"], "chariox.call.text", "{row}");
    assert_eq!(row["input"]["with"], "Mia Berg", "{row}");
    assert_eq!(
        row["input"]["call_started_at_ms"], 1_797_260_000_000_u64,
        "{row}"
    );
    assert!(row["id"].as_str().unwrap().ends_with(&turn), "{row}");
    assert!(!row.to_string().contains("WORDS"), "{row}");

    room.router
        .runtime_state()
        .device_services_arc()
        .set_shell_lock_for_test(true);
    let locked = read_tool(&room, serde_json::json!({})).await.unwrap_err();
    assert!(
        locked.contains("The phone is locked") && !locked.contains("Mia"),
        "{locked}"
    );
}

/// Row 1802: by name, number or day; several calls give a list without a word of them.
#[tokio::test]
async fn row_1802_the_agent_finds_a_call_by_name_number_or_day_and_asks_when_several_fit() {
    let room = setup_room("r1802-find");
    keep_a_call_with_words(&room).await;
    let day = 24 * 60 * 60 * 1000;
    keep_another_call(&room, "call-later", "Mia Kohl", 3 * day, true).await;
    keep_another_call(&room, "call-empty", "No Text", 6 * day, true).await;
    starts_a_turn(&room, None, "What did Mia say?").await;

    let several = read_tool(&room, serde_json::json!({ "who": "mia" }))
        .await
        .unwrap();
    let ids: Vec<_> = several["several_calls_fit"]
        .as_array()
        .unwrap()
        .iter()
        .map(|call| call["call_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["call-later", "call-1936"], "{several}");
    assert!(!several.to_string().contains("WORDS"), "{several}");
    assert_eq!(row_of(&room), None, "a list is not a text");

    for (arguments, id) in [
        (serde_json::json!({ "who": "Mia Berg" }), "call-1936"),
        (serde_json::json!({ "who": "555 010 0142" }), "call-1936"),
        (serde_json::json!({ "call_id": "call-later" }), "call-later"),
    ] {
        let read = read_tool(&room, arguments.clone()).await.unwrap();
        assert_eq!(read["call"]["call_id"], id, "{arguments}: {read}");
        assert!(read.to_string().contains("WORDS of the caller"), "{read}");
    }
    let started = read_tool(&room, serde_json::json!({ "call_id": "call-later" }))
        .await
        .unwrap()["call"]["started_at"]
        .as_str()
        .unwrap()
        .to_owned();
    let read = read_tool(&room, serde_json::json!({ "day": &started[..10] }))
        .await
        .unwrap();
    assert_eq!(read["call"]["call_id"], "call-later", "{read}");

    // The last call has no text: with whom, when and how long, and no row about a text.
    let before = row_of(&room);
    let read = read_tool(&room, serde_json::json!({})).await.unwrap();
    assert_eq!(read["note"], "No text was kept of this call.", "{read}");
    assert_eq!(read["call"]["length_seconds"], 60, "{read}");
    assert_eq!(row_of(&room), before);

    for arguments in [
        serde_json::json!({ "who": "Zoe" }),
        serde_json::json!({ "call_id": "call-deleted" }),
    ] {
        let missing = read_tool(&room, arguments).await.unwrap_err();
        assert!(missing.contains("There is no such call"), "{missing}");
    }
}

/// Row 1802: the row does not depend on the way the agent took, on this phone or from another machine.
#[tokio::test]
async fn row_1802_the_room_shows_a_call_read_with_a_command_or_from_another_machine() {
    let room = setup_room("r1802-row");
    keep_a_call_with_words(&room).await;
    starts_a_turn(&room, None, "What did Mia say?").await;
    assert!(room.run_cmd("calls history").await.ok);
    assert_eq!(row_of(&room), None);
    let read = room.run_cmd("calls read call-1936").await;
    assert!(read.ok, "{:?}", read.payload);
    assert_eq!(row_of(&room).unwrap()["input"]["with"], "Mia Berg");

    let run = room
        .app
        .lock()
        .await
        .providers()
        .get_run_for_agent(&room.session_id, &room.agent_id)
        .unwrap()
        .id()
        .to_owned();
    let answer = serde_json::json!({ "Call": { "result": {
        "event": "call", "next_seq": 1, "lines": [{ "text": "WORDS of the caller" }],
        "call": { "call_id": "call-there", "contact_name": "Ben Kohl", "started_at_ms": 7 },
    } } });
    let state = room.router.runtime_state();
    state.show_calls_read_there("grant-of-a-terminal", "kernel-phone", &answer);
    assert_eq!(row_of(&room).unwrap()["input"]["with"], "Mia Berg");
    assert!(row_of(&room).unwrap()["input"].get("kernel_id").is_none());
    state.show_calls_read_there(&format!("reach:{run}"), "kernel-phone", &answer);
    let row = row_of(&room).unwrap();
    assert_eq!(row["input"]["with"], "Ben Kohl", "{row}");
    assert_eq!(row["input"]["kernel_id"], "kernel-phone", "{row}");
    assert!(!row.to_string().contains("WORDS"), "{row}");
}
