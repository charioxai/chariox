//! Agent calls in the call book: an agent answers or places a call under the person's instruction, talks through
//! the call's voice ([`super::agent_call`]), and ends it with a summary. The person can steer it or take the call.

use std::sync::Arc;

use crate::error::DaemonError;
use crate::local::{
    CallActor, CallAudioOwner, CallDirection, CallEndReason, CallHandler, CallSnapshot, CallState,
    CallTranscriptLine, CallVoiceMode,
};

use super::agent_call::{
    local_voice_services, start_voice, AgentConversation, CallVoiceEngine, ConversationEnd,
};
use super::agent_loop::{CallAgentConfig, CallAudioDebugConfig};
use super::book::{PlaceOutcome, TrackedCall};
use super::bridge::CallAudioUse;
use super::context::CallContext;
use super::emergency::{is_emergency_number, normalize_dial_number};
use super::live_voice::LiveVoiceBrief;
use super::modem::ModemCallDirection;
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
    fn cascade(fallback: Option<String>) -> Self {
        Self {
            mode: CallVoiceMode::Cascade,
            services: local_voice_services()
                .iter()
                .map(|s| s.to_string())
                .collect(),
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

fn greeting(direction: CallDirection, opening: Option<&str>, context: &CallContext) -> String {
    let disclosure = context.disclosure(direction);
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
    /// call on the cascade, and the call says why: in its record, in its transcript and to the agent.
    #[allow(clippy::too_many_arguments)]
    async fn start_engine(
        &self,
        call_id: &str,
        conversation: &Arc<AgentConversation>,
        plan: LiveVoicePick,
        greeting: &str,
        direction: CallDirection,
        owner_id: &str,
        context: &CallContext,
        system_prompt_additions: Option<&str>,
    ) -> (CallVoiceEngine, VoiceAudit) {
        let (provider_id, voice) = match plan {
            LiveVoicePick::StepByStep { reason } => {
                return (CallVoiceEngine::Cascade, VoiceAudit::cascade(reason))
            }
            LiveVoicePick::Live { provider_id, voice } => (provider_id, voice),
        };
        let brief = LiveVoiceBrief {
            greeting,
            incoming: direction == CallDirection::Incoming,
            instruction: &conversation.instruction,
            context,
            system_prompt_additions,
        };
        let backoffs = &self.live_voice.start_retry_backoffs;
        let max_attempts = backoffs.len() + 1;
        let mut started = Err(String::new());
        for attempt in 0..max_attempts {
            let result = match self
                .live_voice
                .connect(conversation, owner_id, &provider_id, voice.clone(), &brief)
                .await
            {
                Ok(mut live) => live.open().await.map(|()| live),
                Err(error) => Err(super::live_voice::reason(&error)),
            };
            match result {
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
                    started = Ok(live);
                    break;
                }
                Err(reason) => {
                    let can_retry = attempt < backoffs.len()
                        && super::live_voice::is_retryable_start_error(&reason)
                        && conversation.ended().is_none()
                        && !conversation.cancelled();
                    if can_retry {
                        let backoff = backoffs[attempt];
                        crate::logging::warn_with_fields(
                            "calls.voice",
                            "live voice start failed transiently; retrying",
                            serde_json::json!({
                                "call_id": call_id,
                                "attempt": attempt + 1,
                                "max_attempts": max_attempts,
                                "backoff_ms": backoff.as_millis() as u64,
                                "reason": reason,
                            }),
                        );
                        tokio::time::sleep(backoff).await;
                        if conversation.ended().is_some() || conversation.cancelled() {
                            started = Err(reason);
                            break;
                        }
                        continue;
                    }
                    started = Err(reason);
                    break;
                }
            }
        }
        match started {
            Ok(live) => {
                let audit = VoiceAudit {
                    mode: CallVoiceMode::Duplex,
                    services: vec![live_service_name(&live.provider_id, live.stand_in)],
                    fallback: None,
                };
                (CallVoiceEngine::Live(live), audit)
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
                conversation.live_voice_failed(&note, direction == CallDirection::Outgoing);
                (CallVoiceEngine::Cascade, VoiceAudit::cascade(Some(note)))
            }
        }
    }

    /// Opens the call's voice on its bridge and starts the conversation with the disclosure, on the started engine.
    async fn open_voice(
        &self,
        tracked: &TrackedCall,
        conversation: &Arc<AgentConversation>,
        greeting: String,
        engine: CallVoiceEngine,
        owner_id: &str,
    ) -> Result<std::thread::JoinHandle<()>, DaemonError> {
        let opened = self.open_parts(tracked, owner_id).await;
        let (parts, config) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                engine.close().await;
                return Err(error);
            }
        };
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
        let on_exit = Box::new(move || {
            runtime.spawn(async move {
                if let Some(service) = me.upgrade() {
                    service.voice_ended(&call_id).await;
                }
            });
        });
        conversation.set_muted(tracked.snapshot.audio.muted);
        start_voice(
            Arc::clone(conversation),
            parts,
            config,
            greeting,
            engine,
            on_fallback,
            on_exit,
        )
    }

    /// The call's bridge streams and the voice loop's settings.
    async fn open_parts(
        &self,
        tracked: &TrackedCall,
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
        let kit = Arc::clone(&self.voice_kit);
        let owner = owner_id.to_owned();
        let parts = tokio::task::spawn_blocking(move || kit.open(&handle, &owner))
            .await
            .map_err(|error| refuse("calls_voice_unavailable", error.to_string(), true))??;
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

    /// The live voice failed during the call and the cascade took over: the record says so, with the reason.
    fn live_voice_stopped(&self, call_id: &str, reason: String) {
        if let Some(open) = self.lock().calls.get_mut(call_id) {
            let mut services = open.snapshot.audit.voice_services.clone();
            services.extend(local_voice_services().iter().map(|s| s.to_string()));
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
        let tracked = self.begin_action(call_id, |call| match call.state {
            CallState::RingingIn => Ok(()),
            _ => Err(refuse(
                "call_not_ringing",
                "This call is no longer ringing.",
                false,
            )),
        })?;
        let conversation = self.new_conversation(call_id, &binding, &plan);
        let greeting = greeting(
            CallDirection::Incoming,
            binding.opening.as_deref(),
            &binding.context,
        );
        // While the phone still rings: a live voice that cannot talk is known before the caller hears anything, and
        // the one that can has its opening line ready when the call is answered.
        let (engine, voice_audit) = self
            .start_engine(
                call_id,
                &conversation,
                plan.clone(),
                &greeting,
                CallDirection::Incoming,
                &binding.owner_id,
                &binding.context,
                binding.system_prompt_additions.as_deref(),
            )
            .await;
        if let Err(error) = self
            .answer_call(
                &tracked.modem_id,
                &tracked.modem_call_id,
                CallAudioUse::KernelVoice,
            )
            .await
        {
            engine.close().await;
            self.finish_action(call_id, None);
            return Err(error);
        }
        let voice = match self
            .open_voice(
                &tracked,
                &conversation,
                greeting.clone(),
                engine,
                &binding.owner_id,
            )
            .await
        {
            Ok(opened) => opened,
            Err(error) => {
                // Answered with no voice to talk with: the caller must not hear silence.
                let _ = self
                    .hangup_call(&tracked.modem_id, &tracked.modem_call_id)
                    .await;
                self.finish_action(call_id, None);
                return Err(error);
            }
        };
        // Guidance sent while it rang goes into the transcript (and into the agent's prompt).
        for guidance in &tracked.snapshot.audit.guidance {
            conversation.record_guidance(guidance);
        }
        let mut snapshot = tracked.snapshot;
        snapshot.state = CallState::Active;
        snapshot.agent_unavailable = None;
        snapshot.answered_at_ms = Some(crate::session::unix_epoch_ms());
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
        let snapshot = self
            .finish_action(call_id, Some(snapshot))
            .ok_or_else(|| refuse("call_not_found", "The call ended.", false))?;
        self.record_contact_lookup(call_id, snapshot.contact_name.as_deref());
        Ok((snapshot, conversation))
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
                    VoiceAudit::cascade(fallback_reason.clone()).apply(s);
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
        self.finish_outgoing_tracked(&snapshot.call_id);
        if snapshot.state == CallState::Active {
            self.start_answered_agent_voice(&snapshot.call_id).await;
            if let Some(updated) = self.open_call(&snapshot.call_id) {
                snapshot = updated;
            }
        }
        Ok(PlaceOutcome::Placed(Box::new(snapshot)))
    }

    /// Starts the voice of an agent's outgoing call once the other side answered.
    pub(super) async fn start_answered_agent_voice(&self, call_id: &str) {
        let Some(tracked) = self.lock().calls.get(call_id).cloned() else {
            return;
        };
        if !matches!(tracked.snapshot.handler, CallHandler::Agent { .. }) {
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
            return;
        };
        let (engine, voice_audit) = self
            .start_engine(
                call_id,
                &conversation,
                plan,
                &greeting,
                CallDirection::Outgoing,
                &owner_id,
                &context,
                system_prompt_additions.as_deref(),
            )
            .await;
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
            .open_voice(&tracked, &conversation, greeting, engine, &owner_id)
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
                    open.snapshot.audit.disclosure_played = true;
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
    }

    pub(super) async fn join_voice(&self, call_id: &str) {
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
        let Some(conversation) = self.conversation(call_id) else {
            self.finish_action(call_id, None);
            return Err(refuse(
                "call_not_agent",
                "No agent is talking on this call.",
                false,
            ));
        };
        log_step(call_id, "take_over_pressed");
        // Order (design 1029, section 4): stop the agent's audio, then the microphone, then the handler.
        conversation.end(ConversationEnd::PersonTookOver);
        self.join_voice(call_id).await;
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
            conversation
                .note("The phone's microphone did not come back; take the call over again.");
            self.finish_action(call_id, None);
            return Err(refuse(
                "call_take_over_failed",
                "The phone's microphone did not come back; take the call over again.",
                true,
            ));
        }
        log_step(call_id, "person_talks");
        conversation.note("The person took over the call.");
        let mut snapshot = tracked.snapshot;
        snapshot.handler = CallHandler::Person;
        snapshot.audio_owner = Some(CallAudioOwner::Phone);
        snapshot.audio.muted = muted;
        let _ = actor;
        self.finish_action(call_id, Some(snapshot))
            .ok_or_else(|| refuse("call_not_found", "The call ended.", false))
    }

    /// The person hands an active person-handled call to the configured call agent mid-call:
    /// the handset microphone is cut and the agent's live voice (or cascade fallback) takes over (row 1425).
    pub async fn hand_to_agent(
        &self,
        call_id: &str,
        binding: AgentBinding,
        actor: CallActor,
    ) -> Result<(CallSnapshot, Arc<AgentConversation>), DaemonError> {
        // Answer returns while the handset bridge starts; wait before reserving the action
        // so the person can still hang up during startup and the bridge handle is settled.
        self.audio_settled().await;
        let tracked = self.begin_action(call_id, |call| match (&call.state, &call.handler) {
            (CallState::Active, CallHandler::Person) => Ok(()),
            (CallState::Active, CallHandler::Agent { .. } | CallHandler::AutoAnswer) => {
                Err(refuse(
                    "call_already_agent",
                    "Your agent is already on this call.",
                    false,
                ))
            }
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
        })?;
        if let Err(error) = self.agent_busy() {
            self.finish_action(call_id, None);
            return Err(error);
        }
        let has_bridge = self
            .lock()
            .active_calls
            .get(&(tracked.modem_id.clone(), tracked.modem_call_id.clone()))
            .and_then(|active| active.bridge.as_ref())
            .is_some();
        if !has_bridge {
            self.finish_action(call_id, None);
            return Err(refuse(
                "calls_voice_unavailable",
                "The call has no call audio on this phone.",
                false,
            ));
        }
        let plan = match self
            .plan_call_voice(&binding.owner_id, &binding.live_voice)
            .await
        {
            Ok(plan) => plan,
            Err(error) => {
                self.finish_action(call_id, None);
                return Err(error);
            }
        };
        // Detach any active remote client audio stream before the agent takes ownership of the line.
        self.stop_remote_audio(call_id, "handed_to_agent");
        let conversation = self.new_conversation(call_id, &binding, &plan);
        // Preserve transcript lines, monotonic sequence numbers, and recorded tools across repeated handoffs.
        if let Some(prior) = self.conversation(call_id) {
            conversation.carry_transcript_from(&prior);
        }
        let greeting = greeting(
            tracked.snapshot.direction,
            binding.opening.as_deref(),
            &binding.context,
        );
        // Connect the live voice before cutting the handset mic so the caller hears no dead air on setup.
        let (engine, voice_audit) = self
            .start_engine(
                call_id,
                &conversation,
                plan.clone(),
                &greeting,
                tracked.snapshot.direction,
                &binding.owner_id,
                &binding.context,
                binding.system_prompt_additions.as_deref(),
            )
            .await;
        let bridge = Arc::clone(&self.bridge);
        let modem_call_id = tracked.modem_call_id.clone();
        log_step(call_id, "voice_ready");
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
            // Row 1297: words the agent queued are said before the line closes, never cut silently.
            conversation.say_queued_before_hang_up();
            if conversation.is_agent_speaking() {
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
