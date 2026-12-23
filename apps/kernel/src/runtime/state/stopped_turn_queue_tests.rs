//! An agent on this machine whose turn was stopped by a failure keeps the messages behind it.
//! The person's next message starts them, oldest first, as it does for an agent on another
//! machine. A question, a goal or another agent's message keeps them waiting.
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;

use crate::app::{DaemonApp, KernelPreparedPromptSubmission, KernelSessionService};
use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
use crate::session::{PromptQueueItem, PromptStatus, PromptSubmissionOutcome};

const STOPPED: &str = "prompt-stopped-by-a-failure";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Next {
    FromThePerson,
    WhileTheAgentAsks,
    FromAnotherAgent,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_persons_next_message_starts_the_ones_behind_a_stopped_turn_on_this_machine() {
    the_next_message(Next::FromThePerson).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_and_another_agents_message_keep_the_queue_of_a_stopped_turn_waiting() {
    the_next_message(Next::WhileTheAgentAsks).await;
    the_next_message(Next::FromAnotherAgent).await;
}

async fn the_next_message(next: Next) {
    let worktree = crate::test_support::TestWorktree::new("stopped-turn-queue");
    let path = worktree.path().to_string_lossy().into_owned();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("the kernel starts");
    let (session, _) = KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            "workspace-stopped-turn-queue",
            &path,
        ))
        .unwrap();
    let agent = KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_worktree(&path),
        )
        .unwrap();
    let attachment = KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "attachment-stopped-turn-queue",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    // A message to an agent of this machine comes from its attachment's client. Another agent's
    // messages have one of their own (`ensure_agent_message_attachment`).
    let sender = match next {
        Next::FromAnotherAgent => KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "agent:another-agent:messages",
                crate::attachment::ClientCapabilityLevel::AutomationOnly,
            ))
            .unwrap(),
        Next::FromThePerson | Next::WhileTheAgentAsks => attachment.clone(),
    };
    let store = app.durable_state_store();
    store
        .agent_lifecycle(Operation::Begin {
            owner: session.owner_user_id().to_string(),
            room: session.id().to_string(),
            agent: agent.id().to_string(),
            prompt: STOPPED.into(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::BlockInterrupted {
            task: STOPPED.into(),
            prompt: STOPPED.into(),
            reason: "The provider process stopped".into(),
        })
        .unwrap();
    if next == Next::WhileTheAgentAsks {
        store
            .agent_lifecycle(Operation::BlockForQuestion {
                task: STOPPED.into(),
                prompt: STOPPED.into(),
                reason: "Which branch?".into(),
                reply: None,
            })
            .unwrap();
    }
    let waiting = PromptQueueItem::new(
        "pending-the-message-that-waits",
        attachment.id(),
        agent.id(),
        "the message that waits",
        PromptStatus::Queued,
    )
    .with_durable_operation("op-that-waits", "fp-that-waits");
    let PromptSubmissionOutcome::Queued { .. } = app
        .prompt_owner_submit_prepared_prompt(session.id(), waiting, true)
        .unwrap()
    else {
        panic!("the message waits behind the stopped turn")
    };
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        1,
    )
    .runtime_state();
    runtime
        .submit_prepared_prompt(KernelPreparedPromptSubmission {
            session_id: session.id().to_string(),
            prompt: PromptQueueItem::new(
                "pending-the-next-message",
                sender.id(),
                agent.id(),
                "the next message",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("the next message is taken");

    let task = || {
        runtime
            .owned
            .durable_state_store
            .agent_task(STOPPED)
            .unwrap()
            .expect("the stopped turn keeps its record")
    };
    let queued = || {
        let session = runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap();
        let (_, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, agent.id());
        queued
            .iter()
            .map(|prompt| prompt.prompt().to_string())
            .collect::<Vec<_>>()
    };
    if next != Next::FromThePerson {
        // A start that the hold let through would run now.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            queued(),
            ["the message that waits", "the next message"],
            "{next:?}"
        );
        assert_eq!(task().state, ExecutionState::Blocked, "{next:?}");
        return;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let queued = queued();
        assert_ne!(
            queued,
            ["the message that waits"],
            "the message that waited goes first"
        );
        if queued
            .iter()
            .all(|message| message != "the message that waits")
            && task().state == ExecutionState::Cancelled
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the next message never started the one that waited: {queued:?}, {:?}",
            task()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
