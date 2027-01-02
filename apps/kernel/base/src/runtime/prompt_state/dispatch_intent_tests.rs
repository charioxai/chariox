use super::*;

#[test]
fn caller_operation_collision_does_not_replay_a_private_workflow_entry() {
    let owner = PromptStateOwner::default();
    let session = RuntimeSession::new(
        "session",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "kernel",
    );
    let operation = format!(
        "{}{}",
        crate::durable_state::workflow_dispatch_intents::OPERATION_PREFIX,
        "01".repeat(32)
    );
    let caller = PromptQueueItem::new(
        "caller",
        "attachment",
        "agent",
        "unrelated caller",
        PromptStatus::Queued,
    )
    .with_durable_operation(&operation, "caller-fingerprint");
    owner
        .submit_prepared_prompt(&session, caller.clone(), false)
        .unwrap();
    let entry = PromptQueueItem::new(
        "entry",
        "workflow:run",
        "agent",
        "workflow entry",
        PromptStatus::Queued,
    )
    .with_workflow_context("run", "node")
    .with_durable_operation(&operation, "entry-fingerprint");
    assert!(owner
        .replay_durable_submission(&session, &entry)
        .unwrap()
        .is_none());
    let first = owner
        .submit_prepared_prompt(&session, entry.clone(), false)
        .unwrap();
    let replay = owner
        .replay_durable_submission(&session, &entry)
        .unwrap()
        .unwrap();
    let id = |outcome: PromptSubmissionOutcome| match outcome {
        PromptSubmissionOutcome::Started { prompt }
        | PromptSubmissionOutcome::Queued { prompt } => prompt.id().to_string(),
    };
    assert_eq!(id(first), id(replay));
    assert_eq!(owner.queued_prompt_count_for_agent(&session, "agent"), 1);
    assert_eq!(
        id(owner
            .replay_durable_submission(&session, &caller)
            .unwrap()
            .unwrap()),
        "caller"
    );
    let other_node = entry.clone().with_workflow_context("run", "other-node");
    assert!(owner
        .replay_durable_submission(&session, &other_node)
        .unwrap()
        .is_none());
    let wrong_fingerprint = entry.with_durable_operation(&operation, "changed");
    assert!(owner
        .replay_durable_submission(&session, &wrong_fingerprint)
        .is_err());
}

/// Row 1936: in doubt a turn gets no words of a call. The agent may be working on the person's question already, so an
/// unconfirmed one counts; a guest's counts until it is surely refused.
#[test]
fn row_1936_a_message_in_doubt_counts_for_a_guest_and_for_the_person_only_when_it_was_sent() {
    use crate::session::PromptWriter::{Guest, Person};
    fn stays(writer: crate::session::PromptWriter, delivered: Result<bool, &DaemonError>) -> bool {
        let wrote = super::WroteInTurn {
            turn: "turn".into(),
            writer,
            at_ms: 1,
        };
        wrote.stays(delivered)
    }
    let relay = |code: &str| DaemonError::RelayTransport {
        operation: "steer",
        code: code.into(),
        message: "no answer".into(),
        retryable: true,
    };
    let sent = [
        DaemonError::ProviderPromptSteerUnconfirmed {
            provider_run_id: "run".into(),
        },
        DaemonError::SteerDeliveredEventUnrecorded {
            steer_id: "steer".into(),
        },
    ];
    for error in &sent {
        assert!(
            stays(Person, Err(error)) && stays(Guest, Err(error)),
            "{error:?}"
        );
    }
    for refused in [
        relay("no_active_prompt"),
        relay("prompt_steer_rejected"),
        DaemonError::ProviderPromptSteerRejected {
            source: Box::new(relay("timeout")),
        },
        DaemonError::OpenCodeSteerConflict,
        DaemonError::LocalTransport {
            operation: "reach the worker before sending",
            message: "no answer".into(),
        },
    ] {
        assert!(
            !stays(Person, Err(&refused)) && !stays(Guest, Err(&refused)),
            "{refused:?}"
        );
    }
    let lost = relay("timeout");
    assert!(!stays(Person, Err(&lost)) && stays(Guest, Err(&lost)));
    for writer in [Person, Guest] {
        assert!(stays(writer, Ok(true)) && !stays(writer, Ok(false)));
    }
}
