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
use crate::voice::replies::{Piece, ReplySignal, SentenceSplitter};
use crate::voice::spoken::{prepare_spoken_text, DEFAULT_MAX_SPOKEN_CHARS};
use crate::voice_capabilities::{
    AgentToolInvoker, AgentToolOutcome, BoxFuture, LiveVoiceMode, LiveVoicePick,
    ToolInvocationOutcome, EMPTY_AGENT_REPLY_FALLBACK,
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
        let invoker: Arc<dyn AgentToolInvoker> = Arc::new(PromptTheAgent {
            router: self.clone(),
            command: command.clone(),
            attachment_id: attachment.id().to_owned(),
        });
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
            if let Some(events) =
                conversations.subscribe_history_mirror(owner, &view.conversation_id)
            {
                tokio::spawn(mirror_voice_history(
                    self.runtime_state.clone(),
                    view.target.session_id.clone(),
                    view.target.agent_id.clone(),
                    view.conversation_id.clone(),
                    events,
                ));
            }
        }
        Ok(view)
    }
}

pub(super) async fn mirror_voice_history(
    state: crate::runtime::state::KernelRuntimeState,
    session_id: String,
    agent_id: String,
    conversation_id: String,
    mut events: tokio::sync::broadcast::Receiver<crate::local::VoiceConversationFeedEvent>,
) {
    use crate::local::{VoiceCaptionSpeaker, VoiceConversationFeedEvent as Event};
    let mut lines = std::collections::HashMap::new();
    let mut turn_seq = 0u64;
    let mut active = None;
    let settle = |active: &mut Option<String>| {
        if let Some(prompt_id) = active.take() {
            state.settle_voice_conversation_turn(
                &session_id,
                &agent_id,
                &conversation_id,
                &prompt_id,
            );
        }
    };
    loop {
        match events.recv().await {
            Ok(Event::Caption {
                line,
                speaker,
                text,
            }) => {
                // A handed-off reply is already in the pane, so its readback never
                // reaches this feed. The person's next line starts a turn on its own.
                let (prompt_id, previous) = lines.entry(line).or_insert_with(|| {
                    if speaker == VoiceCaptionSpeaker::Person {
                        settle(&mut active);
                    }
                    let id = active.get_or_insert_with(|| {
                        turn_seq += 1;
                        format!("voice:{conversation_id}:t{turn_seq}")
                    });
                    (id.clone(), String::new())
                });
                let delta = text.strip_prefix(previous.as_str()).unwrap_or("");
                state.record_voice_conversation_caption(
                    &session_id,
                    &agent_id,
                    &conversation_id,
                    prompt_id,
                    line,
                    speaker,
                    &text,
                    delta,
                );
                *previous = text;
            }
            Ok(Event::State {
                state: crate::local::VoiceConversationState::Listening,
            }) => settle(&mut active),
            Ok(Event::Ended { .. }) | Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                settle(&mut active);
                break;
            }
            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
        }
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

fn spoken_answer_or_fallback(raw: &str) -> String {
    let spoken = prepare_spoken_text(raw, DEFAULT_MAX_SPOKEN_CHARS).text;
    if spoken.trim().is_empty() {
        EMPTY_AGENT_REPLY_FALLBACK.to_owned()
    } else {
        spoken
    }
}

fn emit_spoken_sentences(
    sentences: Vec<Piece>,
    on_sentence: Option<&tokio::sync::mpsc::UnboundedSender<String>>,
    streamed: &mut Vec<String>,
) {
    let Some(sender) = on_sentence else {
        return;
    };
    for sentence in sentences {
        let prose = sentence.words(DEFAULT_MAX_SPOKEN_CHARS);
        let text = prose.trim();
        if text.is_empty() {
            continue;
        }
        if sender.send(text.to_owned()).is_ok() {
            streamed.push(text.to_owned());
        }
    }
}

fn emit_spoken_text(
    raw: &str,
    on_sentence: Option<&tokio::sync::mpsc::UnboundedSender<String>>,
    streamed: &mut Vec<String>,
) {
    let Some(sender) = on_sentence else {
        return;
    };
    let prose = prepare_spoken_text(raw, DEFAULT_MAX_SPOKEN_CHARS);
    let text = prose.text.trim();
    if text.is_empty() {
        return;
    }
    if sender.send(text.to_owned()).is_ok() {
        streamed.push(text.to_owned());
    }
}

// A queued prompt may already be active by the time we read the previous turn's chunks.
fn reply_belongs_to_prompt(piece: &crate::voice::replies::ReplyText, prompt_id: &str) -> bool {
    piece.prompt_id.as_deref() == Some(prompt_id)
        && !piece
            .merge_key
            .as_deref()
            .is_some_and(|key| key.starts_with("voice:"))
}

fn normalize_spoken_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

enum StreamCoverage {
    Complete,
    MissingTail(String),
    Diverged,
}

fn stream_coverage(streamed: &[String], final_reply: &str, raw: &str) -> StreamCoverage {
    if streamed.is_empty() {
        return StreamCoverage::Diverged;
    }
    let spoken = normalize_spoken_whitespace(&streamed.join(" "));
    let target = normalize_spoken_whitespace(final_reply);
    if spoken == target {
        return StreamCoverage::Complete;
    }
    // Pre-tool sentences belong to earlier blocks while `completed_prompt_answer` returns only
    // the latest block: if the streamed transcript already ends with the final block, everything
    // was spoken once in order.
    if spoken
        .strip_suffix(&target)
        .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with(char::is_whitespace))
    {
        return StreamCoverage::Complete;
    }
    // Speech is budgeted per sentence. The tool result has one budget for the whole turn.
    if spoken.len() > target.len() {
        let full = normalize_spoken_whitespace(&prepare_spoken_text(raw, usize::MAX).text);
        if spoken == full
            || spoken
                .strip_suffix(&full)
                .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with(char::is_whitespace))
        {
            return StreamCoverage::Complete;
        }
    }
    if let Some(rest) = target.strip_prefix(&spoken) {
        if rest.is_empty() || rest.starts_with(char::is_whitespace) {
            let tail = rest.trim();
            if tail.is_empty() {
                return StreamCoverage::Complete;
            }
            return StreamCoverage::MissingTail(tail.to_owned());
        }
    }
    StreamCoverage::Diverged
}

impl AgentToolInvoker for PromptTheAgent {
    fn invoke_agent<'a>(
        &'a self,
        session_id: &'a str,
        agent_id: &'a str,
        prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>> {
        Box::pin(async move {
            Ok(self
                .ask_streaming_with_timeout(
                    session_id,
                    agent_id,
                    prompt,
                    None,
                    AGENT_ANSWER_TIMEOUT,
                )
                .await?
                .reply)
        })
    }

    fn invoke_agent_outcome<'a>(
        &'a self,
        session_id: &'a str,
        agent_id: &'a str,
        prompt: &'a str,
    ) -> BoxFuture<'a, Result<AgentToolOutcome, DaemonError>> {
        Box::pin(async move { self.ask(session_id, agent_id, prompt).await })
    }

    fn invoke_agent_streaming<'a>(
        &'a self,
        session_id: &'a str,
        agent_id: &'a str,
        prompt: &'a str,
        on_sentence: tokio::sync::mpsc::UnboundedSender<String>,
    ) -> BoxFuture<'a, Result<ToolInvocationOutcome, DaemonError>> {
        Box::pin(async move {
            self.ask_streaming(session_id, agent_id, prompt, Some(on_sentence))
                .await
        })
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
        let outcome = self
            .ask_streaming_with_timeout(session_id, agent_id, prompt, None, timeout)
            .await?;
        Ok(AgentToolOutcome {
            text: outcome.reply,
            stored_in_pane: outcome.stored_in_pane,
            cancelled: outcome.cancelled,
        })
    }

    async fn ask_streaming(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &str,
        on_sentence: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    ) -> Result<ToolInvocationOutcome, DaemonError> {
        self.ask_streaming_with_timeout(
            session_id,
            agent_id,
            prompt,
            on_sentence,
            AGENT_ANSWER_TIMEOUT,
        )
        .await
    }

    async fn ask_streaming_with_timeout(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &str,
        on_sentence: Option<tokio::sync::mpsc::UnboundedSender<String>>,
        timeout: Duration,
    ) -> Result<ToolInvocationOutcome, DaemonError> {
        let state = self.router.runtime_state();
        // Subscribe to both live reply chunks and durable settlement before submitting so neither
        // early sentences nor a fast completion can be missed.
        let mut replies = state.voice_service().replies().listen(session_id, agent_id);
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
        let mut splitter = SentenceSplitter::starting_early();
        let mut streamed_sentences: Vec<String> = Vec::new();
        let mut turn_cancelled = false;
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match state.completed_prompt_answer(session_id, agent_id, &prompt_id)? {
                PromptAnswer::Answered(text) => {
                    loop {
                        match replies.try_recv() {
                            Ok(piece) => {
                                if reply_belongs_to_prompt(&piece, &prompt_id) {
                                    match piece.signal {
                                        ReplySignal::Chunk => emit_spoken_sentences(
                                            splitter.pieces(&piece),
                                            on_sentence.as_ref(),
                                            &mut streamed_sentences,
                                        ),
                                        ReplySignal::BlockBoundary => emit_spoken_sentences(
                                            splitter.flush_finished_sentences(),
                                            on_sentence.as_ref(),
                                            &mut streamed_sentences,
                                        ),
                                        ReplySignal::TurnComplete => emit_spoken_sentences(
                                            splitter.finish_turn(),
                                            on_sentence.as_ref(),
                                            &mut streamed_sentences,
                                        ),
                                        ReplySignal::TurnCancelled => splitter.clear_unsaid(),
                                    }
                                }
                            }
                            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
                            Err(
                                tokio::sync::broadcast::error::TryRecvError::Empty
                                | tokio::sync::broadcast::error::TryRecvError::Closed,
                            ) => break,
                        }
                    }
                    let tail = splitter.finish_turn();
                    if !streamed_sentences.is_empty() {
                        emit_spoken_sentences(tail, on_sentence.as_ref(), &mut streamed_sentences);
                    }
                    let final_reply = spoken_answer_or_fallback(&text);
                    let coverage = stream_coverage(&streamed_sentences, &final_reply, &text);
                    let streamed_all = match coverage {
                        StreamCoverage::Complete => true,
                        StreamCoverage::MissingTail(missing) => {
                            let before = streamed_sentences.len();
                            emit_spoken_text(
                                &missing,
                                on_sentence.as_ref(),
                                &mut streamed_sentences,
                            );
                            streamed_sentences.len() > before
                        }
                        StreamCoverage::Diverged => false,
                    };
                    return Ok(ToolInvocationOutcome {
                        reply: final_reply,
                        streamed_all,
                        stored_in_pane: true,
                        cancelled: false,
                    });
                }
                PromptAnswer::EndedWithoutAnswer { last_words } => {
                    loop {
                        match replies.try_recv() {
                            Ok(piece) => {
                                if reply_belongs_to_prompt(&piece, &prompt_id) {
                                    match piece.signal {
                                        ReplySignal::TurnCancelled => {
                                            turn_cancelled = true;
                                            splitter.clear_unsaid();
                                        }
                                        _ if turn_cancelled => {}
                                        ReplySignal::Chunk => emit_spoken_sentences(
                                            splitter.pieces(&piece),
                                            on_sentence.as_ref(),
                                            &mut streamed_sentences,
                                        ),
                                        ReplySignal::BlockBoundary => emit_spoken_sentences(
                                            splitter.flush_finished_sentences(),
                                            on_sentence.as_ref(),
                                            &mut streamed_sentences,
                                        ),
                                        ReplySignal::TurnComplete => emit_spoken_sentences(
                                            splitter.finish_turn(),
                                            on_sentence.as_ref(),
                                            &mut streamed_sentences,
                                        ),
                                    }
                                }
                            }
                            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
                            Err(
                                tokio::sync::broadcast::error::TryRecvError::Empty
                                | tokio::sync::broadcast::error::TryRecvError::Closed,
                            ) => break,
                        }
                    }
                    if turn_cancelled
                        || state
                            .prompt_was_cancelled(session_id, agent_id, &prompt_id)
                            .unwrap_or(false)
                    {
                        splitter.clear_unsaid();
                        return Ok(ToolInvocationOutcome {
                            reply: String::new(),
                            streamed_all: true,
                            stored_in_pane: false,
                            cancelled: true,
                        });
                    }
                    if !streamed_sentences.is_empty() {
                        emit_spoken_sentences(
                            splitter.finish_turn(),
                            on_sentence.as_ref(),
                            &mut streamed_sentences,
                        );
                    }
                    let (msg, stored_in_pane) = match last_words {
                        Some(words) => {
                            let spoken = prepare_spoken_text(&words, DEFAULT_MAX_SPOKEN_CHARS).text;
                            if spoken.trim().is_empty() {
                                ("The agent stopped without an answer.".to_owned(), false)
                            } else {
                                (
                                    format!("The agent stopped before answering: {spoken}"),
                                    true,
                                )
                            }
                        }
                        None => ("The agent stopped without an answer.".to_owned(), false),
                    };
                    if !streamed_sentences.is_empty() {
                        if let Some(sender) = on_sentence.as_ref() {
                            let _ = sender.send(msg.clone());
                        }
                        return Ok(ToolInvocationOutcome {
                            reply: msg,
                            streamed_all: true,
                            stored_in_pane,
                            cancelled: false,
                        });
                    }
                    return Ok(ToolInvocationOutcome {
                        reply: msg,
                        streamed_all: false,
                        stored_in_pane,
                        cancelled: false,
                    });
                }
                PromptAnswer::Pending => {}
            }

            tokio::select! {
                biased;
                piece = replies.recv(), if on_sentence.is_some() => match piece {
                    Ok(piece) => {
                        if reply_belongs_to_prompt(&piece, &prompt_id) {
                            match piece.signal {
                                ReplySignal::TurnCancelled => {
                                    turn_cancelled = true;
                                    splitter.clear_unsaid();
                                }
                                _ if turn_cancelled => {}
                                ReplySignal::Chunk => emit_spoken_sentences(
                                    splitter.pieces(&piece),
                                    on_sentence.as_ref(),
                                    &mut streamed_sentences,
                                ),
                                ReplySignal::BlockBoundary => emit_spoken_sentences(
                                    splitter.flush_finished_sentences(),
                                    on_sentence.as_ref(),
                                    &mut streamed_sentences,
                                ),
                                ReplySignal::TurnComplete => emit_spoken_sentences(
                                    splitter.finish_turn(),
                                    on_sentence.as_ref(),
                                    &mut streamed_sentences,
                                ),
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {}
                },
                appended_res = tokio::time::timeout_at(deadline, appended.recv()) => match appended_res {
                    Err(_) => {
                        let msg = "The agent is still working on it; the answer will be in its pane.".to_owned();
                        if !streamed_sentences.is_empty() {
                            if let Some(sender) = on_sentence.as_ref() {
                                let _ = sender.send(msg.clone());
                            }
                            return Ok(ToolInvocationOutcome {
                                reply: msg,
                                streamed_all: true,
                                stored_in_pane: false,
                                cancelled: false,
                            });
                        }
                        return Ok(ToolInvocationOutcome {
                            reply: msg,
                            streamed_all: false,
                            stored_in_pane: false,
                            cancelled: false,
                        });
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
}

#[cfg(all(test, feature = "test-group-runtime"))]
mod tests {
    use std::task::{Context, Poll, Waker};

    use super::*;
    use crate::local::test_support::LocalRouterTestHarness;
    use crate::local::{
        AttachToSessionRequest, CancelActivePromptRequest, CompletePromptRequest,
        FocusAgentRequest, SubmitPromptRequest, VoiceConversationRequest,
    };
    use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};

    fn poll_once<F: std::future::Future>(fut: &mut std::pin::Pin<&mut F>) -> Poll<F::Output> {
        let mut cx = Context::from_waker(Waker::noop());
        fut.as_mut().poll(&mut cx)
    }

    fn setup_prompt_harness() -> (
        LocalRouterTestHarness,
        String,
        String,
        String,
        String,
        PromptTheAgent,
    ) {
        let harness = LocalRouterTestHarness::new();
        let req = harness.fixture_session_request("row2505-voice-conv");
        let session = harness.with_app_mut(|app| {
            crate::app::KernelSessionService::new(app)
                .create_session(req)
                .unwrap()
                .0
        });
        let session_id = session.id().to_owned();
        let agent_id = harness
            .spawn_workflow_test_agent(&session_id, "ada")
            .id()
            .to_owned();
        harness.launch_workflow_test_provider(&session_id, &agent_id);
        let provider_run_id = harness.with_app(|app| {
            app.providers()
                .get_run_for_agent(&session_id, &agent_id)
                .unwrap()
                .id()
                .to_owned()
        });
        let LocalDaemonResponse::SessionAttached { attachment } = harness
            .dispatch(LocalDaemonRequest::AttachToSession(
                AttachToSessionRequest {
                    session_id: session_id.clone(),
                    client_id: "talk-test".into(),
                    capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
                },
            ))
            .unwrap()
        else {
            panic!("expected SessionAttached");
        };
        let attachment_id = attachment.id().to_owned();
        let start_req = LocalDaemonRequest::VoiceConversation(VoiceConversationRequest {
            command: VoiceConversationCommand::List,
        });
        let command = KernelCommand::from_local_request_with_caller(
            "row2505-test-cmd",
            KernelCommandSource::LocalCli,
            KernelCaller::default()
                .with_connection_class(crate::local::KernelConnectionClass::Terminal),
            None,
            None,
            &start_req,
        );
        let invoker = PromptTheAgent {
            router: harness.router_for_test(),
            command,
            attachment_id: attachment_id.clone(),
        };
        (
            harness,
            session_id,
            agent_id,
            provider_run_id,
            attachment_id,
            invoker,
        )
    }

    fn write_agent_text(
        harness: &LocalRouterTestHarness,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        text: &str,
    ) {
        harness.with_app_mut(|app| {
            app.fan_out_output_for_agent(
                session_id,
                provider_run_id,
                Some(agent_id),
                crate::terminal::TerminalOutputKind::ProviderOutput,
                None,
                Vec::new(),
                text.as_bytes(),
            );
        });
    }

    fn wait_for_active_prompt<F: std::future::Future>(
        harness: &LocalRouterTestHarness,
        session_id: &str,
        agent_id: &str,
        fut: &mut std::pin::Pin<&mut F>,
    ) {
        for _ in 0..200 {
            assert!(
                harness
                    .block_on(async {
                        let p = poll_once(fut);
                        tokio::task::yield_now().await;
                        p
                    })
                    .is_pending(),
                "prompt must remain pending before agent writes"
            );
            let active = harness.with_app(|app| {
                app.sessions()
                    .get_session(session_id)
                    .is_ok_and(|s| s.active_prompt_for_agent(agent_id).is_some())
            });
            if active {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("prompt did not become active");
    }

    #[test]
    fn row2505_fully_streamed_long_answer_does_not_request_another_response() {
        let (harness, session_id, agent_id, provider_run_id, _, invoker) = setup_prompt_harness();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let fut = invoker.ask_streaming(&session_id, &agent_id, "Check all stations.", Some(tx));
        tokio::pin!(fut);
        wait_for_active_prompt(&harness, &session_id, &agent_id, &mut fut);

        let sentences: Vec<_> = (1..=12)
            .map(|n| format!("The train at station {n} is running on schedule today."))
            .collect();
        let answer = sentences.join(" ");
        write_agent_text(&harness, &session_id, &provider_run_id, &agent_id, &answer);
        harness
            .dispatch(LocalDaemonRequest::FocusAgent(FocusAgentRequest {
                session_id: session_id.clone(),
                agent_id: agent_id.clone(),
            }))
            .unwrap();
        harness
            .dispatch(LocalDaemonRequest::CompletePrompt(CompletePromptRequest {
                session_id: session_id.clone(),
            }))
            .unwrap();

        let outcome = harness.block_on(fut).unwrap();
        let spoken: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(spoken.join(" "), answer);
        assert!(outcome.reply.chars().count() <= DEFAULT_MAX_SPOKEN_CHARS);
        assert!(outcome.reply.len() < answer.len());
        assert!(outcome.streamed_all, "Talk would request a second answer");
    }

    #[test]
    fn row2505_lagged_stream_after_first_sentence_does_not_drop_unspoken_tail() {
        let (harness, session_id, agent_id, provider_run_id, _attachment_id, invoker) =
            setup_prompt_harness();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let fut = invoker.ask_streaming(
            &session_id,
            &agent_id,
            "Check the staging server status.",
            Some(tx),
        );
        tokio::pin!(fut);

        wait_for_active_prompt(&harness, &session_id, &agent_id, &mut fut);

        // Step 2: write sentence 1 and poll until it streams out.
        write_agent_text(
            &harness,
            &session_id,
            &provider_run_id,
            &agent_id,
            "First check is green. ",
        );
        let mut got_first = false;
        for _ in 0..50 {
            assert!(harness.block_on(async { poll_once(&mut fut) }).is_pending());
            if rx.try_recv().is_ok() {
                got_first = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(got_first, "sentence 1 must stream before completion");

        // Step 3: while ask_streaming is parked, write sentence 2, overflow replies broadcast
        // buffer (>1024) so replies genuinely lags past sentence 2, and complete the turn.
        write_agent_text(
            &harness,
            &session_id,
            &provider_run_id,
            &agent_id,
            "Second check found a warning.",
        );
        let state = harness.runtime_state();
        let voice = state.voice_service();
        let replies = voice.replies();
        for i in 0..1100 {
            replies.publish(
                &session_id,
                &agent_id,
                Some(&format!("voice:lag-{i}")),
                b"x",
                false,
            );
        }
        harness
            .dispatch(LocalDaemonRequest::FocusAgent(FocusAgentRequest {
                session_id: session_id.clone(),
                agent_id: agent_id.clone(),
            }))
            .unwrap();
        harness
            .dispatch(LocalDaemonRequest::CompletePrompt(CompletePromptRequest {
                session_id: session_id.clone(),
            }))
            .unwrap();

        let outcome = harness.block_on(fut).unwrap();
        let mut remaining_emitted = Vec::new();
        while let Ok(s) = rx.try_recv() {
            remaining_emitted.push(s);
        }
        let tail_spoken_via_stream = remaining_emitted
            .iter()
            .any(|s| s.contains("Second check found a warning."));
        assert!(
            tail_spoken_via_stream || !outcome.streamed_all,
            "lagged tail after sentence 1 must either be emitted on stream or leave streamed_all=false (outcome={outcome:?}, remaining={remaining_emitted:?})"
        );
    }

    #[test]
    fn row2505_ended_without_answer_ignores_voice_captions_in_replies() {
        let (harness, session_id, agent_id, _provider_run_id, attachment_id, invoker) =
            setup_prompt_harness();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let fut = invoker.ask_streaming(
            &session_id,
            &agent_id,
            "Summarize the release notes.",
            Some(tx),
        );
        tokio::pin!(fut);

        let mut prompt_id = None;
        for _ in 0..200 {
            assert!(harness
                .block_on(async {
                    let p = poll_once(&mut fut);
                    tokio::task::yield_now().await;
                    p
                })
                .is_pending());
            prompt_id = harness.with_app(|app| {
                app.sessions().get_session(&session_id).ok().and_then(|s| {
                    s.active_prompt_for_agent(&agent_id)
                        .map(|p| p.id().to_owned())
                })
            });
            if prompt_id.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let prompt_id = prompt_id.expect("prompt must become active");
        // Ensure ask_streaming has finished SubmitPrompt and parked at select!.
        assert!(harness.block_on(async { poll_once(&mut fut) }).is_pending());

        // Cancel active prompt and wait until durable state settles EndedWithoutAnswer while
        // ask_streaming stays parked. Then publish a "voice:" caption after TurnCancelled.
        harness
            .dispatch(LocalDaemonRequest::CancelActivePrompt(
                CancelActivePromptRequest {
                    session_id: session_id.clone(),
                    attachment_id: attachment_id.clone(),
                    target_agent_id: Some(agent_id.clone()),
                    expected_prompt_id: None,
                    expected_stop_ends: None,
                },
            ))
            .unwrap();
        let state = harness.runtime_state();
        for _ in 0..200 {
            if matches!(
                state.completed_prompt_answer(&session_id, &agent_id, &prompt_id),
                Ok(PromptAnswer::EndedWithoutAnswer { .. })
            ) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            matches!(
                state.completed_prompt_answer(&session_id, &agent_id, &prompt_id),
                Ok(PromptAnswer::EndedWithoutAnswer { .. })
            ),
            "prompt must settle EndedWithoutAnswer before publishing caption"
        );
        state.voice_service().replies().publish_for_prompt(
            &session_id,
            &agent_id,
            Some(&prompt_id),
            Some("voice:vc-1:t1"),
            b"Handover caption echoed during cancel. ",
            false,
        );

        let _outcome = harness.block_on(fut).unwrap();
        let mut emitted = Vec::new();
        while let Ok(s) = rx.try_recv() {
            emitted.push(s);
        }
        assert!(
            !emitted
                .iter()
                .any(|s| s.contains("Handover caption echoed during cancel.")),
            "EndedWithoutAnswer must ignore voice: captions in replies, got: {emitted:?}"
        );
    }

    #[test]
    fn row2505_queued_prompt_ignores_prior_turns_buffered_replies() {
        let (harness, session_id, agent_id, provider_run_id, attachment_id, invoker) =
            setup_prompt_harness();

        // Submit Prompt 1 so the agent is busy when Talk queues Prompt 2.
        let LocalDaemonResponse::PromptSubmitted {
            outcome: PromptSubmissionOutcome::Started { .. },
            ..
        } = harness
            .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
                session_id: session_id.clone(),
                attachment_id: attachment_id.clone(),
                target_agent_id: Some(agent_id.clone()),
                prompt: "Background check one.".into(),
                attachments: Vec::new(),
            }))
            .unwrap()
        else {
            panic!("expected Prompt 1 to start");
        };

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let fut = invoker.ask_streaming(
            &session_id,
            &agent_id,
            "Check the train schedule.",
            Some(tx),
        );
        tokio::pin!(fut);

        // Poll until Prompt 2 is queued and ask_streaming is parked.
        for _ in 0..200 {
            assert!(harness
                .block_on(async {
                    let p = poll_once(&mut fut);
                    tokio::task::yield_now().await;
                    p
                })
                .is_pending());
            let queued = harness.with_app(|app| {
                app.sessions().get_session(&session_id).is_ok_and(|s| {
                    s.queued_prompts_for_agent(&agent_id)
                        .is_some_and(|q| !q.is_empty())
                })
            });
            if queued {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        // While ask_streaming is parked: Prompt 1 writes output and completes, activating Prompt 2.
        write_agent_text(
            &harness,
            &session_id,
            &provider_run_id,
            &agent_id,
            "Prior turn sentence one. ",
        );
        harness
            .dispatch(LocalDaemonRequest::FocusAgent(FocusAgentRequest {
                session_id: session_id.clone(),
                agent_id: agent_id.clone(),
            }))
            .unwrap();
        harness
            .dispatch(LocalDaemonRequest::CompletePrompt(CompletePromptRequest {
                session_id: session_id.clone(),
            }))
            .unwrap();

        // Poll once now that Prompt 2 is active while Prompt 1's buffered chunk is still in replies.
        assert!(harness.block_on(async { poll_once(&mut fut) }).is_pending());

        // Now Prompt 2 writes its real answer and completes.
        write_agent_text(
            &harness,
            &session_id,
            &provider_run_id,
            &agent_id,
            "The next train leaves at nine.",
        );
        harness
            .dispatch(LocalDaemonRequest::CompletePrompt(CompletePromptRequest {
                session_id: session_id.clone(),
            }))
            .unwrap();

        let outcome = harness.block_on(fut).unwrap();
        let mut emitted = Vec::new();
        while let Ok(s) = rx.try_recv() {
            emitted.push(s);
        }
        assert!(
            !emitted
                .iter()
                .any(|s| s.contains("Prior turn sentence one.")),
            "queued prompt must not speak prior turn's buffered chunks: emitted={emitted:?}, outcome={outcome:?}"
        );
        assert!(
            emitted
                .iter()
                .any(|s| s.contains("The next train leaves at nine."))
                || !outcome.streamed_all,
            "Prompt 2's actual answer must be spoken: emitted={emitted:?}, outcome={outcome:?}"
        );
    }

    #[test]
    fn ask_streaming_block_boundary_flushes_pre_tool_sentence_and_cancel_stops_cleanly() {
        let (harness, session_id, agent_id, provider_run_id, attachment_id, invoker) =
            setup_prompt_harness();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let fut = invoker.ask_streaming(
            &session_id,
            &agent_id,
            "Check Friday afternoon on my calendar.",
            Some(tx),
        );
        tokio::pin!(fut);

        // Wait until the prompt is active and ask_streaming is parked on select!.
        let mut prompt_id = None;
        for _ in 0..200 {
            assert!(harness
                .block_on(async {
                    let p = poll_once(&mut fut);
                    tokio::task::yield_now().await;
                    p
                })
                .is_pending());
            prompt_id = harness.with_app(|app| {
                app.sessions().get_session(&session_id).ok().and_then(|s| {
                    s.active_prompt_for_agent(&agent_id)
                        .map(|p| p.id().to_owned())
                })
            });
            if prompt_id.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let prompt_id = prompt_id.expect("prompt must become active");

        // Pre-tool sentence without trailing space arrives, then a tool starts (BlockBoundary).
        write_agent_text(
            &harness,
            &session_id,
            &provider_run_id,
            &agent_id,
            "I'm looking at your Friday.",
        );
        harness
            .runtime_state()
            .voice_service()
            .replies()
            .publish_block_boundary_for_prompt(&session_id, &agent_id, Some(&prompt_id));

        let mut got_pre_tool = false;
        for _ in 0..100 {
            let _ = harness.block_on(async {
                let p = poll_once(&mut fut);
                tokio::task::yield_now().await;
                p
            });
            if let Ok(sentence) = rx.try_recv() {
                assert_eq!(sentence, "I'm looking at your Friday.");
                got_pre_tool = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            got_pre_tool,
            "pre-tool sentence must stream immediately on BlockBoundary before turn ends"
        );

        // Unsaid post-tool fragment arrives, then caller stops / hangs up (CancelActivePrompt).
        write_agent_text(
            &harness,
            &session_id,
            &provider_run_id,
            &agent_id,
            "Unsaid tail after hangup",
        );
        harness
            .dispatch(LocalDaemonRequest::CancelActivePrompt(
                CancelActivePromptRequest {
                    session_id: session_id.clone(),
                    attachment_id: attachment_id.clone(),
                    target_agent_id: Some(agent_id.clone()),
                    expected_prompt_id: None,
                    expected_stop_ends: None,
                },
            ))
            .unwrap();

        let outcome = harness.block_on(fut).unwrap();
        let mut remaining = Vec::new();
        while let Ok(sentence) = rx.try_recv() {
            remaining.push(sentence);
        }
        assert!(
            remaining.is_empty(),
            "a stopped turn must not speak an ended-without-answer notice or cancelled tail: {remaining:?}"
        );
        assert!(
            outcome.cancelled
                && outcome.reply.is_empty()
                && outcome.streamed_all
                && !outcome.stored_in_pane,
            "a stopped turn must not be taken for ended without an answer: {outcome:?}"
        );
    }

    #[test]
    fn ask_streaming_stopped_turn_without_pre_tool_speech_is_not_taken_for_ended_without_answer() {
        let (harness, session_id, agent_id, provider_run_id, attachment_id, invoker) =
            setup_prompt_harness();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let fut = invoker.ask_streaming(&session_id, &agent_id, "Check Monday morning.", Some(tx));
        tokio::pin!(fut);

        let mut prompt_id = None;
        for _ in 0..200 {
            assert!(harness
                .block_on(async {
                    let p = poll_once(&mut fut);
                    tokio::task::yield_now().await;
                    p
                })
                .is_pending());
            prompt_id = harness.with_app(|app| {
                app.sessions().get_session(&session_id).ok().and_then(|s| {
                    s.active_prompt_for_agent(&agent_id)
                        .map(|p| p.id().to_owned())
                })
            });
            if prompt_id.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let _prompt_id = prompt_id.expect("prompt must become active");

        write_agent_text(
            &harness,
            &session_id,
            &provider_run_id,
            &agent_id,
            "Partial thought before cancel",
        );
        harness
            .dispatch(LocalDaemonRequest::CancelActivePrompt(
                CancelActivePromptRequest {
                    session_id: session_id.clone(),
                    attachment_id: attachment_id.clone(),
                    target_agent_id: Some(agent_id.clone()),
                    expected_prompt_id: None,
                    expected_stop_ends: None,
                },
            ))
            .unwrap();

        let outcome = harness.block_on(fut).unwrap();
        let mut emitted = Vec::new();
        while let Ok(sentence) = rx.try_recv() {
            emitted.push(sentence);
        }
        assert!(
            emitted.is_empty(),
            "stopped turn must not emit any spoken sentence: {emitted:?}"
        );
        assert!(
            outcome.cancelled
                && outcome.reply.is_empty()
                && outcome.streamed_all
                && !outcome.stored_in_pane,
            "stopped turn must not return an EndedWithoutAnswer reply: {outcome:?}"
        );
    }

    #[test]
    fn stream_coverage_treats_pre_tool_sentence_plus_final_block_as_complete() {
        let streamed = vec![
            "I'm looking at your Friday.".to_owned(),
            "You have a design review at 2.".to_owned(),
        ];
        assert!(matches!(
            stream_coverage(
                &streamed,
                "You have a design review at 2.",
                "You have a design review at 2."
            ),
            StreamCoverage::Complete
        ));
    }
}
