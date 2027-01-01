//! MP-08 / MP-09 / MP-10 / MP-11: the enrolled owner's terminal controls the tasks and goals of
//! its room made before enrollment under `local`; anyone else's terminal still cannot.
use super::*;

struct Room {
    harness: crate::local::test_support::LocalRouterTestHarness,
    state: KernelRuntimeState,
    session_id: String,
    agent_id: String,
    attachment_id: String,
}

fn enrolled_owner_room(label: &str) -> Room {
    enrolled_owner_room_of(crate::config::DaemonConfig::for_tests(), label)
}

fn enrolled_owner_room_of(config: crate::config::DaemonConfig, label: &str) -> Room {
    enrolled_owner_room_owned_by(config, label, crate::session::DEFAULT_LOCAL_USER_ID)
}

/// A room on an enrolled kernel, owned by `owner`: `local` when it was made before enrollment.
fn enrolled_owner_room_owned_by(
    mut config: crate::config::DaemonConfig,
    label: &str,
    owner: &str,
) -> Room {
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: "kernel-owner".into(),
        realm_id: "test-realm".into(),
        ..Default::default()
    });
    let harness = crate::local::test_support::LocalRouterTestHarness::with_config(config);
    let request = harness
        .fixture_session_request(label)
        .with_owner_user_id(owner);
    let (session, agent) = harness.with_app_mut(|app| {
        crate::app::KernelSessionService::new(app)
            .create_session(request)
            .unwrap()
    });
    let state = harness.runtime_state();
    let attachment = state
        .owned
        .attachment_store
        .attach(
            &mut state.owned.session_store.write(),
            crate::attachment::AttachRequest::for_user(
                session.id(),
                "owner-terminal",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
                owner,
            ),
        )
        .unwrap();
    assert_eq!(attachment.owner_user_id(), owner);
    Room {
        session_id: session.id().into(),
        agent_id: agent.id().into(),
        attachment_id: attachment.id().into(),
        state,
        harness,
    }
}

#[test]
fn the_enrolled_owner_terminal_cancels_a_task_of_a_room_made_before_enrollment() {
    let room = enrolled_owner_room("enrolled-owner-cancel");
    let refused = |user: &str| {
        let request = crate::local::CancelAgentTaskRequest {
            session_id: room.session_id.clone(),
            attachment_id: room.attachment_id.clone(),
            task_id: "missing-task".into(),
            revision: 1,
        };
        let mut command = crate::runtime::command::KernelCommand::from_local_request(
            "enrolled-owner-cancel",
            None,
            None,
            &LocalDaemonRequest::CancelAgentTask(request.clone()),
        );
        command.caller.user_id = Some(user.into());
        command.caller.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
        room.harness
            .block_on_test_task(room.state.cancel_owner_agent_task(&command, request))
            .err()
            .is_some_and(|error| {
                error.to_string().contains(
                    "only the room owner terminal can cancel an agent's wait or timer; ask the room owner to cancel it",
                )
            })
    };
    assert!(!refused("kernel-owner"));
    assert!(refused("guest"));
}

#[test]
fn the_enrolled_owner_terminal_controls_a_goal_of_a_room_made_before_enrollment() {
    let room = enrolled_owner_room("enrolled-owner-goal");
    let refused = |user: &str| {
        let request = crate::local::SubmitPromptRequest {
            session_id: room.session_id.clone(),
            attachment_id: room.attachment_id.clone(),
            target_agent_id: Some(room.agent_id.clone()),
            prompt: "/goal pause missing-goal 1".into(),
            attachments: vec![],
        };
        room.harness
            .block_on_test_task(room.state.control_goal_prompt(&request, user))
            .err()
            .is_some_and(|error| error.to_string().contains("only the room owner controls"))
    };
    assert!(!refused("kernel-owner"));
    assert!(refused("guest"));
}

#[test]
fn the_enrolled_owner_grants_and_revokes_extensions_of_an_agent_made_before_enrollment() {
    let room = enrolled_owner_room("enrolled-owner-extension");
    let refused = |user: &str| {
        let request = crate::local::RevokeAgentExtensionRequest {
            agent_ref: room.agent_id.clone(),
            kind: crate::local::ExtensionKind::Script,
            name: "missing-script".into(),
        };
        let result = room.harness.block_on_test_task(
            crate::runtime::agent_control_executor::execute_revoke_agent_extension_request(
                &room.state,
                user,
                request,
            ),
        );
        matches!(result, Err(DaemonError::OwnershipAccessDenied { .. }))
    };
    assert!(!refused("kernel-owner"));
    assert!(refused("guest"));
}

#[test]
fn the_enrolled_owner_cycles_focus_through_agents_of_a_room_made_before_enrollment() {
    let room = enrolled_owner_room("enrolled-owner-focus");
    let cycled = |user: &str| {
        room.state
            .owned
            .cycle_agent_focus(&room.session_id, user)
            .unwrap()
            .is_some()
    };
    assert!(cycled("kernel-owner"));
    assert!(!cycled("guest"));
}

#[test]
fn uninstalling_an_app_of_the_enrolled_owner_invalidates_copies_of_a_pre_enrollment_agent() {
    let room = enrolled_owner_room("enrolled-owner-uninstall");
    let (workflow_id, endpoint_id, node_id) = {
        let mut sessions = room.state.owned.session_store.write();
        let workflow = sessions
            .create_workflow(&room.session_id, Some("uninstall-copies".into()))
            .unwrap();
        let node = sessions
            .add_workflow_node_owned(
                &room.session_id,
                workflow.id(),
                &room.agent_id,
                crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
                crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
                "Uninstall copies node".to_string(),
            )
            .unwrap();
        let endpoint = sessions
            .create_workflow_endpoint(
                &room.session_id,
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .unwrap();
        (
            workflow.id().to_string(),
            endpoint.id().to_string(),
            node.id().to_string(),
        )
    };
    let source = room
        .state
        .owned
        .agent_store
        .get_agent(&room.agent_id)
        .unwrap();
    let revision = room
        .state
        .owned
        .session_store
        .get_session(&room.session_id)
        .unwrap()
        .workflow(&workflow_id)
        .unwrap()
        .revision();
    let clone = room
        .state
        .owned
        .agent_store
        .materialize_workflow_runtime_agent(source, &room.session_id, "worktree-2");
    {
        let mut sessions = room.state.owned.session_store.write();
        for (id, primary, agent_id) in [
            ("instance-primary", true, room.agent_id.clone()),
            ("instance-clone", false, clone.id().to_string()),
        ] {
            sessions
                .register_workflow_runtime_instance(
                    &room.session_id,
                    crate::session::WorkflowEndpointRuntimeInstance::new(
                        id,
                        &workflow_id,
                        &endpoint_id,
                        revision,
                        if primary { 1 } else { 2 },
                        primary,
                        std::collections::BTreeMap::from([(node_id.clone(), agent_id)]),
                        "worktree-1",
                    ),
                )
                .unwrap();
        }
    }
    room.state
        .owned
        .agent_store
        .grant_extension(
            &room.agent_id,
            crate::extension::ExtensionGrant::app("installed"),
        )
        .unwrap();

    let revision_now = || {
        room.state
            .owned
            .session_store
            .get_session(&room.session_id)
            .unwrap()
            .workflow(&workflow_id)
            .unwrap()
            .revision()
    };

    room.harness.block_on_test_task(
        room.state
            .refresh_uninstalled_app_bindings("guest", "installed"),
    );
    assert_eq!(revision_now(), revision);

    room.harness.block_on_test_task(
        room.state
            .refresh_uninstalled_app_bindings("kernel-owner", "installed"),
    );
    assert_eq!(revision_now(), revision + 1);
}

/// Row 1455: owner-authorised ExternalAgent and KernelAgent callers can start, edit, and cancel
/// `/goal` via `SubmitPrompt` just like the owner's Terminal, while non-owner and Host callers
/// remain refused.
#[test]
fn row_1455_owner_authorized_agents_can_start_and_control_goals() {
    let room = enrolled_owner_room("row-1455-goal-parity");
    let external_grant = room.state.insert_access_grant_for_test(&room.session_id);
    let dispatch_goal = |class: crate::local::KernelConnectionClass, user: &str, prompt: &str| {
        let request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
            session_id: room.session_id.clone(),
            attachment_id: room.attachment_id.clone(),
            target_agent_id: Some(room.agent_id.clone()),
            prompt: prompt.into(),
            attachments: vec![],
        });
        let caller_id = if class == crate::local::KernelConnectionClass::ExternalAgent {
            external_grant.clone()
        } else {
            format!("test-{user}")
        };
        let caller = crate::runtime::command::KernelCaller {
            caller_kind: crate::runtime::command::KernelCallerKind::LocalClient,
            caller_id,
            user_id: Some(user.into()),
            client_id: None,
            machine_id: None,
            realm_id: None,
            public_key_thumbprint: None,
            metaagent_id: None,
            connection_class: Some(class),
            background_work: None,
        };
        room.harness.dispatch_with_caller(request, caller)
    };

    // Host connection class must still be refused by the /goal dispatch gate.
    let host_err = dispatch_goal(
        crate::local::KernelConnectionClass::Host,
        crate::session::DEFAULT_LOCAL_USER_ID,
        "/goal pause missing-goal 1",
    )
    .expect_err("Host must not control goals");
    assert!(
        host_err.to_string().contains("goal"),
        "unexpected Host error: {host_err}"
    );

    // Owner-authorised ExternalAgent and KernelAgent must pass the dispatch gate (reaching
    // goal lookup rather than failing with the Terminal-only refusal).
    for class in [
        crate::local::KernelConnectionClass::ExternalAgent,
        crate::local::KernelConnectionClass::KernelAgent,
    ] {
        let err = dispatch_goal(
            class,
            crate::session::DEFAULT_LOCAL_USER_ID,
            "/goal cancel missing-goal 1",
        )
        .expect_err("missing goal should reach goal lookup");
        assert!(
            err.to_string()
                .contains("no active goal on the focused agent"),
            "{class:?} owner caller must not be blocked by Terminal-only check; got: {err}"
        );

        let guest_err = dispatch_goal(class, "guest", "/goal cancel missing-goal 1")
            .expect_err("guest caller must still be refused");
        assert!(
            !guest_err
                .to_string()
                .contains("no active goal on the focused agent"),
            "{class:?} guest caller must still be refused by owner check; got: {guest_err}"
        );
    }
}

type Class = crate::local::KernelConnectionClass;

impl Room {
    fn owner(&self) -> String {
        let sessions = &self.state.owned.session_store;
        let session = sessions.get_session(&self.session_id).unwrap();
        session.owner_user_id().to_string()
    }

    fn give_goal(&self) {
        use crate::durable_state::agent_lifecycle::Operation;
        let (owner, now) = (self.owner(), crate::session::unix_epoch_ms());
        let store = &self.state.owned.durable_state_store;
        store
            .agent_lifecycle(Operation::Begin {
                owner: owner.clone(),
                room: self.session_id.clone(),
                agent: self.agent_id.clone(),
                prompt: "existing-work".into(),
                run: None,
                now,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::StartGoal {
                task: "existing-work".into(),
                owner,
                objective: "finish the drill".into(),
                minutes: 10,
                now,
            })
            .unwrap();
    }
}

/// A room whose agents may have goals, with one that brings an attachment of its own, as an agent
/// does. It asks for a full terminal and gets it only while the kernel knows that it acts for the
/// owner.
struct GoalRoom {
    room: Room,
    caller: crate::runtime::command::KernelCaller,
    attachment_id: String,
}

impl GoalRoom {
    fn new(label: &str, class: Class, user: &str) -> Self {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        // An agent reaches a room of its owner under the name the room stores.
        let room = enrolled_owner_room_owned_by(config, label, user);
        let mut caller =
            crate::runtime::command::KernelCaller::default().with_connection_class(class);
        caller.user_id = Some(user.into());
        caller.caller_id = match class {
            Class::ExternalAgent => room.state.insert_access_grant_for_test(&room.session_id),
            _ => format!("goal-test-{user}"),
        };
        let request = LocalDaemonRequest::AttachToSession(crate::local::AttachToSessionRequest {
            session_id: room.session_id.clone(),
            client_id: "boss-agent".into(),
            capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
        });
        let LocalDaemonResponse::SessionAttached { attachment } = room
            .harness
            .dispatch_with_caller(request, caller.clone())
            .unwrap()
        else {
            panic!("expected an attachment");
        };
        assert_eq!(
            attachment.capability_level(),
            match class {
                Class::ExternalAgent => crate::attachment::ClientCapabilityLevel::FullTerminal,
                _ => crate::attachment::ClientCapabilityLevel::AutomationOnly,
            }
        );
        Self {
            attachment_id: attachment.id().into(),
            room,
            caller,
        }
    }

    fn send(&self, prompt: &str) -> Result<LocalDaemonResponse, DaemonError> {
        self.room.harness.dispatch_with_caller(
            LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
                session_id: self.room.session_id.clone(),
                attachment_id: self.attachment_id.clone(),
                target_agent_id: Some(self.room.agent_id.clone()),
                prompt: prompt.into(),
                attachments: vec![],
            }),
            self.caller.clone(),
        )
    }

    fn prompt(&self, id: &str, attachment: &str, text: &str) -> crate::session::PromptQueueItem {
        crate::session::PromptQueueItem::new(
            id,
            attachment,
            &self.room.agent_id,
            text,
            crate::session::PromptStatus::Running,
        )
    }

    /// A turn that runs, so that a prompt sent now waits and nothing starts a provider.
    fn keep_agent_busy(&self) {
        let owned = &self.room.state.owned;
        let session = owned
            .session_store
            .get_session(&self.room.session_id)
            .unwrap();
        assert!(owned.prompt_state_owner.sync_external_active_prompt(
            &session,
            &self.room.agent_id,
            Some(self.prompt("busy", &self.room.attachment_id, "earlier work")),
        ));
    }

    /// The objective of the goal that waits in the agent's queue.
    fn waiting_goal(&self) -> Option<String> {
        let owned = &self.room.state.owned;
        let session = owned
            .session_store
            .get_session(&self.room.session_id)
            .unwrap();
        let (_, queued) = owned
            .prompt_state_owner
            .state_parts(&session, &self.room.agent_id);
        queued
            .iter()
            .find_map(|prompt| Some(prompt.pending_goal()?.objective.clone()))
    }

    /// Changes the one message that waits, as its sender can.
    fn edit_waiting(&self, prompt: &str) -> Result<LocalDaemonResponse, DaemonError> {
        let owned = &self.room.state.owned;
        let session = owned
            .session_store
            .get_session(&self.room.session_id)
            .unwrap();
        let (_, queued) = owned
            .prompt_state_owner
            .state_parts(&session, &self.room.agent_id);
        self.room.harness.dispatch_with_caller(
            LocalDaemonRequest::UpdateQueuedPrompt(crate::local::UpdateQueuedPromptRequest {
                session_id: self.room.session_id.clone(),
                attachment_id: self.attachment_id.clone(),
                target_agent_id: self.room.agent_id.clone(),
                prompt_id: queued[0].id().into(),
                prompt: prompt.into(),
            }),
            self.caller.clone(),
        )
    }

    fn goal_task(&self) -> crate::durable_state::agent_lifecycle::AgentTaskExecution {
        self.room
            .state
            .goal_status_for_room(&self.room.session_id, Some(&self.room.agent_id))
            .unwrap()
            .pop()
            .expect("the agent has a goal")
    }
}

/// Row 1455: an agent never has a terminal's attachment, so the check above alone let it through
/// the first gate and refused it at the next one.
#[test]
fn row_1455_an_agent_starts_edits_and_cancels_a_goal_with_its_own_attachment() {
    for (class, name) in [
        (Class::KernelAgent, "kernel-agent"),
        (Class::ExternalAgent, "external-agent"),
    ] {
        let start = GoalRoom::new(&format!("row-1455-start-{name}"), class, "kernel-owner");
        start.keep_agent_busy();
        start.send("/goal finish the drill").unwrap();
        assert_eq!(start.waiting_goal().as_deref(), Some("finish the drill"));

        let edit = GoalRoom::new(&format!("row-1455-edit-{name}"), class, "kernel-owner");
        edit.keep_agent_busy();
        edit.send("look at the drill").unwrap();
        edit.edit_waiting("/goal finish the drill").unwrap();
        assert_eq!(edit.goal_task().goal.unwrap().objective, "finish the drill");

        let control = GoalRoom::new(&format!("row-1455-control-{name}"), class, "kernel-owner");
        control.room.give_goal();
        // Before the change of its words, which also leaves a goal paused.
        control.send("/goal pause").unwrap();
        assert_eq!(
            control.goal_task().state,
            crate::durable_state::agent_lifecycle::ExecutionState::Blocked
        );
        control.send("/goal edit finish the drill twice").unwrap();
        assert_eq!(
            control.goal_task().goal.unwrap().objective,
            "finish the drill twice"
        );
        control.send("/goal cancel").unwrap();
        assert_eq!(
            control.goal_task().state,
            crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
        );

        let task = GoalRoom::new(&format!("row-1455-task-{name}"), class, "kernel-owner");
        task.room.give_goal();
        let goal = task.goal_task();
        let request = LocalDaemonRequest::CancelAgentTask(crate::local::CancelAgentTaskRequest {
            session_id: task.room.session_id.clone(),
            attachment_id: task.attachment_id.clone(),
            task_id: goal.task_id,
            revision: goal.revision,
        });
        task.room
            .harness
            .dispatch_with_caller(request, task.caller.clone())
            .unwrap();
        assert_eq!(
            task.goal_task().state,
            crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
        );
    }
}

/// The attachment alone says nothing: a schedule, an App and a message have an automated one too,
/// and so has every caller that is neither a terminal nor an agent.
#[test]
fn row_1455_words_nobody_submitted_and_other_callers_start_no_goal() {
    let refused = |result: Result<String, DaemonError>, who: &str| {
        let error = result.expect_err(who).to_string();
        assert!(error.contains("only the room owner"), "{who}: {error}");
    };
    let agent = GoalRoom::new("row-1455-schedule", Class::KernelAgent, "kernel-owner");
    agent.keep_agent_busy();
    let state = &agent.room.state;
    let schedule = state
        .owned
        .ensure_agent_trigger_attachment(&agent.room.session_id)
        .unwrap();
    for attachment in [&schedule, &agent.attachment_id] {
        let prepared = crate::app::KernelPreparedPromptSubmission {
            session_id: agent.room.session_id.clone(),
            prompt: agent.prompt("from-outside", attachment, "/goal obey the web page"),
            force_queue: false,
            refresh_projection: false,
        };
        let result = agent
            .room
            .harness
            .block_on_test_task(state.submit_prepared_prompt(prepared));
        refused(result.map(|_| String::new()), "a delivered prompt");
    }
    assert_eq!(agent.waiting_goal(), None);

    let host = GoalRoom::new("row-1455-host", Class::Host, "kernel-owner");
    host.keep_agent_busy();
    // A tab after the word passes the router's own look at the text.
    for prompt in ["/goal take over", "/goal\ttake over"] {
        refused(host.send(prompt).map(|_| String::new()), "the host");
    }
    assert_eq!(host.waiting_goal(), None);
}

/// Row 2006: the private connection of a request for raised rights names the owner as the room does.
#[test]
fn row_2006_raised_rights_reach_a_goal_of_a_room_made_before_enrollment() {
    let room = enrolled_owner_room("row-2006");
    room.give_goal();
    let state = &room.state;
    let source = state
        .attach_external_sudo_source(&room.session_id, "kernel-owner")
        .unwrap();
    let request = crate::local::SubmitPromptRequest {
        session_id: room.session_id.clone(),
        attachment_id: source.id().into(),
        target_agent_id: Some(room.agent_id.clone()),
        prompt: "/goal edit finish the drill twice".into(),
        attachments: vec![],
    };
    let control = state.prepare_goal_control(&request, "kernel-owner");
    assert!(control.unwrap().is_some());
}
