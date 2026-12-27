// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1248: the person's live voice conversations. The conversation attaches to the agent's Room as the person, and
//! every request the live model passes to the agent is submitted from that attachment through the ordinary dispatch
//! (same admission, access checks and pane turn as a typed prompt); the answer is read back when the turn settles.
use std::sync::Arc;
use std::time::Duration;

use super::CommandRouter;
use crate::attachment::ClientCapabilityLevel;
use crate::error::DaemonError;
use crate::local::{
    AttachToSessionRequest, DetachFromSessionRequest, LocalDaemonRequest, LocalDaemonResponse,
    SubmitPromptRequest, VoiceConversationCommand, VoiceConversationResult,
    VoiceConversationTarget,
};
use crate::runtime::command::KernelCommand;
use crate::runtime::state::PromptAnswer;
use crate::session::PromptSubmissionOutcome;
use crate::voice::conversation::{conversation_error, NewConversation, NewReadAloud};
use crate::voice_capabilities::{
    AgentPromptOutcomeHandler, AgentToolInvocation, AgentToolOutcome, LiveVoiceMode, LiveVoicePick,
    SpokenAgentToolBridge,
};

/// How long the live model waits for one agent turn before it tells the person the agent is still working.
const AGENT_ANSWER_TIMEOUT: Duration = Duration::from_secs(600);

impl CommandRouter {
    pub(super) async fn voice_conversation_request(
        &self,
        command: &KernelCommand,
        owner: &str,
        request: VoiceConversationCommand,
    ) -> Result<VoiceConversationResult, DaemonError> {
        let conversations = self.runtime_state.voice_conversations();
        match request {
            VoiceConversationCommand::Start { target } => {
                let conversation = self
                    .start_voice_conversation(command, owner, target)
                    .await?;
                Ok(VoiceConversationResult::Conversation { conversation })
            }
            VoiceConversationCommand::PushAudio {
                conversation_id,
                seq,
                pcm_base64,
            } => {
                conversations
                    .push_audio(owner, &conversation_id, seq, &pcm_base64)
                    .await?;
                Ok(VoiceConversationResult::AudioAccepted {
                    conversation_id,
                    seq,
                })
            }
            VoiceConversationCommand::SetSpeaker {
                conversation_id,
                speaker,
            } => Ok(VoiceConversationResult::Conversation {
                conversation: conversations.set_speaker(owner, &conversation_id, speaker)?,
            }),
            VoiceConversationCommand::ReadAloud { target } => {
                let agent_name = self
                    .runtime_state
                    .voice_conversation_agent_name(owner, &target)?;
                let voice = self.runtime_state.voice_service();
                let vault_open: Option<Box<dyn std::any::Any + Send + Sync>> =
                    if voice.selected_service() == crate::voice::VoiceProvider::Local {
                        None
                    } else {
                        Some(Box::new(
                            self.runtime_state
                                .ensure_vault_unlocked_for_command_context(
                                    command,
                                    Some(&target.session_id),
                                    Some(&target.agent_id),
                                    "voice_conversation",
                                )
                                .await
                                .map_err(|_| {
                                    conversation_error(
                                    "voice_conversation_vault_locked",
                                    "Unlock your kernel's Vault, then turn the speaker on again.",
                                )
                                })?,
                        ))
                    };
                let from_device_screen =
                    self.is_device_screen_caller(&command.caller, command.same_computer);
                let conversation = conversations
                    .start_read_aloud(NewReadAloud {
                        owner_id: owner.to_owned(),
                        from_device_screen,
                        target,
                        agent_name,
                        voice,
                        vault: Some(self.runtime_state.credential_vault_config()),
                        vault_open,
                    })
                    .await?;
                Ok(VoiceConversationResult::Conversation { conversation })
            }
            VoiceConversationCommand::End { conversation_id } => {
                conversations
                    .end(owner, &conversation_id, "You ended the conversation.")
                    .await?;
                Ok(VoiceConversationResult::Ended { conversation_id })
            }
            VoiceConversationCommand::List => Ok(VoiceConversationResult::Conversations {
                conversations: conversations.list(owner),
            }),
        }
    }

    async fn start_voice_conversation(
        &self,
        command: &KernelCommand,
        owner: &str,
        target: VoiceConversationTarget,
    ) -> Result<crate::local::VoiceConversationView, DaemonError> {
        let agent_name = self
            .runtime_state
            .voice_conversation_agent_name(owner, &target)?;
        let vault = self.runtime_state.credential_vault_config();
        let conversations = self.runtime_state.voice_conversations();
        let mut configured = conversations
            .sessions()
            .configured_duplex_providers(owner, Some(vault.clone()))
            .await?;
        let live_voice = self.runtime_state.voice_service().talk_live_voice(owner);
        // Only a locked Vault hides which keys exist: ask for the unlock then, and hold it while the session reads
        // its key. A person with no key is never asked; one who does not unlock talks on the step-by-step voices.
        let mut _unlocked = None;
        if configured.vault_locked && live_voice.mode == LiveVoiceMode::Auto {
            match self
                .runtime_state
                .ensure_vault_unlocked_for_command_context(
                    command,
                    Some(&target.session_id),
                    Some(&target.agent_id),
                    "voice_conversation",
                )
                .await
            {
                Ok(unlocked) => {
                    _unlocked = Some(unlocked);
                    configured = conversations
                        .sessions()
                        .configured_duplex_providers(owner, Some(vault.clone()))
                        .await?;
                }
                Err(_) => configured.provider_ids.clear(),
            }
        }
        let pick = match live_voice.pick(&configured.provider_ids) {
            LiveVoicePick::StepByStep { .. } if configured.vault_locked && _unlocked.is_none() => {
                LiveVoicePick::StepByStep {
                    reason: Some(
                        "Unlock your kernel's Vault to talk with the live voice.".to_owned(),
                    ),
                }
            }
            pick => pick,
        };
        let attached = self
            .person_component(
                command,
                LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
                    session_id: target.session_id.clone(),
                    client_id: "voice-conversation".into(),
                    capability_level: ClientCapabilityLevel::FullTerminal,
                }),
            )
            .await?;
        let LocalDaemonResponse::SessionAttached { attachment } = attached else {
            return Err(conversation_error(
                "voice_conversation_attach_failed",
                "The conversation could not join the agent's Room. Press Talk again.",
            ));
        };
        let asker = Arc::new(PromptTheAgent {
            router: self.clone(),
            command: command.clone(),
            attachment_id: attachment.id().to_owned(),
        });
        let handler: AgentPromptOutcomeHandler =
            Arc::new(move |invocation: AgentToolInvocation| {
                let asker = Arc::clone(&asker);
                Box::pin(async move {
                    asker
                        .ask(
                            &invocation.room_session_id,
                            &invocation.agent_id,
                            &invocation.prompt,
                        )
                        .await
                })
            });
        // The bridge keeps code, diffs and logs out of what is read aloud; `ask` ends its own wait first.
        let invoker = Arc::new(
            SpokenAgentToolBridge::from_outcome(handler)
                .with_timeout(AGENT_ANSWER_TIMEOUT + Duration::from_secs(5)),
        );
        let voice_service = self.runtime_state.voice_service();
        let from_device_screen =
            self.is_device_screen_caller(&command.caller, command.same_computer);
        let new = NewConversation {
            owner_id: owner.to_owned(),
            from_device_screen,
            target,
            agent_name,
            provider_id: String::new(),
            voice: None,
            vault: Some(vault),
            invoker,
        };
        let view = match pick {
            LiveVoicePick::Live { provider_id, voice } => {
                conversations
                    .start(NewConversation {
                        provider_id,
                        voice,
                        ..new
                    })
                    .await?
            }
            // No live voice: the same conversation on the step-by-step voices, with why.
            LiveVoicePick::StepByStep { reason } => {
                let transcriber = Arc::new(crate::calls::LocalCallTranscriber::for_phone_call(
                    self.runtime_state.dictation_service(),
                    owner,
                ));
                conversations
                    .start_step_by_step(
                        new,
                        reason
                            .unwrap_or_else(|| "Live voice is off in Settings → Voice.".to_owned()),
                        transcriber,
                        voice_service,
                    )
                    .await?
            }
        };
        if matches!(
            view.engine,
            crate::local::VoiceConversationEngine::Live { .. }
        ) {
            if let Some(mut events) =
                conversations.subscribe_history_mirror(owner, &view.conversation_id)
            {
                let state = self.runtime_state.clone();
                let session_id = view.target.session_id.clone();
                let agent_id = view.target.agent_id.clone();
                let conversation_id = view.conversation_id.clone();
                tokio::spawn(async move {
                    let mut last_sent = std::collections::HashMap::<u64, String>::new();
                    let mut turn_seq: u64 = 0;
                    let mut active_turn_prompt_id: Option<String> = None;
                    let mut voice_spoke = false;
                    let settle_open =
                        |active_turn_prompt_id: &mut Option<String>, voice_spoke: &mut bool| {
                            if let Some(prompt_id) = active_turn_prompt_id.take() {
                                state.settle_voice_conversation_turn(
                                    &session_id,
                                    &agent_id,
                                    &conversation_id,
                                    &prompt_id,
                                );
                            }
                            *voice_spoke = false;
                        };
                    loop {
                        match events.recv().await {
                            Ok(crate::local::VoiceConversationFeedEvent::Caption {
                                line,
                                speaker,
                                text,
                            }) => {
                                let turn_prompt_id = match speaker {
                                    crate::local::VoiceCaptionSpeaker::Person => {
                                        if voice_spoke {
                                            settle_open(
                                                &mut active_turn_prompt_id,
                                                &mut voice_spoke,
                                            );
                                        }
                                        if active_turn_prompt_id.is_none() {
                                            turn_seq += 1;
                                            active_turn_prompt_id = Some(format!(
                                                "voice:{conversation_id}:t{turn_seq}"
                                            ));
                                        }
                                        active_turn_prompt_id.clone().unwrap()
                                    }
                                    crate::local::VoiceCaptionSpeaker::Voice => {
                                        voice_spoke = true;
                                        if active_turn_prompt_id.is_none() {
                                            turn_seq += 1;
                                            active_turn_prompt_id = Some(format!(
                                                "voice:{conversation_id}:t{turn_seq}"
                                            ));
                                        }
                                        active_turn_prompt_id.clone().unwrap()
                                    }
                                };
                                let delta = match last_sent.get(&line) {
                                    Some(prev) => {
                                        text.strip_prefix(prev.as_str()).unwrap_or("").to_owned()
                                    }
                                    None => text.clone(),
                                };
                                last_sent.insert(line, text.clone());
                                state.record_voice_conversation_caption(
                                    &session_id,
                                    &agent_id,
                                    &conversation_id,
                                    &turn_prompt_id,
                                    line,
                                    speaker,
                                    &text,
                                    &delta,
                                );
                            }
                            Ok(crate::local::VoiceConversationFeedEvent::State {
                                state: crate::local::VoiceConversationState::Listening,
                                ..
                            }) if active_turn_prompt_id.is_some() => {
                                settle_open(&mut active_turn_prompt_id, &mut voice_spoke);
                            }
                            Ok(crate::local::VoiceConversationFeedEvent::Ended { .. })
                            | Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                settle_open(&mut active_turn_prompt_id, &mut voice_spoke);
                                break;
                            }
                            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        }
                    }
                });
            }
        }
        Ok(view)
    }
}

impl CommandRouter {
    /// One request made for the person inside their conversation, with their identity and full admission.
    async fn person_component(
        &self,
        command: &KernelCommand,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let component = KernelCommand::from_local_request_with_caller(
            format!(
                "{}:voice:{}",
                command.command_id,
                uuid::Uuid::new_v4().simple()
            ),
            command.source.clone(),
            command.caller.clone(),
            Some(command.correlation_id.clone()),
            Some(command.command_id.clone()),
            &request,
        );
        Box::pin(self.dispatch(component, request)).await
    }
}

/// `ask_chariox_agent` of a conversation: the request becomes the person's prompt to the agent from the
/// conversation's attachment, and the agent's answer to that prompt is what the live model hears back. Dropped with
/// the live session, it leaves the Room.
pub(super) struct PromptTheAgent {
    pub(super) router: CommandRouter,
    /// The person's Start request: who they are.
    pub(super) command: KernelCommand,
    pub(super) attachment_id: String,
}

impl Drop for PromptTheAgent {
    fn drop(&mut self) {
        let (router, command, attachment_id) = (
            self.router.clone(),
            self.command.clone(),
            self.attachment_id.clone(),
        );
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn(async move {
            let _ = router
                .person_component(
                    &command,
                    LocalDaemonRequest::DetachFromSession(DetachFromSessionRequest {
                        attachment_id,
                    }),
                )
                .await;
        });
    }
}

impl PromptTheAgent {
    pub(super) async fn ask(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &str,
    ) -> Result<AgentToolOutcome, DaemonError> {
        self.ask_with_timeout(session_id, agent_id, prompt, AGENT_ANSWER_TIMEOUT)
            .await
    }

    pub(super) async fn ask_with_timeout(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &str,
        timeout: Duration,
    ) -> Result<AgentToolOutcome, DaemonError> {
        let state = self.router.runtime_state();
        // Subscribe before submitting so the completion of a fast turn cannot be missed.
        let mut appended = state.durable_state_store().subscribe_appended_events();
        let submitted = self
            .router
            .person_component(
                &self.command,
                LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
                    session_id: session_id.to_owned(),
                    attachment_id: self.attachment_id.clone(),
                    target_agent_id: Some(agent_id.to_owned()),
                    prompt: prompt.to_owned(),
                    attachments: Vec::new(),
                }),
            )
            .await?;
        let prompt_id = match submitted {
            LocalDaemonResponse::PromptSubmitted {
                outcome:
                    PromptSubmissionOutcome::Started { prompt }
                    | PromptSubmissionOutcome::Queued { prompt },
                ..
            } => prompt.id().to_owned(),
            _ => {
                return Err(conversation_error(
                    "voice_conversation_prompt_refused",
                    "The agent did not take the request.",
                ))
            }
        };
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match state.completed_prompt_answer(session_id, agent_id, &prompt_id)? {
                PromptAnswer::Answered(text) => return Ok(AgentToolOutcome::in_pane(text)),
                PromptAnswer::EndedWithoutAnswer { last_words } => {
                    return Ok(match last_words {
                        Some(words) => AgentToolOutcome::in_pane(format!(
                            "The agent stopped before answering: {words}"
                        )),
                        None => {
                            AgentToolOutcome::spoken_only("The agent stopped without an answer.")
                        }
                    })
                }
                PromptAnswer::Pending => {}
            }
            // Any durable write may be the settlement of this turn; check again after each.
            match tokio::time::timeout_at(deadline, appended.recv()).await {
                Err(_) => {
                    return Ok(AgentToolOutcome::spoken_only(
                        "The agent is still working on it; the answer will be in its pane.",
                    ))
                }
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                    return Err(conversation_error(
                        "voice_conversation_kernel_stopping",
                        "The kernel is stopping.",
                    ))
                }
                Ok(_) => {}
            }
        }
    }
}
