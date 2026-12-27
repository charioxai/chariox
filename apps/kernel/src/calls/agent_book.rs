//! Agent calls in the call book: an agent answers or places a call under the person's instruction, talks through
//! the call's voice ([`super::agent_call`]), and ends it with a summary. The person can steer it or take the call.

use std::sync::Arc;

use crate::error::DaemonError;
use crate::local::{
    CallActor, CallAudioOwner, CallDirection, CallEndReason, CallHandler, CallSnapshot, CallState,
    CallTranscriptLine, CallVoiceMode,
};

use super::agent_call::{start_voice, AgentConversation, CallVoiceEngine, ConversationEnd};
use super::agent_loop::{CallAgentConfig, CallAudioDebugConfig};
use super::answering::{interrupt_error, AnswerInterrupt};
use super::book::{end, PlaceOutcome, TrackedCall};
use super::bridge::CallAudioUse;
use super::context::{CallContext, CallParty};
use super::emergency::{is_emergency_number, normalize_dial_number};
use super::live_voice::{live_voice_instructions, LiveCall, LiveStart, LiveVoiceBrief, Opening};
use super::modem::{ModemCallDirection, ModemCallState};
use super::opening::OpeningOf;
use super::{refuse, CallService};
use crate::voice_capabilities::{LiveVoicePick, LiveVoiceSettings};

/// The agent a call is handed to and what the person asked of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentBinding {
    /// The owner of the agent's Room: a live voice and call recognition use this person's choices and key.
    pub owner_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub instruction: String,
    /// The line the kernel says after the disclosure (the card's Screen it / Take a message / Say I'm busy).
    pub opening: Option<String>,
    /// The Room owner's live voice choice (Settings > Voice).
    pub live_voice: LiveVoiceSettings,
    /// Resolved owner identity, own numbers, matched peer, and contacts summary (row 1371).
    pub context: CallContext,
    /// Optional person-editable system prompt additions for this agent, composed after Chariox defaults (row 1281).
    pub system_prompt_additions: Option<String>,
}

pub(super) struct AgentCall {
    pub(super) conversation: Arc<AgentConversation>,
    voice: Option<std::thread::JoinHandle<()>>,
    /// Early live-voice connection opened while an outgoing call rings at the other end.
    preconnect: Option<OutgoingPreconnect>,
    /// An outgoing call's voice starts when the other side answers.
    greeting: String,
    /// The voice the call was planned with, until it starts.
    voice_plan: LiveVoicePick,
    owner_id: String,
    /// Context resolved for this call (used when an outgoing call's voice starts on answer).
    context: CallContext,
    /// Original agent binding kept so transient call-agent turn stalls can retry with full context.
    binding: AgentBinding,
    /// Person-editable system prompt additions captured at call bind (used when outgoing voice starts on answer).
    system_prompt_additions: Option<String>,
    /// The agent that asked for this call (`request_call`): it gets one message that says how the call ended.
    requester: Option<crate::local::CallRequester>,
    /// The person's own microphone was muted when they handed the call over: it is so again when they take it back.
    person_muted: bool,
}

/// The call audit's name of a live voice service.
fn live_service_name(provider_id: &str, stand_in: bool) -> String {
    let name = crate::voice_capabilities::voice_provider_descriptor(provider_id)
        .map(|descriptor| descriptor.display_name)
        .unwrap_or(provider_id);
    if stand_in {
        format!("{name} live voice (drill stand-in)")
    } else {
        format!("{name} live voice")
    }
}

/// The agent whose own request placed a call, as this kernel knows it and not as the request names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CallAsker {
    Here {
        agent_id: String,
    },
    /// An agent of another of the owner's kernels, by the grant that kernel gave its run.
    There {
        kernel: String,
        grant_id: String,
    },
}

/// The kernel remembers who asked for this many calls, the newest ones.
const MAX_ASKED_CALLS: usize = 64;

/// What the agent's `hang_up` found.
pub enum AgentHangUp {
    /// The agent ended the call.
    Ended(Box<CallSnapshot>),
    /// The call had already ended; only the summary is new.
    AlreadyEnded,
}

fn agent_handler(binding: &AgentBinding) -> CallHandler {
    CallHandler::Agent {
        session_id: binding.session_id.clone(),
        agent_id: binding.agent_id.clone(),
        instruction: binding.instruction.clone(),
    }
}

/// The audit of the voice a call actually talks through.
struct VoiceAudit {
    mode: CallVoiceMode,
    services: Vec<String>,
    fallback: Option<String>,
}

impl VoiceAudit {
    fn cascade(services: Vec<String>, fallback: Option<String>) -> Self {
        Self {
            mode: CallVoiceMode::Cascade,
            services,
            fallback,
        }
    }

    fn apply(self, snapshot: &mut CallSnapshot) {
        snapshot.audit.voice_mode = self.mode;
        snapshot.audit.voice_services = self.services;
        snapshot.audit.voice_fallback = self.fallback;
    }
}

/// One step of a call between the person and the agent, for the times between them: no words, no numbers.
pub(crate) fn log_step(call_id: &str, step: &'static str) {
    crate::logging::info_with_fields(
        "calls.handover",
        step,
        serde_json::json!({ "call_id": call_id }),
    );
}

fn bind(snapshot: &mut CallSnapshot, binding: &AgentBinding) {
    snapshot.handler = agent_handler(binding);
    snapshot.audio_owner = Some(CallAudioOwner::Agent);
    snapshot.audit.instruction = Some(binding.instruction.clone());
    snapshot.audit.system_prompt_version =
        Some(super::system_prompt::CALL_AGENT_DEFAULT_PROMPT_VERSION.to_owned());
    if snapshot.contact_name.is_none() {
        snapshot.contact_name = binding.context.peer_display_name().map(str::to_owned);
    }
    crate::logging::info_with_fields(
        "calls.agent",
        "bound call agent with system prompt version",
        serde_json::json!({
            "call_id": snapshot.call_id,
            "agent_id": binding.agent_id,
            "system_prompt_version": super::system_prompt::CALL_AGENT_DEFAULT_PROMPT_VERSION,
            "has_prompt_additions": binding
                .system_prompt_additions
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty()),
        }),
    );
}

/// How long the agent's voice may take to start when the person hands over a call (row 1802).
pub(super) const HAND_OVER_LIMIT: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 2 } else { 5 });

/// How long an outgoing call's early live-voice connection may stay open while ringing before closing.
pub(super) const OUTGOING_PRECONNECT_LIMIT: std::time::Duration =
    std::time::Duration::from_secs(60);

/// An outgoing agent call's early live-voice connection opened while ringing at the other end.
struct OutgoingPreconnect {
    cancel: tokio::sync::watch::Sender<bool>,
    claim: Option<tokio::sync::oneshot::Sender<tokio::sync::oneshot::Sender<Option<LiveCall>>>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl OutgoingPreconnect {
    async fn close(mut self) {
        let _ = self.cancel.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }

    async fn claim(mut self) -> Option<LiveCall> {
        let Some(claim_tx) = self.claim.take() else {
            self.close().await;
            return None;
        };
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        if claim_tx.send(reply_tx).is_err() {
            if let Some(task) = self.task.take() {
                let _ = task.await;
            }
            return None;
        }
        let claimed = reply_rx.await.ok().flatten();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
        claimed
    }
}

impl Drop for OutgoingPreconnect {
    fn drop(&mut self) {
        let _ = self.cancel.send(true);
    }
}

async fn wait_cancelled(cancel_rx: &mut tokio::sync::watch::Receiver<bool>) {
    let _ = cancel_rx.wait_for(|cancelled| *cancelled).await;
}

/// One hand-over of a call at a time, from the press until the agent has the call or could not start.
struct HandingOver<'a>(&'a CallService, String);

impl<'a> HandingOver<'a> {
    fn begin(service: &'a CallService, call_id: &str) -> Result<Self, DaemonError> {
        let mut calls = service
            .handing_over
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !calls.insert(call_id.to_owned()) {
            return Err(refuse(
                "call_busy",
                "Your agent is already being connected.",
                true,
            ));
        }
        Ok(Self(service, call_id.to_owned()))
    }
}

impl Drop for HandingOver<'_> {
    fn drop(&mut self) {
        self.0
            .handing_over
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.1);
    }
}

/// The agent takes over a connected call the person talks on.
fn can_hand_over(call: &CallSnapshot) -> Result<(), DaemonError> {
    if call
        .number
        .as_deref()
        .is_some_and(|number| is_emergency_number(number, &[]))
    {
        return Err(refuse(
            "call_emergency",
            "An emergency call stays with you.",
            false,
        ));
    }
    match (&call.state, &call.handler) {
        (CallState::Active, CallHandler::Person) => Ok(()),
        (CallState::Active, CallHandler::Agent { .. } | CallHandler::AutoAnswer) => Err(refuse(
            "call_already_agent",
            "Your agent is already on this call.",
            false,
        )),
        (CallState::Dialing | CallState::RingingOut, _) => Err(refuse(
            "call_not_active",
            "Wait until the call connects, then your agent can take over.",
            false,
        )),
        _ => Err(refuse(
            "call_not_active",
            "Your agent can only take over a call that is connected.",
            false,
        )),
    }
}

fn greeting(direction: CallDirection, opening: Option<&str>, context: &CallContext) -> String {
    with_opening(context.disclosure(direction), opening)
}

fn with_opening(disclosure: String, opening: Option<&str>) -> String {
    match opening {
        Some(line) if !line.trim().is_empty() => format!("{disclosure} {}", line.trim()),
        _ => disclosure,
    }
}

impl CallService {
    fn agent_busy(&self) -> Result<(), DaemonError> {
        let calls = self
            .agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if calls
            .values()
            .any(|call| call.conversation.ended().is_none())
        {
            return Err(refuse(
                "call_agent_busy",
                "An agent is already on a call; one agent call at a time.",
                false,
            ));
        }
        Ok(())
    }

    fn new_conversation(
        &self,
        call_id: &str,
        binding: &AgentBinding,
        plan: &LiveVoicePick,
    ) -> Arc<AgentConversation> {
        let changes = Arc::clone(&self.changes);
        let conversation = AgentConversation::new(
            call_id.to_string(),
            binding.session_id.clone(),
            binding.agent_id.clone(),
            binding.instruction.clone(),
            Box::new(move || changes.record_change()),
        );
        conversation.set_live(matches!(plan, LiveVoicePick::Live { .. }));
        conversation
    }

    /// Starts the planned live voice: it connects and starts its opening line. A voice that cannot talk leaves the
    /// call to the phone's own voice, with the reason. `ready` is the opening line's sound when the phone has it: the
    /// phone says it, and nothing waits for the voice to connect.
    async fn start_engine(
        &self,
        call_id: &str,
        conversation: &Arc<AgentConversation>,
        plan: LiveVoicePick,
        ready: Option<Vec<u8>>,
        brief: LiveVoiceBrief<'_>,
        owner_id: &str,
    ) -> (CallVoiceEngine, VoiceAudit) {
        let (provider_id, voice) = match plan {
            LiveVoicePick::StepByStep { reason } => {
                return (
                    CallVoiceEngine::Cascade,
                    VoiceAudit::cascade(self.local_voice_services(), reason),
                )
            }
            LiveVoicePick::Live { provider_id, voice } => (provider_id, voice),
        };
        let instructions = live_voice_instructions(&LiveVoiceBrief {
            greeting_said: ready.is_some(),
            ..brief
        });
        let audit = |stand_in| VoiceAudit {
            mode: CallVoiceMode::Duplex,
            services: vec![live_service_name(&provider_id, stand_in)],
            fallback: None,
        };
        if let (Some(pcm), Some(service)) = (ready, self.me.upgrade()) {
            let stand_in = self.live_voice.sessions.endpoint_overridden(&provider_id);
            let audit = audit(stand_in);
            let (call_id, conversation, owner_id) = (
                call_id.to_owned(),
                Arc::clone(conversation),
                owner_id.to_owned(),
            );
            let connecting = tokio::spawn(async move {
                service
                    .connect_live_voice(
                        &call_id,
                        &conversation,
                        &owner_id,
                        &provider_id,
                        voice,
                        &instructions,
                        false,
                    )
                    .await
            });
            let opening = Opening {
                text: brief.greeting.to_owned(),
                pcm,
                connecting,
            };
            return (CallVoiceEngine::Live(LiveStart::Opening(opening)), audit);
        }
        let started = self
            .connect_live_voice(
                call_id,
                conversation,
                owner_id,
                &provider_id,
                voice,
                &instructions,
                true,
            )
            .await;
        match started {
            Ok(live) => {
                let audit = audit(live.stand_in);
                (CallVoiceEngine::Live(LiveStart::Talking(live)), audit)
            }
            Err(reason) => {
                crate::logging::warn_with_fields(
                    "calls.voice",
                    "the live voice could not start; the call uses this phone's voice",
                    serde_json::json!({ "call_id": call_id, "reason": reason }),
                );
                let note = super::live_voice::fallback_on_start_note(&reason);
                // An outgoing call's agent was briefed for the live voice when it dialed; an incoming call's agent
                // is briefed after this, for the voice the call really has.
                conversation.live_voice_failed(&note, !brief.incoming);
                (
                    CallVoiceEngine::Cascade,
                    VoiceAudit::cascade(self.local_voice_services(), Some(note)),
                )
            }
        }
    }

    /// Connects the live voice, again after a failure that may pass. With `opens` it also starts its opening line.
    #[allow(clippy::too_many_arguments)]
    async fn connect_live_voice(
        &self,
        call_id: &str,
        conversation: &Arc<AgentConversation>,
        owner_id: &str,
        provider_id: &str,
        voice: Option<String>,
        instructions: &str,
        opens: bool,
    ) -> Result<LiveCall, String> {
        let backoffs = &self.live_voice.start_retry_backoffs;
        let max_attempts = backoffs.len() + 1;
        let mut attempt = 0;
        loop {
            let result = match self
                .live_voice
                .connect(
                    conversation,
                    owner_id,
                    provider_id,
                    voice.clone(),
                    instructions.to_owned(),
                )
                .await
            {
                Ok(mut live) if opens => live.open().await.map(|()| live),
                Ok(live) => Ok(live),
                Err(error) => Err(super::live_voice::reason(&error)),
            };
            let reason = match result {
                Ok(live) => {
                    if attempt > 0 {
                        crate::logging::info_with_fields(
                            "calls.voice",
                            "live voice started after transient retry",
                            serde_json::json!({
                                "call_id": call_id,
                                "attempt": attempt + 1,
                                "max_attempts": max_attempts,
                            }),
                        );
                    }
                    return Ok(live);
                }
                Err(reason) => reason,
            };
            let over = || conversation.ended().is_some() || conversation.cancelled();
            if attempt >= backoffs.len()
                || !super::live_voice::is_retryable_start_error(&reason)
                || over()
            {
                return Err(reason);
            }
            let backoff = backoffs[attempt];
            attempt += 1;
            crate::logging::warn_with_fields(
                "calls.voice",
                "live voice start failed transiently; retrying",
                serde_json::json!({
                    "call_id": call_id,
                    "attempt": attempt,
                    "max_attempts": max_attempts,
                    "backoff_ms": backoff.as_millis() as u64,
                    "reason": reason,
                }),
            );
            tokio::time::sleep(backoff).await;
            if over() {
                return Err(reason);
            }
        }
    }

    /// The person talks on this call and may hand it over: the agent's first words are made now, unless they are
    /// ready. It stops by itself when the hand-over comes first. Nothing about the call leaves the phone.
    pub fn prepare_hand_over(&self, bindings: Vec<AgentBinding>) {
        let Some(service) = self.me.upgrade() else {
            return;
        };
        let mut preparing = self
            .preparing
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if preparing.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        let task = tokio::spawn(async move {
            for binding in bindings {
                let text = with_opening(
                    binding.context.hand_over_disclosure(),
                    binding.opening.as_deref(),
                );
                if let Err(reason) = service.make_opening(&binding, text).await {
                    crate::logging::info_with_fields(
                        "calls.voice",
                        "the agent's first words are not ready",
                        serde_json::json!({ "reason": reason }),
                    );
                    return;
                }
            }
        });
        *preparing = Some(task.abort_handle());
    }

    async fn make_opening(&self, binding: &AgentBinding, text: String) -> Result<(), String> {
        let plan = self
            .plan_call_voice(&binding.owner_id, &binding.live_voice)
            .await
            .map_err(|error| super::live_voice::reason(&error))?;
        let done = match &plan {
            LiveVoicePick::Live { provider_id, voice } => {
                let opening = OpeningOf {
                    owner_id: &binding.owner_id,
                    provider_id,
                    voice: voice.as_deref(),
                    text: &text,
                };
                if self.openings.get(opening).is_some() {
                    return Ok(());
                }
                let pcm = self.live_voice.make_opening(opening).await?;
                self.openings.put(opening, &pcm)
            }
            LiveVoicePick::StepByStep { .. } => {
                let kit = Arc::clone(&self.voice_kit);
                tokio::task::spawn_blocking(move || kit.prepare(&text))
                    .await
                    .map_err(|error| error.to_string())?
            }
        };
        done.map_err(|error| super::live_voice::reason(&error))
    }

    /// The kept sound of the agent's first words; without it a voice being made for it gives way to the call.
    fn ready_opening(
        &self,
        binding: &AgentBinding,
        plan: &LiveVoicePick,
        text: &str,
    ) -> Option<Vec<u8>> {
        let LiveVoicePick::Live { provider_id, voice } = plan else {
            return None;
        };
        let ready = self.openings.get(OpeningOf {
            owner_id: &binding.owner_id,
            provider_id,
            voice: voice.as_deref(),
            text,
        });
        // A voice service serves few sessions at once: the call comes first.
        if let Some(task) = self
            .preparing
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            task.abort();
        }
        ready
    }

    /// Opens the call's voice on its bridge and starts the conversation with the disclosure, on the started engine.
    async fn open_voice(
        &self,
        tracked: &TrackedCall,
        conversation: &Arc<AgentConversation>,
        greeting: String,
        engine: CallVoiceEngine,
        owner_id: &str,
        context: &CallContext,
    ) -> Result<std::thread::JoinHandle<()>, DaemonError> {
        let opened = self.open_parts(tracked, conversation, owner_id).await;
        let (parts, config) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                engine.close().await;
                return Err(error);
            }
        };
        self.start_voice_with_parts(
            tracked,
            conversation,
            greeting,
            engine,
            context,
            parts,
            config,
        )
    }

    fn start_voice_with_parts(
        &self,
        tracked: &TrackedCall,
        conversation: &Arc<AgentConversation>,
        greeting: String,
        engine: CallVoiceEngine,
        context: &CallContext,
        mut parts: super::agent_call::CallVoiceParts,
        config: CallAgentConfig,
    ) -> Result<std::thread::JoinHandle<()>, DaemonError> {
        let (me, call_id, runtime) = (
            self.me.clone(),
            tracked.snapshot.call_id.clone(),
            tokio::runtime::Handle::current(),
        );
        let on_fallback = {
            let (me, call_id) = (me.clone(), call_id.clone());
            Box::new(move |reason: String| {
                if let Some(service) = me.upgrade() {
                    service.live_voice_stopped(&call_id, reason);
                }
            })
        };
        let on_disclosure_played = {
            let (me, call_id) = (me.clone(), call_id.clone());
            Box::new(move || {
                if let Some(service) = me.upgrade() {
                    service.mark_disclosure_played(&call_id);
                }
            })
        };
        let on_exit = Box::new(move || {
            runtime.spawn(async move {
                if let Some(service) = me.upgrade() {
                    service.voice_ended(&call_id).await;
                }
            });
        });
        conversation.set_muted(tracked.snapshot.audio.muted);
        if let (Some(check), CallParty::Owner) = (parts.voice_check.take(), &context.party) {
            conversation.watch_caller_voice(check, context.owner_label());
        }
        start_voice(
            Arc::clone(conversation),
            parts,
            config,
            greeting,
            engine,
            on_fallback,
            on_disclosure_played,
            on_exit,
        )
    }

    /// The call's bridge streams and the voice loop's settings.
    async fn open_parts(
        &self,
        tracked: &TrackedCall,
        conversation: &Arc<AgentConversation>,
        owner_id: &str,
    ) -> Result<(super::agent_call::CallVoiceParts, CallAgentConfig), DaemonError> {
        let handle = self
            .lock()
            .active_calls
            .get(&(tracked.modem_id.clone(), tracked.modem_call_id.clone()))
            .and_then(|active| active.bridge.clone())
            .ok_or_else(|| {
                refuse(
                    "calls_voice_unavailable",
                    "The call has no call audio.",
                    false,
                )
            })?;
        // Re-arm in-call DSP switches on the live active voice session BEFORE opening capture/sink
        // or playing the agent's first word, so a speaker toggle while dialling/ringing cannot
        // leave in-call playback/record on a stale voice session and the first word is never cut.
        // Do not hold `audio_ops` across `on_call_active()` / `reopen_voice()`: `take_over` and
        // `hangup` acquire `audio_ops` and must preempt an unresponsive chip immediately; the DSP
        // bridge serializes post-reopen mixer writes under its `active` lock.
        {
            let bridge = Arc::clone(&self.bridge);
            let modem_call_id = tracked.modem_call_id.clone();
            let rearmed =
                tokio::task::spawn_blocking(move || bridge.on_call_active(&modem_call_id))
                    .await
                    .map_err(|error| {
                        refuse("calls_audio_incall_unverified", error.to_string(), true)
                    })
                    .and_then(|res| res);
            if let Err(error) = rearmed {
                crate::logging::warn_with_fields(
                    "calls.audio",
                    "in-call audio re-arm before first reply failed",
                    serde_json::json!({
                        "call_id": tracked.snapshot.call_id,
                        "modem_call_id": tracked.modem_call_id,
                        "error": error.to_string(),
                    }),
                );
            }
        }
        if conversation.ended().is_some() {
            return Err(refuse("call_ended", "The agent left the call.", false));
        }
        let (uplink_sample_rate_hz, uplink_channels) = (handle.sample_rate_hz, handle.channels);
        let (open_done_tx, open_done_rx) = tokio::sync::watch::channel(false);
        let call_id = tracked.snapshot.call_id.clone();
        self.pending_voice_opens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(call_id.clone(), open_done_rx);
        let me = self.me.clone();
        let kit = Arc::clone(&self.voice_kit);
        let owner = owner_id.to_owned();
        let (parts_tx, parts_rx) = tokio::sync::oneshot::channel();
        tokio::task::spawn_blocking(move || {
            struct ClearPendingOpen {
                me: std::sync::Weak<CallService>,
                call_id: String,
                done: tokio::sync::watch::Sender<bool>,
            }
            impl Drop for ClearPendingOpen {
                fn drop(&mut self) {
                    let _ = self.done.send(true);
                    if let Some(service) = self.me.upgrade() {
                        service
                            .pending_voice_opens
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .remove(&self.call_id);
                    }
                }
            }
            let _clear = ClearPendingOpen {
                me,
                call_id,
                done: open_done_tx,
            };
            let result = kit.open(&handle, &owner);
            // If `open_parts` was cancelled, `send` fails and drops `result` (including any opened
            // bridge streams) before `_clear` notifies a waiting remote take-over.
            let _ = parts_tx.send(result);
        });
        let mut parts = parts_rx.await.map_err(|_| {
            refuse(
                "calls_voice_unavailable",
                "The call audio worker stopped.",
                true,
            )
        })??;
        if let Some((arecord_binary, uplink_pcm)) =
            self.bridge.uplink_proof_device(&tracked.modem_call_id)
        {
            let cancelled = conversation.cancelled_flag();
            let runtime = tokio::runtime::Handle::current();
            let recover_me = self.me.clone();
            let recover_bridge = Arc::clone(&self.bridge);
            let recover_call_id = tracked.snapshot.call_id.clone();
            let recover_modem_id = tracked.modem_call_id.clone();
            let recover_cancelled = Arc::clone(&cancelled);
            let recover: super::uplink_proof::UplinkRecoverFn =
                Arc::new(move |attempt, on_done| {
                    let me = recover_me.clone();
                    let bridge = Arc::clone(&recover_bridge);
                    let call_id = recover_call_id.clone();
                    let modem_call_id = recover_modem_id.clone();
                    let cancelled = Arc::clone(&recover_cancelled);
                    runtime.spawn(async move {
                        let started = std::time::Instant::now();
                        let mut reopened = false;
                        if !cancelled.load(std::sync::atomic::Ordering::Acquire) {
                            if let Some(service) = me.upgrade() {
                                // Do not hold `audio_ops` across `recover_silent_uplink()` /
                                // `reopen_voice()` so `take_over` and `hangup` never wait on an
                                // unresponsive chip; the DSP bridge serializes post-reopen mixer
                                // writes under its `active` lock.
                                let still_active = !cancelled
                                    .load(std::sync::atomic::Ordering::Acquire)
                                    && service.open_call(&call_id).is_some_and(|call| {
                                        call.state == CallState::Active
                                            && matches!(call.handler, CallHandler::Agent { .. })
                                            && !call.audio.muted
                                    });
                                if still_active {
                                    let bridge = Arc::clone(&bridge);
                                    let blocking_modem_call_id = modem_call_id.clone();
                                    match tokio::task::spawn_blocking(move || {
                                        bridge.recover_silent_uplink(&blocking_modem_call_id)
                                    })
                                    .await
                                    {
                                        Ok(Ok(ok)) => reopened = ok,
                                        Ok(Err(error)) => {
                                            crate::logging::warn_with_fields(
                                                "calls.audio",
                                                "silent uplink recovery reopen failed",
                                                serde_json::json!({
                                                    "call_id": call_id,
                                                    "modem_call_id": modem_call_id,
                                                    "attempt": attempt,
                                                    "error": error.to_string(),
                                                }),
                                            );
                                        }
                                        Err(error) => {
                                            crate::logging::warn_with_fields(
                                                "calls.audio",
                                                "silent uplink recovery task failed",
                                                serde_json::json!({
                                                    "call_id": call_id,
                                                    "modem_call_id": modem_call_id,
                                                    "attempt": attempt,
                                                    "error": error.to_string(),
                                                }),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        on_done(reopened, started.elapsed().as_millis() as u64);
                    });
                });
            let dead_conversation = Arc::clone(conversation);
            let on_dead: super::uplink_proof::UplinkDeadFn = Arc::new(move |state_text| {
                dead_conversation.mark_uplink_silent(state_text);
            });
            parts.sink = super::uplink_proof::wrap_with_alsa_tap(
                tracked.snapshot.call_id.clone(),
                tracked.modem_call_id.clone(),
                parts.sink,
                &arecord_binary,
                &uplink_pcm,
                uplink_sample_rate_hz,
                uplink_channels,
                Arc::clone(&self.bridge),
                cancelled,
                recover,
                on_dead,
            );
        }
        let direction = match tracked.snapshot.direction {
            CallDirection::Incoming => ModemCallDirection::Incoming,
            CallDirection::Outgoing => ModemCallDirection::Outgoing,
        };
        let mut config = CallAgentConfig::new(
            tracked.modem_call_id.clone(),
            tracked.modem_id.clone(),
            tracked.snapshot.number.clone().unwrap_or_default(),
            direction,
            parts.voice_dir.clone(),
        );
        config.max_call_duration_secs = self.policy().max_call_duration_secs;
        config.audio_debug = CallAudioDebugConfig::from_env_for_call(&tracked.snapshot.call_id);
        Ok((parts, config))
    }

    /// Waits for any cancelled `open_parts` worker on this call to finish and drop its bridge
    /// streams before remote audio opens streams on the same live bridge handle.
    pub(super) async fn wait_for_pending_voice_open(&self, call_id: &str) {
        let rx = self
            .pending_voice_opens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(call_id)
            .cloned();
        let Some(mut rx) = rx else {
            return;
        };
        if *rx.borrow_and_update() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                break;
            }
        }
    }

    /// Records that the agent's voice actually began speaking on the line.
    fn mark_disclosure_played(&self, call_id: &str) {
        let mut changed = false;
        if let Some(open) = self.lock().calls.get_mut(call_id) {
            if !open.snapshot.audit.disclosure_played {
                open.snapshot.audit.disclosure_played = true;
                changed = true;
            }
        }
        if changed {
            self.changes.record_change();
        }
    }

    /// The live voice failed during the call and the cascade took over: the record says so, with the reason.
    fn live_voice_stopped(&self, call_id: &str, reason: String) {
        let local = self.local_voice_services();
        if let Some(open) = self.lock().calls.get_mut(call_id) {
            let mut services = open.snapshot.audit.voice_services.clone();
            services.extend(local);
            VoiceAudit {
                mode: CallVoiceMode::Cascade,
                services,
                fallback: Some(reason),
            }
            .apply(&mut open.snapshot);
        }
        self.changes.record_change();
    }

    /// The call's voice loop stopped. Unless a hang-up or take-over ended the agent's part first, the agent can no
    /// longer talk: its waiting `speak` returns `ended`, and the kernel hangs up (the call audio path is given back).
    pub(super) async fn voice_ended(&self, call_id: &str) {
        let Some(conversation) = self.conversation(call_id) else {
            return;
        };
        if conversation.ended().is_some() {
            return;
        }
        // Marked before the agent is woken: its summary waits until the ended record is queued.
        conversation.begin_teardown();
        struct TornDown<'a>(&'a AgentConversation);
        impl Drop for TornDown<'_> {
            fn drop(&mut self) {
                self.0.teardown_done();
            }
        }
        let _torn_down = TornDown(&conversation);
        conversation.end(ConversationEnd::CallEnded);
        crate::logging::warn_with_fields(
            "calls.voice",
            "the agent's voice stopped; the kernel hangs up the call",
            serde_json::json!({ "call_id": call_id }),
        );
        let Ok(tracked) = self.begin_action(call_id, |call| match call.state {
            CallState::Active => Ok(()),
            _ => Err(refuse("call_not_active", "The call is not active.", false)),
        }) else {
            return;
        };
        let agent_id = conversation.agent_id.clone();
        match self
            .end_tracked(
                call_id,
                tracked,
                CallEndReason::VoiceStopped,
                CallActor::Agent { agent_id },
            )
            .await
        {
            Ok(ended) => {
                self.unpublished
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(ended);
                self.changes.record_change();
            }
            Err(error) => crate::logging::warn_with_fields(
                "calls.voice",
                "the call of a stopped agent voice did not hang up",
                serde_json::json!({ "call_id": call_id, "error": error.to_string() }),
            ),
        }
    }

    /// The person hands a ringing call to an agent: the kernel answers, says the disclosure, and the agent talks.
    pub async fn answer_by_agent(
        &self,
        call_id: &str,
        binding: AgentBinding,
        actor: CallActor,
    ) -> Result<(CallSnapshot, Arc<AgentConversation>), DaemonError> {
        self.agent_busy()?;
        let plan = self
            .plan_call_voice(&binding.owner_id, &binding.live_voice)
            .await?;
        let mut tracked = self.begin_agent_answer(call_id)?;
        let conversation = self.new_conversation(call_id, &binding, &plan);
        let greeting = greeting(
            CallDirection::Incoming,
            binding.opening.as_deref(),
            &binding.context,
        );
        // While the phone still rings: a live voice that cannot talk is known before the caller hears anything, and
        // the one that can has its opening line ready when the call is answered. Stop immediately if the person
        // declines or takes over while the engine connects.
        let (engine, voice_audit) = tokio::select! {
            biased;
            interrupt = self.wait_for_answer_interrupt(call_id) => {
                self.finish_action(call_id, None);
                return Err(interrupt_error(interrupt));
            }
            started = self.start_engine(
                call_id,
                &conversation,
                plan.clone(),
                None,
                LiveVoiceBrief {
                    greeting: &greeting,
                    greeting_said: false,
                    incoming: true,
                    instruction: &binding.instruction,
                    context: &binding.context,
                    system_prompt_additions: binding.system_prompt_additions.as_deref(),
                },
                &binding.owner_id,
            ) => started,
        };
        if let Err(error) = self
            .answer_ringing(call_id, &mut tracked, CallAudioUse::KernelVoice)
            .await
        {
            // Release acting and wake any waiting Decline/Take over before tearing down the engine.
            self.finish_action(call_id, None);
            engine.close().await;
            return Err(error);
        }
        let mut active_snapshot = tracked.snapshot.clone();
        active_snapshot.state = CallState::Active;
        active_snapshot.agent_unavailable = None;
        active_snapshot.answered_at_ms = Some(crate::session::unix_epoch_ms());
        active_snapshot.audit.handler_chosen_by = Some(actor);
        active_snapshot.audit.disclosure_played = true;
        bind(&mut active_snapshot, &binding);
        voice_audit.apply(&mut active_snapshot);

        // Once the modem accepted, a slow voice setup must never delay a person's Decline or Take over.
        enum PartsOutcome {
            Ready(super::agent_call::CallVoiceParts, CallAgentConfig),
            Interrupted(AnswerInterrupt),
            Failed(DaemonError),
        }
        let parts_outcome = tokio::select! {
            biased;
            interrupt = self.wait_for_answer_interrupt(call_id) => PartsOutcome::Interrupted(interrupt),
            opened = self.open_parts(&tracked, &conversation, &binding.owner_id) => match opened {
                Ok((parts, config)) => PartsOutcome::Ready(parts, config),
                Err(error) => PartsOutcome::Failed(error),
            },
        };
        let voice = match parts_outcome {
            PartsOutcome::Ready(parts, config) => {
                match self.start_voice_with_parts(
                    &tracked,
                    &conversation,
                    greeting.clone(),
                    engine,
                    &binding.context,
                    parts,
                    config,
                ) {
                    Ok(opened) => opened,
                    Err(error) => {
                        return self
                            .abort_answered_without_voice(
                                call_id,
                                &tracked,
                                active_snapshot,
                                None,
                                error,
                            )
                            .await;
                    }
                }
            }
            PartsOutcome::Interrupted(interrupt) => {
                // Release acting and publish Active immediately so the waiting decline/take-over acts
                // on the connected line without waiting for engine teardown.
                self.finish_action(call_id, Some(active_snapshot));
                engine.close().await;
                return Err(interrupt_error(interrupt));
            }
            PartsOutcome::Failed(error) => {
                return self
                    .abort_answered_without_voice(
                        call_id,
                        &tracked,
                        active_snapshot,
                        Some(engine),
                        error,
                    )
                    .await;
            }
        };

        // Reconcile skipped this call while `tracked.acting` was set: confirm the far side did not
        // hang up during voice setup before publishing Active and starting an agent turn. Never
        // delay a person's Decline or Take over behind the ModemManager D-Bus check.
        let remote_ended = tokio::select! {
            biased;
            _interrupt = self.wait_for_answer_interrupt(call_id) => false,
            detail = self.backend.get_call_detail_with_timeout(
                &tracked.modem_id,
                &tracked.modem_call_id,
                std::time::Duration::from_millis(350),
            ) => match detail {
                Ok(None) => true,
                Ok(Some(call)) => call.state == ModemCallState::Terminated,
                Err(error) => super::is_call_already_gone_error(&error),
            },
        };
        if remote_ended {
            conversation.end(ConversationEnd::CallEnded);
            let _ = tokio::task::spawn_blocking(move || {
                let _ = voice.join();
            })
            .await;
            self.release_bridge(tracked.modem_id.clone(), tracked.modem_call_id.clone())
                .await;
            let mut ended = active_snapshot;
            end(
                &mut ended,
                CallEndReason::RemoteEnded,
                None,
                crate::session::unix_epoch_ms(),
            );
            let (_, interrupt) = self.finish_answer_action(call_id, Some(ended.clone()));
            self.unpublished
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(ended);
            self.changes.record_change();
            return Err(match interrupt {
                AnswerInterrupt::None => refuse("call_not_found", "The call ended.", false),
                other => interrupt_error(other),
            });
        }

        // Guidance sent while it rang goes into the transcript (and into the agent's prompt).
        for guidance in &tracked.snapshot.audit.guidance {
            conversation.record_guidance(guidance);
        }
        self.prune_ended_agent_calls_for(&binding.session_id, &binding.agent_id);
        self.agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                call_id.to_string(),
                AgentCall {
                    conversation: conversation.clone(),
                    voice: Some(voice),
                    preconnect: None,
                    greeting,
                    voice_plan: plan,
                    owner_id: binding.owner_id.clone(),
                    context: binding.context.clone(),
                    binding: binding.clone(),
                    system_prompt_additions: binding.system_prompt_additions.clone(),
                    requester: None,
                    person_muted: false,
                },
            );
        let (snapshot, interrupt) = self.finish_answer_action(call_id, Some(active_snapshot));
        let snapshot =
            snapshot.ok_or_else(|| refuse("call_not_found", "The call ended.", false))?;
        match interrupt {
            AnswerInterrupt::Declined => {
                conversation.end(ConversationEnd::CallEnded);
                return Err(interrupt_error(AnswerInterrupt::Declined));
            }
            AnswerInterrupt::TakenOver => {
                conversation.end(ConversationEnd::PersonTookOver);
                return Err(interrupt_error(AnswerInterrupt::TakenOver));
            }
            AnswerInterrupt::None => {}
        }
        self.record_contact_lookup(call_id, snapshot.contact_name.as_deref());
        Ok((snapshot, conversation))
    }

    async fn abort_answered_without_voice(
        &self,
        call_id: &str,
        tracked: &TrackedCall,
        active_snapshot: CallSnapshot,
        engine: Option<CallVoiceEngine>,
        error: DaemonError,
    ) -> Result<(CallSnapshot, Arc<AgentConversation>), DaemonError> {
        let interrupt = self.claim_failed_answer_hangup(call_id, active_snapshot.clone());
        if interrupt != AnswerInterrupt::None {
            if let Some(engine) = engine {
                engine.close().await;
            }
            return Err(interrupt_error(interrupt));
        }
        // Answered with no voice to talk with and no person decline/take-over waiting: hang up once
        // BEFORE tearing down the engine so the caller never hears silence, then release the bridge.
        let _ = self
            .hangup_call(&tracked.modem_id, &tracked.modem_call_id)
            .await;
        if let Some(engine) = engine {
            engine.close().await;
        }
        self.release_bridge(tracked.modem_id.clone(), tracked.modem_call_id.clone())
            .await;
        let mut ended = active_snapshot;
        end(
            &mut ended,
            CallEndReason::VoiceStopped,
            None,
            crate::session::unix_epoch_ms(),
        );
        self.finish_action(call_id, Some(ended.clone()));
        self.unpublished
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(ended);
        self.changes.record_change();
        Err(error)
    }

    /// Dials for an agent after the person confirmed. Its voice starts when the other side answers.
    pub async fn place_for_agent(
        &self,
        number: &str,
        binding: AgentBinding,
        actor: CallActor,
    ) -> Result<PlaceOutcome, DaemonError> {
        let number = normalize_dial_number(number)
            .map_err(|error| refuse("call_invalid_number", format!("{error}."), false))?;
        if is_emergency_number(&number, &[]) {
            crate::logging::info_with_fields(
                "calls.emergency",
                "an agent call to an emergency number was refused",
                serde_json::json!({ "number": number }),
            );
            return Ok(PlaceOutcome::EmergencyNumber(number));
        }
        self.agent_busy()?;
        let plan = self
            .plan_call_voice(&binding.owner_id, &binding.live_voice)
            .await?;
        let modem_id = self
            .lock()
            .modem
            .as_ref()
            .map(|modem| modem.id.clone())
            .ok_or_else(|| refuse("call_no_modem", "This machine has no phone modem.", false))?;
        let call = self.dial(&modem_id, &number).await?;
        let now_ms = crate::session::unix_epoch_ms();
        let (mut snapshot, adopted_existing) =
            self.reserve_outgoing_tracked(&modem_id, &call, &number, now_ms, true, |s| {
                s.audit.handler_chosen_by = Some(actor);
                bind(s, &binding);
                if let LiveVoicePick::StepByStep {
                    reason: fallback_reason,
                } = &plan
                {
                    VoiceAudit::cascade(self.local_voice_services(), fallback_reason.clone())
                        .apply(s);
                }
            });
        let handle = match self
            .start_bridge_blocking(&call.id, CallAudioUse::KernelVoice)
            .await
        {
            Ok(handle) => handle,
            Err(error) => {
                // Keep the reservation while hanging up so reconcile cannot spawn a second ID;
                // then publish an ended record under the adopted ID if reconcile already saw it.
                let terminated = self.backend.hangup_call(&modem_id, &call.id).await.is_ok();
                self.abort_outgoing_tracked(&snapshot.call_id, adopted_existing, terminated);
                return Err(error);
            }
        };
        self.lock().active_calls.insert(
            (modem_id.clone(), call.id.clone()),
            super::ActiveCall {
                modem_id: modem_id.clone(),
                call: call.clone(),
                bridge: Some(handle),
                started_at_ms: now_ms,
                unaccepted: false,
            },
        );
        let conversation = self.new_conversation(&snapshot.call_id, &binding, &plan);
        self.prune_ended_agent_calls_for(&binding.session_id, &binding.agent_id);
        self.agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                snapshot.call_id.clone(),
                AgentCall {
                    conversation,
                    voice: None,
                    preconnect: None,
                    greeting: greeting(
                        CallDirection::Outgoing,
                        binding.opening.as_deref(),
                        &binding.context,
                    ),
                    voice_plan: plan,
                    owner_id: binding.owner_id.clone(),
                    context: binding.context.clone(),
                    binding: binding.clone(),
                    system_prompt_additions: binding.system_prompt_additions.clone(),
                    requester: None,
                    person_muted: false,
                },
            );
        if snapshot.state == CallState::RingingOut {
            self.pre_connect_outgoing_agent_voice(&snapshot.call_id);
        }
        self.finish_outgoing_tracked(&snapshot.call_id);
        if snapshot.state == CallState::Active {
            self.start_answered_agent_voice(&snapshot.call_id).await;
            if let Some(updated) = self.open_call(&snapshot.call_id) {
                snapshot = updated;
            }
        }
        Ok(PlaceOutcome::Placed(Box::new(snapshot)))
    }

    /// Connects an outgoing agent call's live voice while the other end rings, without sending any
    /// line audio or starting a greeting. Unanswered endings or [`OUTGOING_PRECONNECT_LIMIT`] close
    /// the session immediately so nothing stays open while ringing.
    pub(super) fn pre_connect_outgoing_agent_voice(&self, call_id: &str) {
        let Some(service) = self.me.upgrade() else {
            return;
        };
        if self.open_call(call_id).map(|call| call.state) != Some(CallState::RingingOut) {
            return;
        }
        let mut calls = self
            .agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(call) = calls.get_mut(call_id) else {
            return;
        };
        if call.voice.is_some() || call.preconnect.is_some() || call.conversation.ended().is_some()
        {
            return;
        }
        let LiveVoicePick::Live { provider_id, voice } = call.voice_plan.clone() else {
            return;
        };
        let instructions = live_voice_instructions(&LiveVoiceBrief {
            greeting: &call.greeting,
            greeting_said: false,
            incoming: false,
            instruction: &call.conversation.instruction,
            context: &call.context,
            system_prompt_additions: call.system_prompt_additions.as_deref(),
        });
        let conversation = Arc::clone(&call.conversation);
        let owner_id = call.owner_id.clone();
        let call_id = call_id.to_owned();
        let limit = self.outgoing_preconnect_limit();
        let (cancel_tx, mut cancel_rx) = tokio::sync::watch::channel(false);
        let (claim_tx, mut claim_rx) =
            tokio::sync::oneshot::channel::<tokio::sync::oneshot::Sender<Option<LiveCall>>>();
        let task = tokio::spawn(async move {
            let deadline = tokio::time::sleep(limit);
            tokio::pin!(deadline);
            let mut connect = std::pin::pin!(service.connect_live_voice(
                &call_id,
                &conversation,
                &owner_id,
                &provider_id,
                voice,
                &instructions,
                false,
            ));
            let mut pending_claim: Option<tokio::sync::oneshot::Sender<Option<LiveCall>>> = None;
            let live = loop {
                tokio::select! {
                    biased;
                    () = wait_cancelled(&mut cancel_rx) => {
                        if let Some(reply) = pending_claim.take() {
                            let _ = reply.send(None);
                        }
                        return;
                    }
                    reply = &mut claim_rx, if pending_claim.is_none() => match reply {
                        Ok(reply) => pending_claim = Some(reply),
                        Err(_) => return,
                    },
                    () = &mut deadline, if pending_claim.is_none() => {
                        crate::logging::info_with_fields(
                            "calls.voice",
                            "outgoing live voice pre-connect timed out while ringing; closing",
                            serde_json::json!({ "call_id": call_id }),
                        );
                        return;
                    }
                    result = &mut connect => match result {
                        Ok(live) => break live,
                        Err(reason) => {
                            crate::logging::info_with_fields(
                                "calls.voice",
                                "outgoing live voice pre-connect failed while ringing; will retry on answer",
                                serde_json::json!({ "call_id": call_id, "reason": reason }),
                            );
                            if let Some(reply) = pending_claim.take() {
                                let _ = reply.send(None);
                            }
                            return;
                        }
                    }
                }
            };
            if *cancel_rx.borrow() {
                live.close().await;
                if let Some(reply) = pending_claim.take() {
                    let _ = reply.send(None);
                }
                return;
            }
            if let Some(reply) = pending_claim.take() {
                if let Err(Some(live)) = reply.send(Some(live)) {
                    live.close().await;
                }
                return;
            }
            let mut live = live;
            tokio::select! {
                biased;
                () = wait_cancelled(&mut cancel_rx) => {
                    live.close().await;
                }
                reason = live.wait_closed() => {
                    crate::logging::info_with_fields(
                        "calls.voice",
                        "outgoing live voice pre-connect closed while ringing; will retry on answer",
                        serde_json::json!({ "call_id": call_id, "reason": reason }),
                    );
                    live.close().await;
                }
                reply = &mut claim_rx => match reply {
                    Ok(reply) => {
                        if let Err(Some(live)) = reply.send(Some(live)) {
                            live.close().await;
                        }
                    }
                    Err(_) => live.close().await,
                },
                () = &mut deadline => {
                    crate::logging::info_with_fields(
                        "calls.voice",
                        "outgoing live voice pre-connect reached ringing limit; closing",
                        serde_json::json!({ "call_id": call_id }),
                    );
                    live.close().await;
                }
            }
        });
        call.preconnect = Some(OutgoingPreconnect {
            cancel: cancel_tx,
            claim: Some(claim_tx),
            task: Some(task),
        });
    }

    async fn claim_preconnect(&self, call_id: &str) -> Option<LiveCall> {
        let preconnect = self
            .agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_mut(call_id)
            .and_then(|call| call.preconnect.take())?;
        preconnect.claim().await
    }

    pub(super) async fn close_preconnect(&self, call_id: &str) {
        let preconnect = self
            .agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_mut(call_id)
            .and_then(|call| call.preconnect.take());
        if let Some(preconnect) = preconnect {
            preconnect.close().await;
        }
    }

    /// Starts the voice of an agent's outgoing call once the other side answered.
    pub(super) async fn start_answered_agent_voice(&self, call_id: &str) {
        let Some(tracked) = self.lock().calls.get(call_id).cloned() else {
            self.close_preconnect(call_id).await;
            return;
        };
        if !matches!(tracked.snapshot.handler, CallHandler::Agent { .. }) {
            self.close_preconnect(call_id).await;
            return;
        }
        let pending = {
            let calls = self
                .agent_calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            calls
                .get(call_id)
                .filter(|call| call.voice.is_none() && call.conversation.ended().is_none())
                .map(|call| {
                    (
                        call.conversation.clone(),
                        call.greeting.clone(),
                        call.voice_plan.clone(),
                        call.owner_id.clone(),
                        call.context.clone(),
                        call.system_prompt_additions.clone(),
                    )
                })
        };
        let Some((conversation, greeting, plan, owner_id, context, system_prompt_additions)) =
            pending
        else {
            self.close_preconnect(call_id).await;
            return;
        };
        let (engine, voice_audit) = match plan {
            LiveVoicePick::StepByStep { reason } => (
                CallVoiceEngine::Cascade,
                VoiceAudit::cascade(self.local_voice_services(), reason),
            ),
            LiveVoicePick::Live { provider_id, voice } => {
                let started = match self.claim_preconnect(call_id).await {
                    Some(live) => Ok(live),
                    None => {
                        let instructions = live_voice_instructions(&LiveVoiceBrief {
                            greeting: &greeting,
                            greeting_said: false,
                            incoming: false,
                            instruction: &conversation.instruction,
                            context: &context,
                            system_prompt_additions: system_prompt_additions.as_deref(),
                        });
                        self.connect_live_voice(
                            call_id,
                            &conversation,
                            &owner_id,
                            &provider_id,
                            voice,
                            &instructions,
                            false,
                        )
                        .await
                    }
                };
                match started {
                    Ok(live) => {
                        let audit = VoiceAudit {
                            mode: CallVoiceMode::Duplex,
                            services: vec![live_service_name(&provider_id, live.stand_in)],
                            fallback: None,
                        };
                        (CallVoiceEngine::Live(LiveStart::Listening(live)), audit)
                    }
                    Err(reason) => {
                        crate::logging::warn_with_fields(
                            "calls.voice",
                            "the live voice could not start; the call uses this phone's voice",
                            serde_json::json!({ "call_id": call_id, "reason": reason }),
                        );
                        let note = super::live_voice::fallback_on_start_note(&reason);
                        conversation.live_voice_failed(&note, true);
                        (
                            CallVoiceEngine::Cascade,
                            VoiceAudit::cascade(self.local_voice_services(), Some(note)),
                        )
                    }
                }
            }
        };
        let defer_disclosure = matches!(engine, CallVoiceEngine::Live(LiveStart::Listening(_)));
        let still_agent_owned = || {
            conversation.ended().is_none()
                && matches!(
                    self.open_call(call_id).map(|call| call.handler),
                    Some(CallHandler::Agent { .. })
                )
        };
        if !still_agent_owned() {
            engine.close().await;
            return;
        }
        match self
            .open_voice(
                &tracked,
                &conversation,
                greeting,
                engine,
                &owner_id,
                &context,
            )
            .await
        {
            Ok(voice) => {
                if !still_agent_owned() {
                    let _ = tokio::task::spawn_blocking(move || voice.join()).await;
                    return;
                }
                if let Some(call) = self
                    .agent_calls
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .get_mut(call_id)
                {
                    call.voice = Some(voice);
                }
                if let Some(open) = self.lock().calls.get_mut(call_id) {
                    if !defer_disclosure {
                        open.snapshot.audit.disclosure_played = true;
                    }
                    voice_audit.apply(&mut open.snapshot);
                }
            }
            Err(error) => {
                if !still_agent_owned() {
                    return;
                }
                crate::logging::warn_with_fields(
                    "calls.voice",
                    "an agent's call was answered but its voice did not start; hanging up",
                    serde_json::json!({ "call_id": call_id, "error": error.to_string() }),
                );
                conversation.end(ConversationEnd::CallEnded);
                let _ = self
                    .hangup_call(&tracked.modem_id, &tracked.modem_call_id)
                    .await;
            }
        }
    }

    /// The agent call bound to this agent: its call id and conversation, preferring a live call
    /// over any ended one awaiting its summary.
    pub fn agent_call_of(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<(String, Arc<AgentConversation>)> {
        let calls = self
            .agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let matches = |call: &&AgentCall| {
            call.conversation.session_id == session_id && call.conversation.agent_id == agent_id
        };
        calls
            .iter()
            .find(|(_, call)| matches(call) && call.conversation.ended().is_none())
            .or_else(|| calls.iter().find(|(_, call)| matches(call)))
            .map(|(call_id, call)| (call_id.clone(), call.conversation.clone()))
    }

    /// The live (not yet ended) agent call bound to this agent.
    pub fn active_agent_call_of(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<(String, Arc<AgentConversation>)> {
        self.agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .find(|(_, call)| {
                call.conversation.session_id == session_id
                    && call.conversation.agent_id == agent_id
                    && call.conversation.ended().is_none()
            })
            .map(|(call_id, call)| (call_id.clone(), call.conversation.clone()))
    }

    /// Updates mute state on an active agent call so Mute silences agent speech immediately and
    /// Unmute resumes it.
    pub(super) fn set_agent_audio_muted(&self, call_id: &str, muted: bool) {
        if let Some(conversation) = self
            .agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(call_id)
            .map(|call| Arc::clone(&call.conversation))
        {
            conversation.set_muted(muted);
        }
    }

    pub(super) fn prune_ended_agent_calls_for(&self, session_id: &str, agent_id: &str) {
        let open: std::collections::BTreeSet<String> = self.lock().calls.keys().cloned().collect();
        self.agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|call_id, call| {
                !(call.conversation.session_id == session_id
                    && call.conversation.agent_id == agent_id
                    && call.conversation.ended().is_some()
                    && !open.contains(call_id))
            });
    }

    /// Drops an ended call whose agent will never call `chariox.call.hang_up` (taken over by the
    /// person or handed over after a failure), once its final snapshot and transcript are stored.
    pub(crate) async fn drop_ended_agent_call(&self, call_id: &str) {
        let drop_it = {
            let calls = self
                .agent_calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            calls.get(call_id).is_some_and(|call| {
                call.conversation.ended() == Some(ConversationEnd::PersonTookOver)
                    || (call.conversation.ended().is_some() && call.conversation.has_agent_failed())
            })
        };
        if drop_it {
            self.join_voice(call_id).await;
            self.agent_calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(call_id);
        }
    }

    pub fn conversation(&self, call_id: &str) -> Option<Arc<AgentConversation>> {
        self.agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(call_id)
            .map(|call| call.conversation.clone())
    }

    pub fn agent_binding(&self, call_id: &str) -> Option<AgentBinding> {
        self.agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(call_id)
            .map(|call| call.binding.clone())
    }

    pub fn lines(&self, call_id: &str, after_seq: u64) -> Vec<CallTranscriptLine> {
        self.conversation(call_id)
            .map(|conversation| conversation.lines_after(after_seq))
            .unwrap_or_default()
    }

    /// The call ended: the agent's voice stops at its next frame (the agent still leaves its summary).
    pub(super) fn stop_agent_voice(&self, call_id: &str) {
        if let Some(conversation) = self.conversation(call_id) {
            conversation.end(ConversationEnd::CallEnded);
        }
        let cancel = self
            .agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(call_id)
            .and_then(|call| call.preconnect.as_ref().map(|pre| pre.cancel.clone()));
        if let Some(cancel) = cancel {
            let _ = cancel.send(true);
        }
    }

    pub(super) async fn join_voice(&self, call_id: &str) {
        self.close_preconnect(call_id).await;
        let voice = self
            .agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_mut(call_id)
            .and_then(|call| call.voice.take());
        if let Some(voice) = voice {
            let _ = tokio::task::spawn_blocking(move || voice.join()).await;
        }
    }

    /// The person takes the call from the agent: the agent's voice stops, the phone's microphone goes back on.
    pub async fn take_over(
        &self,
        call_id: &str,
        actor: CallActor,
    ) -> Result<CallSnapshot, DaemonError> {
        if self.take_over_running_answer(call_id).await
            && self
                .open_call(call_id)
                .is_some_and(|call| call.state == CallState::RingingIn)
        {
            return self.answer_ringing_for_person(call_id, actor).await;
        }
        self.take_over_active(call_id, actor).await
    }

    pub(super) async fn take_over_active(
        &self,
        call_id: &str,
        actor: CallActor,
    ) -> Result<CallSnapshot, DaemonError> {
        let tracked = self.begin_action(call_id, |call| match (&call.state, &call.handler) {
            (
                CallState::Active | CallState::Dialing | CallState::RingingOut,
                CallHandler::Agent { .. },
            ) => Ok(()),
            (CallState::Active | CallState::Dialing | CallState::RingingOut, _) => Err(refuse(
                "call_not_agent",
                "No agent is talking on this call.",
                false,
            )),
            _ => Err(refuse(
                "call_not_active",
                "Only an active or outgoing call can be taken over.",
                false,
            )),
        })?;
        let conversation = self.conversation(call_id);
        log_step(call_id, "take_over_pressed");
        // Order (design 1029, section 4): stop the agent's audio, then the microphone, then the handler.
        if let Some(conversation) = &conversation {
            conversation.end(ConversationEnd::PersonTookOver);
            self.join_voice(call_id).await;
        }
        let bridge = Arc::clone(&self.bridge);
        let modem_call_id = tracked.modem_call_id.clone();
        let muted = self
            .agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(call_id)
            .is_some_and(|call| call.person_muted);
        let handed = tokio::task::spawn_blocking(move || {
            bridge.hand_over(&modem_call_id, CallAudioUse::Person, muted)
        })
        .await
        .map_err(|error| refuse("call_take_over_failed", error.to_string(), true))
        .and_then(|handed| handed);
        if let Err(error) = handed {
            // The agent is silent but the caller cannot hear the person yet: no success, and a retry stays open.
            crate::logging::warn_with_fields(
                "calls.audio",
                "the phone's microphone did not come back after take over",
                serde_json::json!({ "call_id": call_id, "error": error.to_string() }),
            );
            if let Some(conversation) = &conversation {
                conversation
                    .note("The phone's microphone did not come back; take the call over again.");
            }
            self.finish_action(call_id, None);
            return Err(refuse(
                "call_take_over_failed",
                "The phone's microphone did not come back; take the call over again.",
                true,
            ));
        }
        log_step(call_id, "person_talks");
        if let Some(conversation) = &conversation {
            conversation.note("The person took over the call.");
        }
        let mut snapshot = tracked.snapshot;
        snapshot.handler = CallHandler::Person;
        snapshot.audio_owner = Some(CallAudioOwner::Phone);
        snapshot.audio.muted = muted;
        let _ = actor;
        self.finish_action(call_id, Some(snapshot))
            .ok_or_else(|| refuse("call_not_found", "The call ended.", false))
    }

    /// The person lets the call agent take over an active call they are talking on (rows 1425, 1802). The agent's
    /// voice starts first, within [`HAND_OVER_LIMIT`]; until it can talk the person keeps the microphone and may hang
    /// up, mute or change the speaker. Only then the microphone is cut.
    pub async fn hand_to_agent(
        &self,
        call_id: &str,
        binding: AgentBinding,
        actor: CallActor,
    ) -> Result<(CallSnapshot, Arc<AgentConversation>), DaemonError> {
        let _starting = HandingOver::begin(self, call_id)?;
        let talking = self
            .open_call(call_id)
            .ok_or_else(|| refuse("call_not_found", "The call ended.", false))?;
        can_hand_over(&talking)?;
        self.agent_busy()?;
        // Answer returns while the handset bridge starts; the bridge handle is settled after it.
        self.audio_settled().await;
        let has_bridge = {
            let state = self.lock();
            state
                .calls
                .get(call_id)
                .and_then(|call| {
                    state
                        .active_calls
                        .get(&(call.modem_id.clone(), call.modem_call_id.clone()))
                })
                .and_then(|active| active.bridge.as_ref())
                .is_some()
        };
        if !has_bridge {
            return Err(refuse(
                "calls_voice_unavailable",
                "The call has no call audio on this phone.",
                false,
            ));
        }
        let plan = self
            .plan_call_voice(&binding.owner_id, &binding.live_voice)
            .await?;
        let conversation = self.new_conversation(call_id, &binding, &plan);
        // Preserve transcript lines, monotonic sequence numbers, and recorded tools across repeated handoffs.
        if let Some(prior) = self.conversation(call_id) {
            conversation.carry_transcript_from(&prior);
        }
        let greeting = with_opening(
            binding.context.hand_over_disclosure(),
            binding.opening.as_deref(),
        );
        let (engine, voice_audit) = self
            .start_engine_in_time(&conversation, &plan, &greeting, talking.direction, &binding)
            .await?;
        log_step(call_id, "voice_ready");
        // A mute or speaker change of the last moment ends first; the call itself may have ended meanwhile.
        self.audio_settled().await;
        let tracked = match self.begin_action(call_id, can_hand_over) {
            Ok(tracked) => tracked,
            Err(error) => {
                engine.close().await;
                return Err(error);
            }
        };
        // Detach any active remote client audio stream before the agent takes ownership of the line.
        self.stop_remote_audio(call_id, "handed_to_agent");
        let bridge = Arc::clone(&self.bridge);
        let modem_call_id = tracked.modem_call_id.clone();
        // The agent starts heard, whatever the person's own microphone was.
        let mut tracked = tracked;
        let person_muted = std::mem::take(&mut tracked.snapshot.audio.muted);
        let cut = tokio::task::spawn_blocking(move || {
            bridge.hand_over(&modem_call_id, CallAudioUse::KernelVoice, false)
        })
        .await
        .map_err(|error| refuse("call_hand_to_agent_failed", error.to_string(), true))
        .and_then(|res| res);
        if let Err(error) = cut {
            crate::logging::warn_with_fields(
                "calls.audio",
                "could not switch call audio from handset to assistant",
                serde_json::json!({ "call_id": call_id, "error": error.to_string() }),
            );
            engine.close().await;
            self.finish_action(call_id, None);
            return Err(refuse(
                "call_hand_to_agent_failed",
                "Your agent could not take over the sound of the call; try again.",
                true,
            ));
        }
        log_step(call_id, "microphone_cut");
        let voice = match self
            .open_voice(
                &tracked,
                &conversation,
                greeting.clone(),
                engine,
                &binding.owner_id,
                &binding.context,
            )
            .await
        {
            Ok(opened) => opened,
            Err(error) => {
                // Restore the handset mic so the person can keep talking if the voice loop failed to open.
                let bridge = Arc::clone(&self.bridge);
                let modem_call_id = tracked.modem_call_id.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    bridge.hand_over(&modem_call_id, CallAudioUse::Person, person_muted)
                })
                .await;
                self.finish_action(call_id, None);
                return Err(error);
            }
        };
        conversation.note("The person let the agent take over.");
        let mut snapshot = tracked.snapshot;
        snapshot.audit.handler_chosen_by = Some(actor);
        snapshot.audit.disclosure_played = true;
        bind(&mut snapshot, &binding);
        voice_audit.apply(&mut snapshot);
        self.prune_ended_agent_calls_for(&binding.session_id, &binding.agent_id);
        self.agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                call_id.to_string(),
                AgentCall {
                    conversation: conversation.clone(),
                    voice: Some(voice),
                    preconnect: None,
                    greeting,
                    voice_plan: plan,
                    owner_id: binding.owner_id.clone(),
                    context: binding.context.clone(),
                    requester: None,
                    person_muted,
                    binding: binding.clone(),
                    system_prompt_additions: binding.system_prompt_additions.clone(),
                },
            );
        let Some(snapshot) = self.finish_action(call_id, Some(snapshot)) else {
            conversation.end(ConversationEnd::CallEnded);
            self.join_voice(call_id).await;
            self.agent_calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(call_id);
            return Err(refuse("call_not_found", "The call ended.", false));
        };
        self.record_contact_lookup(call_id, snapshot.contact_name.as_deref());
        Ok((snapshot, conversation))
    }

    /// Starts the agent's voice for a hand-over. A voice that is not ready in time is closed when it comes.
    async fn start_engine_in_time(
        &self,
        conversation: &Arc<AgentConversation>,
        plan: &LiveVoicePick,
        greeting: &str,
        direction: CallDirection,
        binding: &AgentBinding,
    ) -> Result<(CallVoiceEngine, VoiceAudit), DaemonError> {
        let not_started = || {
            refuse(
                "call_agent_not_started",
                "Your agent could not start. You are still on the call.",
                true,
            )
        };
        let service = self.me.upgrade().ok_or_else(not_started)?;
        let ready = self.ready_opening(binding, plan, greeting);
        let (talk, plan, words, binding) = (
            Arc::clone(conversation),
            plan.clone(),
            greeting.to_owned(),
            binding.clone(),
        );
        let mut starting = tokio::spawn(async move {
            service
                .start_engine(
                    &talk.call_id,
                    &talk,
                    plan,
                    ready,
                    LiveVoiceBrief {
                        greeting: &words,
                        greeting_said: false,
                        incoming: direction == CallDirection::Incoming,
                        instruction: &binding.instruction,
                        context: &binding.context,
                        system_prompt_additions: binding.system_prompt_additions.as_deref(),
                    },
                    &binding.owner_id,
                )
                .await
        });
        let (end, refused) = tokio::select! {
            started = &mut starting => return started.map_err(|_| not_started()),
            () = self.call_is_over(&conversation.call_id) => (
                ConversationEnd::CallEnded,
                refuse("call_not_found", "The call ended.", false),
            ),
            () = tokio::time::sleep(self.hand_over_limit) => {
                crate::logging::warn_with_fields(
                    "calls.hand_over",
                    "the agent's voice was not ready in time; the person stays on the call",
                    serde_json::json!({ "call_id": conversation.call_id }),
                );
                (ConversationEnd::PersonTookOver, not_started())
            }
        };
        conversation.end(end);
        tokio::spawn(async move {
            if let Ok((engine, _)) = starting.await {
                engine.close().await;
            }
        });
        Err(refused)
    }

    /// Ends when the call is no longer open, whoever ended it.
    async fn call_is_over(&self, call_id: &str) {
        while self.open_call(call_id).is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    /// The person's guidance: to the agent talking on the call now, or kept for the agent that answers a ringing
    /// call. Never said to the caller; every piece goes into the audit row.
    pub fn instruct(&self, call_id: &str, text: &str) -> Result<CallSnapshot, DaemonError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(refuse(
                "call_invalid_instruction",
                "Say what the agent should do.",
                false,
            ));
        }
        let conversation = self
            .conversation(call_id)
            .filter(|conversation| conversation.ended().is_none());
        let mut state = self.lock();
        let tracked = state.calls.get_mut(call_id).ok_or_else(|| {
            refuse(
                "call_not_found",
                "There is no open call with this id.",
                false,
            )
        })?;
        match (
            &tracked.snapshot.state,
            &tracked.snapshot.handler,
            &conversation,
        ) {
            (CallState::RingingIn, ..) => {}
            (CallState::Active, CallHandler::Agent { .. }, Some(conversation)) => {
                conversation.instruct(text)
            }
            _ => {
                return Err(refuse(
                    "call_not_agent",
                    "No agent is talking on this call.",
                    false,
                ))
            }
        }
        tracked.snapshot.audit.guidance.push(text.to_string());
        Ok(tracked.snapshot.clone())
    }

    /// The agent wants to end its call: it says its goodbye, unless the caller still talks. Then their words come back,
    /// once, and the call goes on (row 2269). Only the agent's `hang_up` asks; every other end is at once.
    pub async fn agent_says_goodbye(
        &self,
        call_id: &str,
        farewell: Option<&str>,
    ) -> Option<String> {
        let conversation = self.conversation(call_id)?;
        conversation
            .until_torn_down(std::time::Duration::from_secs(15))
            .await;
        if conversation.ended().is_some() || self.open_call(call_id).is_none() {
            return None;
        }
        conversation.say_goodbye(farewell).await
    }

    /// The agent ends its call: it says its farewell first, then the call ends; its summary goes into the audit.
    pub async fn agent_hang_up(
        &self,
        call_id: &str,
        farewell: Option<&str>,
        summary: &str,
    ) -> Result<AgentHangUp, DaemonError> {
        let conversation = self
            .conversation(call_id)
            .ok_or_else(|| refuse("call_not_found", "There is no such agent call.", false))?;
        // The kernel may still be ending the call by itself (its voice stopped): the summary goes onto the ended
        // record, so wait for it.
        conversation
            .until_torn_down(std::time::Duration::from_secs(15))
            .await;
        let ended = conversation.ended();
        let result = if ended.is_none() && self.open_call(call_id).is_some() {
            if let Some(farewell) = farewell.filter(|text| !text.trim().is_empty()) {
                conversation.queue_farewell(farewell);
            }
            // Row 1297: words the agent queued are said before the line closes, never cut silently. The agent's own
            // `hang_up` has waited for them already ([`Self::agent_says_goodbye`]).
            conversation.say_queued_before_hang_up();
            if conversation.is_agent_speaking() && !conversation.goodbye_over() {
                conversation
                    .finish_speaking(std::time::Duration::from_secs(15))
                    .await;
            }
            conversation.end(ConversationEnd::CallEnded);
            let tracked = self.begin_action(call_id, |_| Ok(()))?;
            let agent_id = conversation.agent_id.clone();
            let mut snapshot = self
                .end_tracked(
                    call_id,
                    tracked,
                    CallEndReason::HungUp,
                    CallActor::Agent { agent_id },
                )
                .await?;
            snapshot.audit.summary = Some(summary.trim().to_string());
            AgentHangUp::Ended(Box::new(snapshot))
        } else if ended == Some(ConversationEnd::PersonTookOver)
            && self.open_call(call_id).is_some()
        {
            return Err(refuse(
                "call_person_on_call",
                "The person took this call; it is theirs to end.",
                false,
            ));
        } else {
            // A record the kernel ended but nobody published yet takes the summary before it is stored.
            let queued = {
                let mut unpublished = self
                    .unpublished
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                unpublished
                    .iter()
                    .position(|call| call.call_id == call_id)
                    .map(|index| unpublished.remove(index))
            };
            match queued {
                Some(mut snapshot) => {
                    snapshot.audit.summary = Some(summary.trim().to_string());
                    AgentHangUp::Ended(Box::new(snapshot))
                }
                None => AgentHangUp::AlreadyEnded,
            }
        };
        self.join_voice(call_id).await;
        self.agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(call_id);
        Ok(result)
    }

    /// The call was placed for another agent's request: the outcome goes back to it.
    pub fn set_requester(&self, call_id: &str, requester: crate::local::CallRequester) {
        if let Some(call) = self
            .agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_mut(call_id)
        {
            call.requester = Some(requester);
        }
    }

    /// Decision 217: the agent that asked for a call may read its text without the person asking again. Kept until the
    /// kernel stops; after that the person asks, as for any other call.
    pub(crate) fn keep_asker(&self, call_id: &str, asker: CallAsker) {
        let mut asked = self
            .asked_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if asked.len() == MAX_ASKED_CALLS {
            asked.pop_front();
        }
        asked.push_back((call_id.to_owned(), asker));
    }

    /// Whether this agent asked for the call, and the call is over.
    pub(crate) fn asked_for_ended_call(&self, call_id: &str, asker: &CallAsker) -> bool {
        self.asked_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .any(|(asked, by)| asked == call_id && by == asker)
            && self.open_call(call_id).is_none()
    }

    pub fn requester_of(&self, call_id: &str) -> Option<crate::local::CallRequester> {
        self.agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(call_id)
            .and_then(|call| call.requester.clone())
    }

    pub fn set_call_turn(&self, prompt_id: &str) {
        *self
            .call_turn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(prompt_id.to_owned());
    }

    /// Whether this prompt is the call agent's latest turn for a call, not other work.
    pub fn is_call_turn(&self, prompt_id: &str) -> bool {
        self.call_turn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_deref()
            == Some(prompt_id)
    }

    /// Whether an agent is on a call now (one agent call at a time).
    pub fn agent_on_call(&self) -> bool {
        self.agent_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .any(|call| call.conversation.ended().is_none())
    }

    /// The tools the agent used on a call, for its audit row.
    pub fn agent_voice_timing(&self, call_id: &str) -> Option<crate::local::CallVoiceTiming> {
        self.conversation(call_id)
            .and_then(|conversation| conversation.voice_timing())
    }

    pub fn agent_tools_used(&self, call_id: &str) -> Vec<String> {
        self.conversation(call_id)
            .map(|conversation| conversation.tools_used())
            .unwrap_or_default()
    }
}
