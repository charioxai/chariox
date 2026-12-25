//! Row 1788: Claude's turn has ended and Chariox has not closed it yet. What arrives in that
//! window is not written into the ended turn: it starts the agent's next turn, which Chariox
//! knows and whose tools can send. A real child process stands in for Claude's CLI.
use super::*;
use crate::durable_state::agent_lifecycle::{occurrence, Operation};

struct Window {
    _worktree: crate::test_support::TestWorktree,
    runtime: KernelRuntimeState,
    room: String,
    agent: String,
    attachment: String,
    turn: String,
    run: String,
    /// Every line the stand-in read.
    read: std::path::PathBuf,
    /// Once this file exists the stand-in ends the turn a late message started.
    release: std::path::PathBuf,
    /// The provider's end of the turn, read and not yet applied.
    ended: crate::provider::ProviderPromptSignalBatch,
}

/// The agent's turn ran on the stand-in, which ended it; the kernel still shows it running.
async fn window() -> Window {
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let (worktree, runtime, room, agent, attachment, turn, _) =
        runtime_with_active_prompt_and_config(config, &[]).await;
    let read = worktree.path().join("claude-read");
    let release = worktree.path().join("claude-release");
    let program = worktree.path().join("claude-stand-in");
    std::fs::write(
        &program,
        format!(
            r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> '{}'
  case "$line" in *LATE_*) while [ ! -e '{}' ]; do sleep 0.05; done ;; esac
  uuid=$(printf '%s' "$line" | sed -n 's/.*"uuid":"\([^"]*\)".*/\1/p')
  printf '{{"type":"result","subtype":"success","result":"done","user_message_uuids":["%s"]}}\n' "$uuid"
done
"#,
            read.display(),
            release.display()
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let request = LaunchProviderRequest::new(&room, "claude", "claude", "default", "sonnet")
        .with_agent_id(&agent);
    let mut run = crate::provider::RuntimeProviderRun::new(
        "ended-turn-run",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "fixture".into(),
            pty_target: None,
            pty_program: Some(program.display().to_string()),
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: None,
        },
    );
    run.mark_running();
    let providers = &runtime.owned.provider_store;
    providers.write().insert_run_for_test(run.clone());
    providers.initialize_runtime(&run).unwrap();
    runtime.owned.provider_run_projection.update(run.clone());
    let first = dispatch(
        &room,
        &agent,
        &attachment,
        run.id(),
        &turn,
        "the turn",
        None,
        false,
    );
    assert!(runtime
        .enqueue_prompt_dispatch_with_acceptance(&first)
        .await
        .unwrap());
    runtime
        .owned
        .mark_active_prompt_delivery(
            &room,
            &agent,
            &turn,
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(run.id().into()),
            None,
        )
        .unwrap();
    let ended = provider_end(&runtime, run.id()).await;
    Window {
        _worktree: worktree,
        room,
        agent,
        attachment,
        turn,
        run: run.id().into(),
        read,
        release,
        ended,
        runtime,
    }
}

/// Reads the stand-in until it reports a turn's end.
async fn provider_end(
    runtime: &KernelRuntimeState,
    run: &str,
) -> crate::provider::ProviderPromptSignalBatch {
    let providers = &runtime.owned.provider_store;
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let _ = providers.enqueue_structured_output_poll(run);
            for job in providers.drain_finished_structured_output_poll_jobs_for_run(run) {
                if let Ok(Some(batch)) = job.result {
                    if batch.prompt_completed {
                        return batch;
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the stand-in ends its turn")
}

impl Window {
    fn times_read(&self, text: &str) -> usize {
        std::fs::read_to_string(&self.read)
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains(text))
            .count()
    }

    /// What the Room was told, with the reason of a turn that failed.
    fn told(&self) -> Vec<String> {
        self.runtime
            .owned
            .operational_history_store
            .load_session_history_entries(&self.room, None)
            .unwrap()
            .into_iter()
            .map(|entry| entry.text)
            .collect()
    }

    fn active(&self) -> Option<PromptQueueItem> {
        let session = self
            .runtime
            .owned
            .session_store
            .get_session(&self.room)
            .unwrap();
        self.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &self.agent)
    }

    fn assert_not_in_the_ended_turn(&self, text: &str) {
        assert_eq!(self.times_read(text), 0, "{text} reached the ended turn");
        assert_eq!(
            self.active().map(|prompt| prompt.id().to_owned()),
            Some(self.turn.clone()),
            "the window is still open"
        );
    }

    /// The kernel closes the ended turn, as it does with the batch it read.
    async fn close_turn(&mut self) {
        let ended = std::mem::take(&mut self.ended);
        self.runtime
            .apply_owned_structured_output_batch(&self.room, &self.run, Vec::new(), ended)
            .await
            .unwrap();
        // The output pump comes back until the turn is closed, and leaves the next one alone.
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while self.active().is_some_and(|active| active.id() == self.turn) {
                self.runtime
                    .settle_owned_provider_prompt(&self.room, &self.run, false, false, false)
                    .await
                    .unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the ended turn closes");
    }

    /// `text` runs as a turn of its own that the kernel shows as running, and arrived once.
    async fn assert_runs_as_its_own_turn(&self, text: &str) {
        let own = tokio::time::timeout(std::time::Duration::from_secs(20), async {
            loop {
                // The kernel's output pump notes that the provider took a prompt.
                self.runtime.reap_structured_prompt_jobs_and_dispatch();
                if let Some(active) = self.active().filter(|active| {
                    active.id() != self.turn && active.status() == PromptStatus::Running
                }) {
                    if self.times_read(text) > 0 {
                        return active;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "{text} never became a turn: read {} times, active {:?}, told {:?}",
                self.times_read(text),
                self.active(),
                self.told()
            )
        });
        assert!(own.prompt().contains(text), "{}", own.prompt());
        assert_eq!(self.times_read(text), 1, "{text} arrives once");
        std::fs::write(&self.release, "").unwrap();
    }

    fn stop(&self) {
        self.runtime
            .owned
            .provider_store
            .terminate_run_provider_only(&self.room, &self.run)
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row1788_a_notice_after_claudes_end_starts_a_turn_of_its_own() {
    let mut window = window().await;
    let mut notice = occurrence(
        &window.room,
        &window.agent,
        "peer",
        "late-notice",
        "message",
        serde_json::json!({"message": "LATE_NOTICE"}),
    );
    notice.urgent = true;
    window
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Occur(notice))
        .unwrap();
    window
        .runtime
        .deliver_agent_inbox(&window.room, &window.agent)
        .await
        .unwrap();
    window.assert_not_in_the_ended_turn("LATE_NOTICE");

    window.close_turn().await;
    window
        .runtime
        .deliver_agent_inbox(&window.room, &window.agent)
        .await
        .unwrap();
    window.assert_runs_as_its_own_turn("LATE_NOTICE").await;
    window.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row1788_a_persons_message_after_claudes_end_is_not_written_into_it() {
    let window = window().await;
    let steered = window
        .runtime
        .steer_active_prompt(&crate::local::SteerActivePromptRequest {
            session_id: window.room.clone(),
            attachment_id: window.attachment.clone(),
            target_agent_id: window.agent.clone(),
            expected_active_prompt_id: window.turn.clone(),
            require_exact_turn: false,
            prompt: "LATE_PERSON".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    assert!(
        steered.is_none(),
        "the caller submits it as the next prompt instead"
    );
    window.assert_not_in_the_ended_turn("LATE_PERSON");
    window.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row1788_send_now_after_claudes_end_starts_the_next_turn() {
    let mut window = window().await;
    window
        .runtime
        .submit_prepared_prompt_with_queue_policy(
            crate::app::KernelPreparedPromptSubmission {
                session_id: window.room.clone(),
                prompt: PromptQueueItem::new(
                    "send-now",
                    &window.attachment,
                    &window.agent,
                    "LATE_SEND_NOW",
                    PromptStatus::Queued,
                ),
                force_queue: true,
                refresh_projection: false,
            },
            true,
        )
        .await
        .unwrap();
    let press = |id: &'static str| {
        let (runtime, room) = (window.runtime.clone(), window.room.clone());
        let (agent, attachment) = (window.agent.clone(), window.attachment.clone());
        async move {
            runtime
                .send_queued_prompt_now(&room, &agent, &attachment, id, None)
                .await
        }
    };
    // The person asked for it now and it runs next: a success, not a refusal.
    let sent = press("send-now").await.unwrap().prompt;
    assert_eq!(
        (sent.id(), sent.status()),
        ("send-now", PromptStatus::Queued)
    );
    assert!(press("no-such-message").await.is_err());
    window.assert_not_in_the_ended_turn("LATE_SEND_NOW");
    let session = window
        .runtime
        .owned
        .session_store
        .get_session(&window.room)
        .unwrap();
    let (_, queued) = window
        .runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &window.agent);
    assert_eq!(queued.len(), 1, "the message is not lost");
    assert!(!queued[0].local_steer_submitted());

    window.close_turn().await;
    window.assert_runs_as_its_own_turn("LATE_SEND_NOW").await;
    // Pressed once more before the page saw the message start: it runs.
    let again = window
        .runtime
        .send_queued_prompt_now(
            &window.room,
            &window.agent,
            &window.attachment,
            "send-now",
            None,
        )
        .await
        .unwrap()
        .prompt;
    assert_eq!(
        (again.id(), again.status()),
        ("send-now", PromptStatus::Running)
    );
    assert_eq!(
        window.times_read("LATE_SEND_NOW"),
        1,
        "it is not sent twice"
    );
    window.stop();
}

/// What an agent's `prompt <agent>` command and an agent event hand to the running turn: nobody
/// waits for the answer to it.
fn instruct(window: &Window, id: &str, text: &str) -> WorkflowPromptDispatches {
    let prompt = PromptQueueItem::new(
        id,
        &window.attachment,
        &window.agent,
        text,
        PromptStatus::Queued,
    );
    window
        .runtime
        .owned
        .steer_active_metaagent_prompt(&window.room, &prompt)
        .unwrap()
        .expect("the kernel still shows the turn as running")
}

/// Shown once, as the turn it became.
fn assert_shown_once(window: &Window, text: &str) {
    let told = window.told();
    let shown = told.iter().filter(|entry| entry.contains(text)).count();
    assert_eq!(shown, 1, "{told:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row1788_an_agents_instruction_after_claudes_end_is_the_next_turn() {
    let mut window = window().await;
    let dispatches = instruct(&window, "late-command", "LATE_COMMAND");
    window.runtime.spawn_workflow_prompt_dispatches(dispatches);
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let owned = &window.runtime.owned;
            let session = owned.session_store.get_session(&window.room).unwrap();
            let (_, queued) = owned
                .prompt_state_owner
                .state_parts(&session, &window.agent);
            if queued.iter().any(|prompt| prompt.id() == "late-command") {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the refused instruction waits for the next turn");
    window.assert_not_in_the_ended_turn("LATE_COMMAND");

    window.close_turn().await;
    window.assert_runs_as_its_own_turn("LATE_COMMAND").await;
    assert_shown_once(&window, "LATE_COMMAND");
    window.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row1788_an_agents_instruction_sent_as_the_turn_closes_starts_a_turn() {
    let mut window = window().await;
    let dispatches = instruct(&window, "closing-command", "LATE_CLOSING");
    window.close_turn().await;
    // The agent that gave it has ended its own run in the meantime.
    let mut giver = window.runtime.clone();
    giver.room_provider_origin = Some((window.agent.clone(), "ended-run".into()));
    assert!(giver.authorize_current_external_command().is_err());
    giver.spawn_workflow_prompt_dispatches(dispatches);
    window.assert_runs_as_its_own_turn("LATE_CLOSING").await;
    assert_shown_once(&window, "LATE_CLOSING");
    window.stop();
}
