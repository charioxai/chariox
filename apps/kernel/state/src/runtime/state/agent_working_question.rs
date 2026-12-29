// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 773: opens the owner question of a task that keeps working.
//!
//! The ledger keeps such a question (`agent_lifecycle::working_questions`) when
//! `chariox.events.blocked` is called beside running work, or when the turn that asked goes on to
//! start, follow or message work. Here it becomes the turn's non-blocking question, the card of
//! `request_popup` with `wait:false`: the task stays working and the answer arrives in its inbox.
use super::*;
use crate::durable_state::agent_lifecycle::Operation;
use crate::transport::runtime_tools::{RequestPopupArgs, RequestPopupCustomChoiceArgs};

const NOTE: &str = "Your question to the owner stays open while this task works. Its answer arrives in your inbox; to wait for it, yield on this registration_id together with your other work.";

impl KernelRuntimeState {
    /// Opens the question the agent's running turn asked while its task keeps working, and
    /// returns what the agent is told about it. Without such a question nothing happens.
    pub async fn open_working_question(
        &self,
        room: &str,
        agent: &str,
        run: Option<&crate::provider::RuntimeProviderRun>,
    ) -> Result<Option<serde_json::Value>, DaemonError> {
        let Some((asked_in, question)) = self
            .owned
            .durable_state_store
            .agent_working_question(room, agent)?
        else {
            return Ok(None);
        };
        let session = self.owned.session_store.get_session(room)?;
        let asking = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent)
            .is_some_and(|prompt| {
                prompt.status() == crate::session::PromptStatus::Running && prompt.id() == asked_in
            });
        if !asking {
            // The turn that asked is over: a question is asked by a running turn only.
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::WorkingQuestionSettled {
                    task: question.task_id,
                })?;
            return Ok(None);
        }
        // The same question of the same turn is one card, whichever of its calls opens it.
        let key = format!("events.blocked:{}", question.reason);
        let opened = self
            .dispatch_popup_for_agent(
                room,
                agent,
                run,
                RequestPopupArgs {
                    view: None,
                    wait: Some(false),
                    message: question.reason,
                    choices: vec![],
                    custom_choice: question.reply.map(|reply| RequestPopupCustomChoiceArgs {
                        id: "reply".into(),
                        label: reply.label.unwrap_or_default(),
                        placeholder: reply.placeholder,
                        min_length: Some(1),
                        max_length: None,
                    }),
                    title: None,
                    level: None,
                    timeout_sec: None,
                    default_on_timeout: None,
                    until: None,
                    action: None,
                    file_request: None,
                    idempotency_key: Some(key),
                },
            )
            .await?
            .payload;
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::WorkingQuestionSettled {
                task: question.task_id,
            })?;
        // The card of the block this question replaces is no longer its task's.
        self.retract_stale_task_owner_interactions(room).await;
        Ok(Some(serde_json::json!({
            "interaction_id": opened["interaction_id"],
            "registration_id": opened["registration_id"],
            "note": NOTE,
        })))
    }

    /// Adds the question a tool call left open for its working task to the call's result.
    pub async fn with_working_question(
        &self,
        room: &str,
        agent: &str,
        run: Option<&crate::provider::RuntimeProviderRun>,
        result: &mut crate::transport::runtime_tools::RuntimeToolResult,
    ) {
        match self.open_working_question(room, agent, run).await {
            Ok(Some(question)) => {
                if let Some(payload) = result.payload.as_object_mut() {
                    payload.insert("owner_question".into(), question);
                }
            }
            Ok(None) => {}
            Err(error) => {
                let error =
                    crate::secret_redaction::redact_secrets(&error.to_string()).into_owned();
                tracing::warn!(room_id=room, agent_id=agent, %error,
                    "row 773: a working task's owner question is not open yet; the next tool call of its turn opens it");
                if let Some(payload) = result.payload.as_object_mut() {
                    payload.insert(
                        "owner_question".into(),
                        serde_json::json!({
                            "not_open_yet": error,
                            "note": "Your question to the owner is kept and opens with your next tool call of this turn.",
                        }),
                    );
                }
            }
        }
    }
}
