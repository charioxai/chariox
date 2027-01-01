// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 2087: an agent's binding keeps the connection format its worker spoke when the lease was
//! made. Once both machines are updated the worker speaks the current one, and the next message
//! must reach the agent, on the lease the worker kept or on a new one.
//! Real local relay and worker kernel with the supplementary managed-dev-stub provider.
use super::skills_stale_lease::StaleLeaseFixture;
use super::support::*;
use crate::transport::relay_peer::{
    MINIMUM_RELAY_PEER_RUNTIME_VERSION, RELAY_PEER_PROTOCOL_VERSION,
};

/// Sends a message to an agent whose lease was made at `format`; returns its leased agent before and
/// after, whether the message reached a run there, and the format the home holds then.
async fn message_after_update(
    format: u32,
    worker_forgets: bool,
) -> (String, String, bool, Option<u32>) {
    let fixture = StaleLeaseFixture::leased(worker_forgets).await;
    let binding_now = || async {
        fixture
            .home
            .lock()
            .await
            .agents()
            .get_agent(&fixture.agent_id)
            .unwrap()
            .remote_execution()
            .cloned()
            .unwrap()
    };
    let mut before_update = binding_now().await;
    before_update.relay_peer_protocol_version = Some(format);
    fixture
        .home
        .lock()
        .await
        .agents()
        .bind_remote_execution(&fixture.agent_id, before_update)
        .unwrap();

    let request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
        notify: None,
        session_id: fixture.session_id.clone(),
        attachment_id: fixture.attachment_id.clone(),
        target_agent_id: Some(fixture.agent_id.clone()),
        prompt: "the next message after the update".into(),
        attachments: Vec::new(),
    });
    let command = KernelCommand::from_local_request("message-after-update", None, None, &request);
    let submitted = fixture.router.dispatch(command, request).await;
    let mut reached = false;
    for _ in 0..800 {
        if binding_now().await.active_worker_provider_run_id.is_some() {
            reached = true;
            break;
        }
        sleep(Duration::from_millis(25)).await;
    }
    let after = binding_now().await;
    let before = fixture.stale_leased_agent_id.clone();
    fixture.finish().await;
    assert!(submitted.is_ok(), "the message is taken: {submitted:?}");
    (
        before,
        after.leased_agent_id,
        reached,
        after.relay_peer_protocol_version,
    )
}

#[test]
fn a_message_after_both_machines_were_updated_reaches_the_lease_the_worker_kept() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-format-kept", || async {
        let (before, after, reached, format) =
            message_after_update(MINIMUM_RELAY_PEER_RUNTIME_VERSION - 1, false).await;
        assert!(reached, "the message must reach the agent");
        assert_eq!(after, before, "the lease the worker kept goes on");
        assert_eq!(format, Some(RELAY_PEER_PROTOCOL_VERSION));
    });
}

#[test]
fn a_message_after_both_machines_were_updated_reaches_an_agent_the_worker_forgot() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-format-forgotten", || async {
        let (before, after, reached, format) =
            message_after_update(MINIMUM_RELAY_PEER_RUNTIME_VERSION - 1, true).await;
        assert!(reached, "the message must reach the agent");
        assert_ne!(after, before, "the forgotten lease is replaced");
        assert_eq!(format, Some(RELAY_PEER_PROTOCOL_VERSION));
    });
}

/// The home is updated first. 481 is written out: the number of the installed kernels v0.1.1 and v0.1.2.
#[test]
fn a_message_reaches_an_agent_on_a_machine_that_was_not_updated_yet() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-format-installed", || async {
        let (before, after, reached, format) = message_after_update(481, false).await;
        assert!(reached, "the message must reach the agent");
        assert_eq!(after, before, "the lease goes on");
        assert_eq!(format, Some(481), "the lease is good as it is");
    });
}
