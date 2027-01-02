//! Row 3317: a request made for a guest stays inside the guest's Room. While a guest's words are in
//! an agent's turn, what the agent asks of its kernel is what that guest may do in that Room; the
//! owner's own turns keep every right.
use super::*;
use serde_json::json;

const GUEST: &str = "guest-user";
const REFUSED: &str = "this turn carries a guest's words; it reaches only this Room";

/// The owner's kernel: one Room shared with a guest, whose agent `shared` works there, and a Room
/// of the owner alone with the agent `neighbour`.
struct Shared {
    k: Kernel,
    private: String,
    neighbour: String,
    shared: String,
    files: tempfile::TempDir,
}

async fn shared(test: &str) -> Shared {
    shared_with(test, crate::session::CollaborationLevel::Full).await
}

async fn shared_with(test: &str, level: crate::session::CollaborationLevel) -> Shared {
    let k = kernel(test, AgentPermissionLevel::Yolo, true);
    let (private, neighbour, shared) = {
        let mut app = k.app.lock().await;
        let private = create_room(&mut app, &format!("{test}-private"), Some(OWNER));
        let yolo = AgentPermissionLevel::Yolo;
        let neighbour = owned_agent(&mut app, &private, "neighbour", OWNER, yolo);
        let shared = owned_agent(&mut app, &k.room, "shared", OWNER, yolo);
        let mut room = app.sessions().get_session(&k.room).unwrap();
        room.add_member(GUEST, Some(OWNER.into()), level);
        assert_eq!(room.collaboration_level_for_user(GUEST), Some(level));
        app.sessions_mut().restore_session(room.clone());
        app.session_state_projection_store().update(room);
        (private, neighbour.id().to_string(), shared.id().to_string())
    };
    Shared {
        k,
        private,
        neighbour,
        shared,
        files: tempfile::tempdir().unwrap(),
    }
}

impl Shared {
    /// A turn of `agent` that `user` starts; its tool token. The turn before it ends first.
    async fn turn(&self, agent: &str, user: &str) -> String {
        self.ends(agent).await;
        guest_turn(&mut *self.k.app.lock().await, &self.k.room, agent, user).0
    }

    async fn ends(&self, agent: &str) {
        let mut app = self.k.app.lock().await;
        let room = app.sessions().get_session(&self.k.room).unwrap();
        if room.active_prompt_for_agent(agent).is_some() {
            app.prompt_owner_complete_active_prompt_only(&self.k.room, agent)
                .expect("the turn ends");
        }
    }

    /// The due triggers fire: the token of the turn that one of them starts for the agent.
    async fn woken(&self, agent: &str) -> String {
        let runtime = &self.k.router.runtime_state;
        runtime.dispatch_due_agent_triggers(crate::session::unix_epoch_ms() + 7_200_000);
        tokio::time::timeout(
            std::time::Duration::from_secs(20),
            runtime.trigger_firings_settled(),
        )
        .await
        .expect("the trigger fires");
        self.started(agent).await
    }

    /// The token of the turn that a firing starts for the agent.
    async fn started(&self, agent: &str) -> String {
        self.started_with(agent, "go on").await
    }

    /// The same for a turn that begins with these words.
    async fn started_with(&self, agent: &str, words: &str) -> String {
        let runtime = &self.k.router.runtime_state;
        let mut started = None;
        for _ in 0..200 {
            let prompts = &runtime.owned.prompt_state_owner;
            started = prompts
                .active_prompt_if_tracked(&self.k.room, agent)
                .flatten();
            if started.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let turn = started.unwrap_or_else(|| {
            let room = runtime.owned.session_store.get_session(&self.k.room);
            let room = room.unwrap();
            panic!(
                "the trigger starts a turn: {:?}\n{:?}\n{:?}",
                room.agent_triggers(),
                runtime.owned.prompt_state_owner.state_parts(&room, agent),
                runtime.owned.provider_store.list_runs(),
            )
        });
        assert!(turn.prompt().contains(words), "its own words: {turn:?}");
        // The firing goes to the run that is there, or starts one.
        let app = self.k.app.lock().await;
        let run = (app.providers())
            .get_run_for_agent(&self.k.room, agent)
            .expect("its provider runs");
        run.runtime_mcp_auth_token().expect("auth").to_string()
    }

    async fn asks(
        &self,
        token: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        match self
            .k
            .router
            .dispatch_authenticated_runtime_tool_call(token, "chariox_kernel_request", arguments)
            .await
        {
            Ok(result) if result.ok => Ok(result.payload),
            Ok(result) => Err(result.payload.to_string()),
            Err(error) => Err(error.to_string()),
        }
    }

    async fn request(
        &self,
        token: &str,
        request: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.asks(token, json!({ "request": request })).await
    }

    /// The same request from the person's own window.
    async fn window(
        &self,
        user: &str,
        request: serde_json::Value,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let request = serde_json::from_value(request).unwrap();
        let source = crate::runtime::command::KernelCommandSource::DaemonBackground;
        let caller = crate::runtime::command::KernelCaller {
            user_id: Some(user.into()),
            ..crate::runtime::command::KernelCaller::for_source(&source)
        };
        let id = format!("window-{}", uuid::Uuid::new_v4());
        let command =
            KernelCommand::from_local_request_with_caller(id, source, caller, None, None, &request);
        self.k.router.dispatch(command, request).await
    }

    fn wakes(&self, room: &str, agent: &str) -> serde_json::Value {
        json!({ "CreateAgentTrigger": {
            "session_id": room, "agent_id": agent, "prompt": "go on",
            "source": { "kind": "schedule", "trigger": { "kind": "interval", "every_seconds": 3600 }, "repeat": "once" },
        } })
    }

    fn file(&self, name: &str) -> serde_json::Value {
        use sha2::Digest as _;
        let path = self.files.path().join(name);
        json!({ "WriteKernelFile": {
            "upload_id": uuid::Uuid::new_v4(), "path": path, "offset": 0, "total_size": 5,
            "data_base64": "aGVsbG8=", "overwrite": true, "sha256": format!("{:x}", sha2::Sha256::digest(b"hello")),
        } })
    }

    /// What reaches beyond the shared Room, each with a name; the last one deletes the private Room.
    fn beyond(&self) -> Vec<(&'static str, serde_json::Value)> {
        let (room, agent) = (&self.private, &self.neighbour);
        vec![
            ("an agent of another Room wakes", self.wakes(room, agent)),
            ("a file of the machine", self.file("written")),
            (
                "a command in another Room",
                json!({ "RunCommand": {
                "target": { "kind": "room_workspace", "session_id": room },
                "operation": { "operation": "exec_open", "command": ["/bin/sh", "-c", format!("echo ran > {}", self.files.path().join("ran").display())] },
            } }),
            ),
            (
                "a tool of the machine",
                json!({ "InstallMcpServer": { "workspace_id": null, "config": {
                "name": "row3317", "enabled": true, "required": false,
                "transport": { "type": "stdio", "command": "/bin/true", "args": [] },
            } } }),
            ),
            (
                "another Room's words",
                json!({ "GetSessionState": { "session_id": room } }),
            ),
            (
                "a seat in another Room",
                json!({ "AttachToSession": {
                "session_id": room, "client_id": "from-elsewhere", "capability_level": "FullTerminal",
            } }),
            ),
            ("the list of all Rooms", json!({ "ListSessions": null })),
            (
                "the end of another Room",
                json!({ "DeleteSession": { "session_ref": room, "workspace_id": null } }),
            ),
        ]
    }

    /// The answer of one of the agent's other tools, a refusal too.
    async fn tool(&self, token: &str, name: &str, arguments: serde_json::Value) -> String {
        match self
            .k
            .router
            .dispatch_authenticated_runtime_tool_call(token, name, arguments)
            .await
        {
            Ok(result) => result.payload.to_string(),
            Err(error) => error.to_string(),
        }
    }

    /// Whether the agent with this token has the owner's rights in its turn.
    async fn acts_for_the_owner(&self, token: &str) -> bool {
        let read = json!({ "GetSessionState": { "session_id": self.private } });
        match self.request(token, read).await {
            Ok(_) => true,
            Err(refused) => {
                assert!(refused.contains(REFUSED), "{refused}");
                false
            }
        }
    }

    async fn nothing_happened(&self) {
        let app = self.k.app.lock().await;
        let private = app.sessions().get_session(&self.private).unwrap();
        assert!(private.agent_triggers().is_empty(), "no trigger there");
        assert_eq!(
            std::fs::read_dir(self.files.path()).unwrap().count(),
            0,
            "no file written, no command run"
        );
    }
}

#[test]
fn row_3317_a_guests_turn_reaches_only_its_room_and_the_owners_turn_everything() {
    run_peer_test("guest-turn-reach", || async {
        let world = shared("guest-turn-reach").await;
        let token = world.turn(&world.shared, GUEST).await;
        for (what, request) in world.beyond() {
            let refused = world
                .request(&token, request)
                .await
                .expect_err(&format!("{what}: refused in a guest's turn"));
            assert!(refused.contains(REFUSED), "{what}: {refused}");
        }
        world.nothing_happened().await;
        // The Room itself stays open to it, as it is to the guest.
        let room = &world.k.room;
        for request in [
            json!({ "GetSessionState": { "session_id": room } }),
            json!({ "ListAgents": { "session_id": room } }),
            world.wakes(room, &world.shared),
        ] {
            world
                .request(&token, request.clone())
                .await
                .unwrap_or_else(|refused| panic!("{request}: {refused}"));
        }

        // The same agent, the same requests: the owner's next turn has all rights again.
        let token = world.turn(&world.shared, OWNER).await;
        for (what, request) in world.beyond() {
            world
                .request(&token, request)
                .await
                .unwrap_or_else(|refused| panic!("{what}: the owner's turn: {refused}"));
        }
        assert!(world.files.path().join("written").exists());
    });
}

/// The guest writes in the owner's own Room only: another guest, who is no member, gets nothing by
/// being named, and a Room member is held to the Room by its id as well as by its name.
#[test]
fn row_3317_another_room_is_refused_by_name_too_and_no_other_kernel_is_reached() {
    run_peer_test("guest-turn-names", || async {
        let world = shared("guest-turn-names").await;
        let other = kernel("guest-turn-names-b", AgentPermissionLevel::Yolo, true);
        link(&other);
        let token = world.turn(&world.shared, GUEST).await;
        for reference in ["guest-turn-names-private", world.private.as_str()] {
            let refused = world
                .request(
                    &token,
                    json!({ "ResolveSession": { "session_ref": reference, "workspace_id": null } }),
                )
                .await
                .expect_err("another Room by its name");
            assert!(refused.contains(REFUSED), "{refused}");
        }
        for target in [
            json!(other.name),
            json!("no-such-kernel"),
            json!({ "all": true }),
        ] {
            let refused = world
                .asks(
                    &token,
                    json!({ "request": { "GetDaemonHealth": null }, "kernel": target }),
                )
                .await
                .expect_err("another kernel");
            assert!(
                refused.contains(REFUSED) || refused.contains("kernel"),
                "{refused}"
            );
        }
        unlink(&[&other]);
    });
}

/// A guest's words travel: to the agent that is told, to the agent that is started, to the turn that
/// wakes later. Each of them is the guest's too, and each agent's next turn for the owner is not.
#[test]
fn row_3317_what_a_guests_turn_makes_stays_the_guests() {
    run_peer_test("guest-turn-spreads", || async {
        let world = shared("guest-turn-spreads").await;
        let k = &world.k;
        // The owner's own agent `worker` runs a turn of the owner.
        assert!(world.acts_for_the_owner(&k.token).await);
        let (token, prompt) = guest_turn(&mut *k.app.lock().await, &k.room, &world.shared, GUEST);
        // An agent the owner's agent started before keeps its own turn.
        assert!(world.acts_for_the_owner(&k.token).await);

        // A child of the guest's turn.
        let child = {
            let mut app = k.app.lock().await;
            let child = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(&k.room, "dev-stub")
                        .with_alias("child")
                        .with_owner_user_id(OWNER)
                        .with_parent_agent_id(&world.shared),
                )
                .expect("the sub-agent starts");
            running_turn(&mut app, &k.room, child.id()).0
        };
        assert!(!world.acts_for_the_owner(&child).await, "the child");

        // A message into the owner's running turn.
        k.send_as(
            &token,
            &prompt,
            json!({ "agent": "worker", "message": "please look", "urgent": true }),
        )
        .await
        .expect("a guest's agent writes to an agent of its Room");
        assert!(
            !world.acts_for_the_owner(&k.token).await,
            "the turn the guest's message joined"
        );

        // The owner's next turn of the same agent.
        let token = world.turn(k.agent.id(), OWNER).await;
        assert!(world.acts_for_the_owner(&token).await);
    });
}

/// What a guest's turn leaves running, such as a shell in the background, asks for the guest until the agent's next turn.
#[test]
fn row_3317_what_a_guests_turn_leaves_running_stays_the_guests() {
    run_peer_test("guest-turn-left", || async {
        let world = shared("guest-turn-left").await;
        for (user, owners) in [(OWNER, true), (GUEST, false), (OWNER, true)] {
            let token = world.turn(&world.shared, user).await;
            assert_eq!(world.acts_for_the_owner(&token).await, owners, "{user}");
            world.ends(&world.shared).await;
            assert_eq!(
                world.acts_for_the_owner(&token).await,
                owners,
                "{user}, after the turn"
            );
            // The Room is read again from its record, as after each change of it.
            let app = world.k.app.lock().await;
            let room = app.sessions().get_session(&world.k.room).unwrap();
            app.sessions_mut().restore_session(room);
            drop(app);
            assert_eq!(world.acts_for_the_owner(&token).await, owners, "{user}");
        }
    });
}

/// A trigger goes on with the rights of whoever made it, however the kernel has started since.
#[test]
fn row_3317_a_trigger_keeps_the_rights_of_its_maker() {
    run_peer_test("guest-turn-triggers", || async {
        let whose = [(OWNER, true), (GUEST, false)];
        let cases = whose.iter().flat_map(|who| [(*who, false), (*who, true)]);
        for ((user, owners), by_command) in cases {
            let name = format!("guest-turn-triggers-{owners}-{by_command}");
            let world = shared(&name).await;
            let k = &world.k;
            let token = world.turn(&world.shared, user).await;
            if by_command {
                let command = "trigger add schedule --every 60m --prompt 'go on'";
                let run = json!({ "command": command });
                let answer = world.tool(&token, "chariox.room.run_command", run).await;
                assert!(!answer.contains(REFUSED), "{answer}");
            } else {
                let wakes = world.wakes(&k.room, &world.shared);
                world.request(&token, wakes).await.expect("a trigger here");
            }
            if owners {
                // A guest's turn after it changes nothing of the owner's trigger.
                world.turn(&world.shared, GUEST).await;
            } else {
                world.turn(&world.shared, OWNER).await;
            }
            world.ends(&world.shared).await;
            let token = world.woken(&world.shared).await;
            assert_eq!(world.acts_for_the_owner(&token).await, owners, "{user}");
        }
    });
}

/// The owner's own trigger, fired by a request: who sends the request writes in the turn it starts.
#[test]
fn row_3317_whoever_fires_a_trigger_writes_in_its_turn() {
    run_peer_test("guest-turn-fired", || async {
        for (user, owners) in [(OWNER, true), (GUEST, false)] {
            let world = shared(&format!("guest-turn-fired-{owners}")).await;
            // Its provider runs since a turn of the other one.
            let other = if owners { GUEST } else { OWNER };
            world.turn(&world.shared, other).await;
            world.ends(&world.shared).await;
            let runtime = &world.k.router.runtime_state;
            let trigger = (runtime.owned.session_store.write())
                .create_agent_http_trigger(
                    &world.k.room,
                    &world.shared,
                    OWNER,
                    std::num::NonZeroU16::new(32123).unwrap(),
                    crate::session::AgentHttpOptions::from_request(Default::default()).unwrap(),
                    crate::session::AgentTriggerBusyPolicy::Queue,
                    Some("go on".into()),
                )
                .unwrap();
            let request = crate::local::InvokeAgentTriggerRequest {
                session_id: world.k.room.clone(),
                trigger_id: trigger.id().into(),
                input: json!({ "prompt": "now" }),
                http: None,
                visitor: None,
            };
            let answer = runtime.invoke_agent_trigger(request, user).await.unwrap();
            assert!(format!("{answer:?}").contains("Accepted"), "{answer:?}");
            let token = world.started(&world.shared).await;
            assert_eq!(world.acts_for_the_owner(&token).await, owners, "{user}");
        }
    });
}

/// The owner's workflow with words of a guest in it: a run gives them to the agent, so it is the guest's too until the
/// owner writes them anew.
#[test]
fn row_3317_words_that_a_guest_wrote_into_a_workflow_stay_theirs() {
    use crate::local::{LocalDaemonRequest as Request, LocalDaemonResponse as Response};
    run_peer_test("guest-turn-workflow", || async {
        for (writers, owners) in [
            (vec![OWNER], true),
            (vec![OWNER, GUEST], false),
            (vec![OWNER, GUEST, OWNER], true),
        ] {
            let world = shared(&format!("guest-turn-workflow-{}", writers.len())).await;
            let room = world.k.room.clone();
            let runtime = &world.k.router.runtime_state;
            let ask = |user: &str, request: serde_json::Value| {
                let request: Request = serde_json::from_value(request).unwrap();
                let asked = runtime.execute_workflow_request(request, user.into(), None);
                async move { asked.await.0.unwrap_or_else(|error| panic!("{error}")) }
            };
            let made = json!({ "CreateWorkflow": { "session_id": room, "alias": "nightly" } });
            let Response::WorkflowCreated { workflow, .. } = ask(OWNER, made).await else {
                panic!("a workflow")
            };
            let workflow = workflow.id().to_owned();
            let node = json!({ "AddWorkflowNode": {
                "session_id": room, "workflow_ref": workflow, "agent_id": world.shared,
            } });
            let Response::WorkflowNodeAdded { node, .. } = ask(OWNER, node).await else {
                panic!("a node")
            };
            let endpoint = json!({ "CreateWorkflowEndpoint": {
                "session_id": room, "workflow_ref": workflow, "entry_node_id": node.id(), "alias": "start",
            } });
            ask(OWNER, endpoint).await;
            for (turn, writer) in writers.iter().enumerate() {
                let words = json!({ "UpdateWorkflowNodeInstructions": {
                    "session_id": room, "workflow_ref": workflow, "node_id": node.id(),
                    "instructions": format!("go on, words {turn}"),
                } });
                ask(writer, words).await;
            }
            let start = json!({ "InvokeWorkflowEndpoint": {
                "session_id": room, "workflow_ref": workflow, "endpoint_ref": "start", "prompt": "begin",
            } });
            ask(OWNER, start).await;
            let token = world.started_with(&world.shared, "begin").await;
            assert_eq!(
                world.acts_for_the_owner(&token).await,
                owners,
                "{writers:?}"
            );
        }
    });
}

/// The other ways to the owner's things: the commands of the Room tool and the tools of the machine.
#[test]
fn row_3317_the_other_tools_keep_to_the_same_rule() {
    run_peer_test("guest-turn-tools", || async {
        let world = shared("guest-turn-tools").await;
        let commands = [
            "machines list_processes".to_owned(),
            "files sync_list".to_owned(),
            "camera status".to_owned(),
            "room create --name row-3317".to_owned(),
            format!("room delete {}", world.private),
            format!("agent deadline get neighbour --room {}", world.private),
        ];
        let tools = [
            (
                "chariox.kernel_browser",
                json!({ "command": { "op": "state" } }),
            ),
            ("chariox.load_kernel_browser", json!({})),
            ("chariox.machines.limits", json!({})),
            ("chariox.files.list", json!({ "path": "/" })),
            ("chariox.vault.use_env", json!({})),
            ("chariox.cloud_account", json!({ "action": "status" })),
            ("chariox.kernels.restart", json!({})),
            ("chariox_register_mcp", json!({})),
        ];
        for (user, owners) in [(GUEST, false), (OWNER, true)] {
            let token = world.turn(&world.shared, user).await;
            let mut wrong = Vec::new();
            for command in &commands {
                let run = json!({ "command": command });
                let answer = world.tool(&token, "chariox.room.run_command", run).await;
                let refused = [
                    REFUSED,
                    "only the kernel owner's agents",
                    "outside the caller room",
                    "a guest of this room reaches only",
                ]
                .iter()
                .any(|words| answer.contains(words));
                if refused == owners {
                    wrong.push(format!("{command}: {answer}"));
                }
            }
            for (name, arguments) in &tools {
                if name.ends_with("restart") && owners {
                    continue;
                }
                let answer = world.tool(&token, name, arguments.clone()).await;
                if answer.contains(REFUSED) == owners {
                    wrong.push(format!("{name}: {answer}"));
                }
            }
            assert!(wrong.is_empty(), "{user}:\n{}", wrong.join("\n"));
        }
        // In its own Room the guest's agent goes on working.
        let token = world.turn(&world.shared, GUEST).await;
        for command in ["agent list", "trigger list", "slice list"] {
            let run = json!({ "command": command });
            let answer = world.tool(&token, "chariox.room.run_command", run).await;
            assert!(!answer.contains(REFUSED), "{command}: {answer}");
        }
    });
}

/// What a turn may attach to an agent, by every way a turn has: nothing on a guest's word, and all of it for the owner.
/// What the owner attached stays there and is used in a guest's turn too.
async fn attaches_on_the_owners_word_alone(test: &str, room_command: bool) {
    let world = shared(test).await;
    let runtime = &world.k.router.runtime_state;
    let owned = &runtime.owned;
    crate::durable_state::app_state::fixture_inbox_installation(&owned.durable_state_store, OWNER);
    let attached = || {
        let agent = owned.agent_store.get_agent(&world.shared).unwrap();
        agent.extension_grants().to_vec()
    };
    let app = json!({ "kind": "app", "name": "installed" });
    let ways = if room_command {
        ["shared", world.shared.as_str()]
            .map(|agent| json!({ "command": format!("extension grant app {agent} installed") }))
            .to_vec()
    } else {
        vec![
            app.clone(),
            json!({ "kind": "mcp", "name": "row3317" }),
            json!({ "kind": "script", "name": "row3317", "environment": "row3317" }),
            json!({ "kind": "connector", "name": "row3317" }),
            json!({ "kind": "connector", "name": "row3317", "credential": "row3317" }),
        ]
    };
    let tool = if room_command {
        "chariox.room.run_command"
    } else {
        "chariox.request_extension"
    };
    let nothing = attached();
    for (user, owners) in [(GUEST, false), (OWNER, true)] {
        let token = world.turn(&world.shared, user).await;
        let mut wrong = Vec::new();
        for arguments in &ways {
            let answer = world.tool(&token, tool, arguments.clone()).await;
            if answer.contains(REFUSED) == owners {
                wrong.push(format!("{arguments}: {answer}"));
            }
        }
        assert!(wrong.is_empty(), "{user}:\n{}", wrong.join("\n"));
        assert_eq!(attached() != nothing, owners, "{user}: {:?}", attached());
    }
    // The guest writes again: the App that the owner attached is still there, and asking for it changes nothing.
    let owners = attached();
    let token = world.turn(&world.shared, GUEST).await;
    let answer = world.tool(&token, "chariox.request_extension", app).await;
    assert!(answer.contains("already_bound"), "{answer}");
    assert_eq!(attached(), owners);
    let agent = owned.agent_store.get_agent(&world.shared).unwrap();
    assert!(runtime.agent_can_use_app(&agent, "installed"));
}

#[test]
fn row_3317_a_guests_turn_attaches_nothing_by_the_agents_tool() {
    run_peer_test("guest-turn-attach-tool", || {
        attaches_on_the_owners_word_alone("guest-turn-attach-tool", false)
    });
}

#[test]
fn row_3317_a_guests_turn_attaches_nothing_by_a_room_command() {
    run_peer_test("guest-turn-attach-command", || {
        attaches_on_the_owners_word_alone("guest-turn-attach-command", true)
    });
}

/// Workflow code attaches what its nodes name only when the owner of the kernel sends it from their own window: an agent
/// attaches nothing that way in anybody's turn, and a guest's own window hears the same as the guest's turn.
#[test]
fn row_3317_workflow_code_attaches_on_the_owners_word_alone() {
    crate::test_support::isolated_env_test!();
    let connectors = crate::connector::CharioxConnectorRegistry::user_root().unwrap();
    std::fs::create_dir_all(&connectors).unwrap();
    let connector = "kind: connector\nname: row3317\ndescription: Row 3317\nadapter: missing-adapter\noperations:\n  - name: lookup\n    description: Lookup\n    safety: read\n    input_schema:\n      type: object\n    config: {}\n";
    std::fs::write(connectors.join("row3317.yaml"), connector).unwrap();
    crate::credential::CharioxCredentialRegistry::user()
        .unwrap()
        .upsert(crate::config::UserCredentialConfig {
            id: "row3317".into(),
            description: None,
            source: crate::config::UserCredentialSourceConfig::Env {
                name: "ROW_3317".into(),
            },
            allowed_hosts: vec!["row3317.test".into()],
            allowed_uses: vec![crate::config::UserCredentialUse::Browser],
            injection: crate::config::UserCredentialInjectionConfig::Browser,
            metadata: None,
        })
        .unwrap();
    run_peer_test("guest-turn-workflow-code", || async {
        let world = shared("guest-turn-workflow-code").await;
        let owned = &world.k.router.runtime_state.owned;
        let room = world.k.room.as_str();
        let code = |run: bool, existing: bool, attaches: bool| {
            let agent = if existing {
                format!("workflow.existingAgent('{}')", world.k.agent.id())
            } else {
                "workflow.newAgent({alias:'made',provider:'dev-stub',model:'default'})".into()
            };
            let extensions = if attaches {
                "[{kind:'connector',name:'row3317',credential:'row3317'}]"
            } else {
                "[]"
            };
            let source = format!("workflow.define({{alias:'row3317'}});const node=workflow.node({{handle:'self',agent:{agent},canCompleteWorkflowRun:true,extensions:{extensions}}});workflow.endpoint(node,{{handle:'entry',alias:'entry'}});");
            let mut request = json!({ "session_id": room, "node_path": "node", "source": source });
            if run {
                request["endpoint"] = "entry".into();
                request["prompt"] = "go on".into();
                json!({ "RunWorkflowCode": request })
            } else {
                json!({ "ApplyWorkflowCode": request })
            }
        };
        // What the agents of the Room hold, and how many agents and workflows there are.
        let attached = || {
            let agents = owned.agent_store.get_session_agents(room);
            let holds = agents.iter().filter(|agent| {
                let mut grants = agent.extension_grants().iter();
                grants.any(|grant| grant.credential.as_deref() == Some("row3317"))
            });
            let workflows = owned.session_store.get_session(room).unwrap();
            (holds.count(), agents.len(), workflows.workflows().len())
        };
        let before = attached();
        assert_eq!(before.0, 0);
        let mut wrong = Vec::new();
        for (run, existing) in [(false, true), (false, false), (true, true), (true, false)] {
            let request = code(run, existing, true);
            for (who, turn) in [(GUEST, true), (GUEST, false), (OWNER, true)] {
                let had = attached();
                let heard = if turn {
                    let token = world.turn(&world.shared, who).await;
                    world.request(&token, request.clone()).await.map(drop)
                } else {
                    let answer = world.window(who, request.clone()).await;
                    answer.map(drop).map_err(|error| error.to_string())
                };
                let why: &[&str] = if who == GUEST {
                    &["only the owner of this kernel attaches extensions"]
                } else {
                    // An agent hears it from the check of the code or from the check before it is applied.
                    &[
                        "cannot provision capability grants",
                        "unauthorized_extension_provisioning",
                    ]
                };
                let refused = heard
                    .as_ref()
                    .is_err_and(|error| why.iter().any(|why| error.contains(why)));
                if !refused || attached() != had {
                    wrong.push(format!(
                        "{who}, turn {turn}, run {run}, existing {existing}: {heard:?}, {had:?} -> {:?}",
                        attached()
                    ));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        assert_eq!(attached(), before);
        // Without an extension the guest's workflow is made as before, in the turn and from the window.
        let token = world.turn(&world.shared, GUEST).await;
        let made = world.request(&token, code(false, false, false)).await;
        made.expect("the guest's turn makes a workflow of the Room");
        let made = world.window(GUEST, code(false, false, false)).await;
        made.expect("the guest's window makes one too");
        assert_eq!(attached(), (0, before.1 + 2, before.2 + 2));
        // The owner's own window attaches, to a new agent and to one that is there.
        for (run, existing, holds) in [(false, false, 1), (true, false, 2), (false, true, 3)] {
            let made = world.window(OWNER, code(run, existing, true)).await;
            made.unwrap_or_else(|error| panic!("run {run}, existing {existing}: {error}"));
            assert_eq!(attached().0, holds, "run {run}, existing {existing}");
        }
        let made = world.window(OWNER, code(true, true, true)).await;
        made.expect("and runs it with the agent that is there");
    });
}

/// A member whom the Room does not show the traces of its agents sees no more of them through an agent they write to.
#[test]
fn row_3317_an_agent_reads_in_the_room_what_the_guest_may_see() {
    use crate::session::CollaborationLevel::{Full, Private, Transparent};
    run_peer_test("guest-turn-reads", || async {
        for (level, user, sees) in [
            (Private, GUEST, false),
            (Transparent, GUEST, true),
            (Full, GUEST, true),
            (Private, OWNER, true),
        ] {
            let world = shared_with(&format!("guest-turn-reads-{level:?}-{user}"), level).await;
            let other = world.k.agent.id().to_owned();
            let token = world.turn(&world.shared, user).await;
            let peek = json!({ "agent": other });
            let peek = world.tool(&token, "chariox.peek_agent", peek).await;
            let hidden = peek.contains("the room does not show its trace to you");
            assert_eq!(hidden, !sees, "{level:?}, {user}: {peek}");
            let overview = world.tool(&token, "chariox.room.overview", json!({})).await;
            assert_eq!(
                overview.contains(&other),
                sees,
                "{level:?}, {user}: {overview}"
            );
            let words = json!({ "query": "parser" });
            let found = world.tool(&token, "chariox.history.search", words).await;
            let hidden = found.contains("the room does not show its agents' history");
            assert_eq!(hidden, !sees, "{level:?}, {user}: {found}");
        }
    });
}

/// Where a new agent of the Room runs is the guest's choice as it is in their own window: both ask the same places and
/// hear the same. A machine set up for it, or an agent in another kernel's Room, is beyond the Room.
#[test]
fn row_3317_a_new_agent_of_the_room_is_placed_as_by_the_guests_own_window() {
    run_peer_test("guest-turn-placement", || async {
        let world = shared("guest-turn-placement").await;
        let room = world.k.room.clone();
        let agents = || world.k.router.runtime_state.session_agents(&room).len();
        let before = agents();
        for (field, option, place, reason) in [
            (
                "kernel_ref",
                "--kernel",
                "no-such-kernel",
                "no visible kernel is accepting",
            ),
            ("slice_ref", "--slice", "no-such-slice", "unknown slice"),
        ] {
            let mut spawn = json!({ "session_id": room, "provider": "dev-stub" });
            spawn[field] = place.into();
            let spawn = json!({ "SpawnAgent": spawn });
            let window = world.window(GUEST, spawn).await;
            let window = window.expect_err("no such place").to_string();
            let token = world.turn(&world.shared, GUEST).await;
            let run =
                json!({ "command": format!("agent spawn --provider dev-stub {option} {place}") });
            let turn = world.tool(&token, "chariox.room.run_command", run).await;
            for heard in [&window, &turn] {
                assert!(heard.contains(reason), "{option}: {heard}");
                assert!(!heard.contains(REFUSED), "{option}: {heard}");
            }
        }
        let token = world.turn(&world.shared, GUEST).await;
        let other = format!(
            "agent spawn --room {} --kernel no-such-kernel",
            world.private
        );
        for command in ["agent spawn --slice new", other.as_str()] {
            let run = json!({ "command": command });
            let answer = world.tool(&token, "chariox.room.run_command", run).await;
            assert!(!answer.contains("spawned"), "{command}: {answer}");
        }
        assert_eq!(agents(), before, "no agent was made");
        let slices = &world.k.router.runtime_state.owned.slice_store;
        assert!(slices.list().is_empty(), "no slice was made");
    });
}

/// The kernel starts again: a trigger still wakes its agent with the rights of whoever made it, and the
/// owner's next turn has every right.
#[test]
fn row_3317_the_owners_rights_and_the_marks_survive_a_restart() {
    run_peer_test("guest-turn-restart", || async {
        for (user, owners) in [(OWNER, true), (GUEST, false)] {
            let mut world = shared(&format!("guest-turn-restart-{owners}")).await;
            let token = world.turn(&world.shared, user).await;
            let wakes = world.wakes(&world.k.room, &world.shared);
            world.request(&token, wakes).await.expect("a trigger here");
            world.turn(&world.shared, GUEST).await;
            world.ends(&world.shared).await;
            world.k = super::follow::offline::restarted(world.k).await;
            {
                // A test kernel counts its prompts from one again; a real one keeps its count.
                let app = world.k.app.lock().await;
                for _ in 0..20 {
                    app.sessions().next_prompt_id();
                }
            }
            let token = world.turn(&world.shared, OWNER).await;
            assert!(
                world.acts_for_the_owner(&token).await,
                "the owner's next turn"
            );
            world.ends(&world.shared).await;
            let token = world.woken(&world.shared).await;
            assert_eq!(world.acts_for_the_owner(&token).await, owners, "{user}");
        }
    });
}

/// A firing whose delivery was never confirmed can be sent again: it then carries the words of whoever it came from.
#[test]
fn row_3317_a_firing_sent_again_stays_whose_it_was() {
    use crate::session::{TriggerDelivery, TurnGuest};
    run_peer_test("guest-turn-resend", || async {
        for (guest, owners) in [(None, true), (Some(GUEST), false)] {
            let world = shared(&format!("guest-turn-resend-{owners}")).await;
            let room = &world.k.room;
            let token = world.turn(&world.shared, OWNER).await;
            let wakes = world.wakes(room, &world.shared);
            world.request(&token, wakes).await.expect("a trigger here");
            world.ends(&world.shared).await;
            let runtime = &world.k.router.runtime_state;
            let trigger = {
                let room = runtime.owned.session_store.get_session(room).unwrap();
                room.agent_triggers()[0].id().to_owned()
            };
            let now = crate::session::unix_epoch_ms();
            let firing = TriggerDelivery::not_confirmed(
                "first-firing",
                &trigger,
                &world.shared,
                crate::session::PromptOrigin::Schedule,
                "go on",
                crate::session::AgentTriggerBusyPolicy::Queue,
                now,
            )
            .with_guest(guest.map(TurnGuest::named));
            (runtime.owned.session_store.write())
                .settle_steered_firing(room, Some(&trigger), now, Some(firing))
                .unwrap();
            let again = crate::local::ResendTriggerDeliveryRequest {
                session_id: room.clone(),
                prompt_id: "first-firing".into(),
                visitor: None,
            };
            runtime
                .resend_trigger_delivery(again, OWNER)
                .await
                .expect("sent again");
            let token = world.started(&world.shared).await;
            assert_eq!(world.acts_for_the_owner(&token).await, owners, "{guest:?}");
        }
    });
}
