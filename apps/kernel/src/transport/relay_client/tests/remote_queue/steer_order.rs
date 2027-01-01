// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1770: "Send now" on several waiting messages for an agent on another machine. The agent
//! gets them in the order in which they were pressed, also when the first takes longer to send.
use super::*;
use crate::error::DaemonError;

impl RemoteQueueFixture {
    async fn queue_with(
        &self,
        prompt: &str,
        attachments: Vec<crate::session::PromptAttachment>,
    ) -> String {
        let request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
            notify: None,
            session_id: self.session_id.clone(),
            attachment_id: self.attachment_id.clone(),
            target_agent_id: Some(self.agent_id.clone()),
            prompt: prompt.to_string(),
            attachments,
        });
        match self.dispatch(&format!("queue-{prompt}"), request).await {
            LocalDaemonResponse::PromptSubmitted {
                outcome: PromptSubmissionOutcome::Queued { prompt },
                ..
            } => prompt.id().to_string(),
            other => panic!("`{prompt}` should wait, got {other:?}"),
        }
    }

    async fn send_now(
        &self,
        press: &str,
        prompt_id: &str,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let request =
            LocalDaemonRequest::SteerQueuedPrompt(crate::local::SteerQueuedPromptRequest {
                session_id: self.session_id.clone(),
                attachment_id: self.attachment_id.clone(),
                target_agent_id: self.agent_id.clone(),
                prompt_id: prompt_id.to_string(),
            });
        let command = KernelCommand::from_local_request(press, None, None, &request);
        self.router.dispatch(command, request).await
    }

    /// The waiting messages in the order in which the worker's agent got them.
    async fn worker_took(&self) -> Vec<String> {
        self.app_worker
            .lock()
            .await
            .terminal()
            .input_records()
            .iter()
            .flat_map(|record| {
                String::from_utf8_lossy(&record.bytes)
                    .split_whitespace()
                    .filter(|word| word.starts_with("WAITING_"))
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

#[test]
fn row_1770_messages_sent_now_reach_a_remote_agent_in_the_order_they_were_pressed() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("steer-order", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let fixture = RemoteQueueFixture::start("steer-order").await;
        assert!(matches!(
            fixture
                .submit(&fixture.attachment_id, "FIRST_REMOTE_TURN\n")
                .await,
            PromptSubmissionOutcome::Started { .. }
        ));
        fixture
            .wait_for_delivered_prompt("FIRST_REMOTE_TURN\n")
            .await;
        fixture.set_worker_turn(PromptStatus::Running).await;

        // Reading and packing this file keeps the first message at the home while the others pass.
        let folder = crate::test_support::TestTempDir::new("steer-order");
        let file = folder.path().join("large.bin");
        std::fs::write(&file, vec![7_u8; 2 * 1024 * 1024])
            .expect("the attachment should be written");
        let large = crate::session::PromptAttachment::new(
            format!("file://{}", file.display()),
            "application/octet-stream",
            Some("large.bin".to_string()),
        );
        let one = fixture.queue_with("WAITING_1", vec![large]).await;
        let two = fixture.queue_with("WAITING_2", Vec::new()).await;
        let three = fixture.queue_with("WAITING_3", Vec::new()).await;

        let (first, second, third, again) = tokio::join!(
            fixture.send_now("press-1", &one),
            fixture.send_now("press-2", &two),
            fixture.send_now("press-3", &three),
            fixture.send_now("press-3-again", &three),
        );
        assert_eq!(
            fixture.worker_took().await,
            ["WAITING_1", "WAITING_2", "WAITING_3"]
        );
        for (press, answer) in [("1", first), ("2", second), ("3", third)] {
            answer.unwrap_or_else(|error| panic!("press {press} should be taken: {error}"));
        }
        let again = again
            .expect_err("a message on its way is not sent twice")
            .to_string();
        assert!(
            again.contains("already has an in-flight remote steer"),
            "{again}"
        );
        assert!(fixture.queued_prompt_texts().await.is_empty());

        fixture
            .app_worker
            .lock()
            .await
            .teardown_provider_processes(Some("managed-dev-stub"), true)
            .expect("clean the fixture's provider processes");
        fixture.shutdown().await;
    });
}
