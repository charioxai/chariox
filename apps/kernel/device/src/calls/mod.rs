// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Kernel phone call service: ModemManager backend, person-owned call policy, and audio bridge.

mod agent_book;
pub mod agent_call;
pub mod agent_loop;
pub mod alsa_bridge;
pub mod answering;
mod barge_in;
mod book;
pub mod bridge;
mod call_output;
pub mod callaudiod;
pub mod caller_voice;
pub mod context;
pub mod dial_country;
pub mod dsp_bridge;
pub mod emergency;
mod end_tones;
pub mod generic_bridge;
pub mod live_voice;
pub mod mixer;
pub mod modem;
pub mod opening;
pub mod owner_voice;
pub mod person_output;
pub mod piper_worker;
pub mod playback_pacer;
pub mod policy;
pub mod qmi_voice;
pub mod remote_audio;
pub mod reply_trim;
pub mod resampler;
pub mod ring_program;
pub mod speaker_profile;
pub mod system_prompt;
mod turn_end;
pub mod turn_timing;
mod uplink_proof;
mod voice_driver;
mod voice_stream;
pub mod watcher;

#[cfg(test)]
mod agent_call_tests;
#[cfg(test)]
mod agent_loop_tests;
#[cfg(test)]
mod answering_tests;
#[cfg(test)]
mod book_tests;
#[cfg(test)]
mod caller_voice_tests;
#[cfg(test)]
mod dsp_bridge_tests;
#[cfg(test)]
mod live_voice_tests;
#[cfg(any(test, feature = "test-support"))]
pub mod owner_voice_fixture;
#[cfg(test)]
mod qmi_voice_tests;
#[cfg(test)]
mod remote_audio_tests;
#[cfg(test)]
mod row1037_tests;
#[cfg(test)]
mod row1489_tests;
#[cfg(test)]
mod tests;
#[cfg(any(test, feature = "test-support"))]
pub mod voice_fixture;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

pub use agent_book::log_step;
pub use agent_book::CallAsker;
pub use agent_book::{AgentBinding, AgentHangUp};
pub use agent_loop::{
    normalize_call_pcm, resample_pcm16_linear, run_call_voice_duplex, split_spoken_sentences,
    BufferCallAudioSink, CallAgentConfig, CallAgentResponder, CallAgentSession, CallAgentTurn,
    CallAudioDebugConfig, CallAudioSink, CallFuture, CallLoopEvent, CallTranscriber,
    CallTranscriptEvent, CallTranscriptObserver, CallTranscriptSpeaker, DuplexCallRunSummary,
    DuplexConversation, InterruptibleReplyOutcome, LocalCallTranscriber, OutboundFrameResult,
    PreparedOutboundReply, ResponderOnly, VecTranscriptObserver, DEFAULT_OFFLINE_FALLBACK_REPLY,
    DEFAULT_OUTBOUND_FRAME_BYTES, MAX_CALLER_UTTERANCE_BYTES,
};
pub use alsa_bridge::{
    AlsaCallAudioSink, AlsaCallBridge, AlsaCallCapture, AlsaCallConfig, CallAudioCapture,
    SliceCallAudioCapture, DEFAULT_ALSA_PLAYBACK_BUFFER_US,
};
pub use book::PlaceOutcome;
pub use bridge::{
    BridgeHandle, CallAudioBridge, CallAudioModeState, CallAudioUse, CallStreams,
    LoopbackCallBridge, DEFAULT_CALL_SAMPLE_RATE_HZ,
};
pub use context::{near_numbers_called, numbers_called, other_name, other_names_in, NamedNumber};
pub use context::{CallContext, CallParty};
pub use dsp_bridge::{DspCallBridge, DspProfile};
pub use generic_bridge::GenericCallAudioBridge;
pub use modem::{
    parse_call_detail_json, parse_call_list_json, parse_modem_detail_json, parse_modem_list_json,
    validate_call_id, validate_dtmf_tones, validate_modem_id, MmcliModemBackend, MockModemBackend,
    ModemBackend, ModemCall, ModemCallDirection, ModemCallState, ModemFuture, ModemInfo,
};
pub use piper_worker::PersistentPiperEngine;
pub use policy::{
    load_policy, normalize_caller_id, normalize_country_code, normalize_phone_number, policy_path,
    save_policy, CallAgentChoice, CallAgentRef, CallAgentUsageLimit, CallPolicy, InboundCallMode,
    InboundDecision, QuietHours, DEFAULT_MAX_CALL_DURATION_SECS, MAX_CALL_DURATION_SECS,
    MIN_CALL_DURATION_SECS, POLICY_FILE_NAME,
};
pub use remote_audio::{
    decode_remote_uplink_pcm, AttachedRemoteAudio, BridgeRemoteAudioFactory,
    LoopbackRemoteAudioFactory, RemoteAudioEvent, RemoteAudioFactory, RemoteAudioSession,
    MAX_REMOTE_AUDIO_FRAME_BYTES, REMOTE_DOWNLINK_FRAME_BYTES,
};
pub use system_prompt::{
    compose_call_agent_system_prompt, compose_live_voice_prompt_additions,
    validate_and_normalize_prompt_additions, CALL_AGENT_DEFAULT_PROMPT,
    CALL_AGENT_DEFAULT_PROMPT_VERSION, MAX_PROMPT_ADDITIONS_CHARS,
};

use crate::error::DaemonError;

pub use crate::device_shared::call_prompt::refuse;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveCall {
    pub modem_id: String,
    pub call: ModemCall,
    pub bridge: Option<BridgeHandle>,
    pub started_at_ms: u64,
    /// The modem never confirmed that it accepted this call for the kernel's voice, nor that it is over (row 1904):
    /// the phone's microphone stays off, and the kernel tries to end the call until the modem says that it is over.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unaccepted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum IncomingCallOutcome {
    Answered {
        call: ModemCall,
        bridge: BridgeHandle,
    },
    AwaitingOwner {
        call: ModemCall,
        reason: String,
    },
    Declined {
        call: ModemCall,
        reason: String,
    },
}

/// What stopped the call agent from starting. Each has its own next step for the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallAgentStartBlock {
    VaultLocked,
    AccountGone,
    AccountUnverified,
    SignInExpired,
    UsageExhausted,
    /// The provider runs but never offered the phone's call tools.
    NoPhoneControls,
    Failed,
}

struct CallServiceState {
    policy: CallPolicy,
    policy_warning: Option<&'static str>,
    /// The agent the phone set up for `policy.call_agent`.
    call_agent: Option<CallAgentRef>,
    /// MCP discovery belongs to this process and run, never the saved Phone Room.
    discovered_run: Option<String>,
    /// Why the call agent could not start, until it connects or the person chooses again.
    start_block: Option<CallAgentStartBlock>,
    /// Account limit hit on a call turn; clears at reset, on capacity recovery, or account switch.
    call_agent_usage_limit: Option<CallAgentUsageLimit>,
    /// Calls with kernel call audio, by modem and modem call id.
    active_calls: BTreeMap<(String, String), ActiveCall>,
    /// The voice-capable modem the kernel watches.
    modem: Option<ModemInfo>,
    /// Open calls by kernel call id.
    calls: BTreeMap<String, book::TrackedCall>,
    /// Modem calls ModemManager reported ended, by modem and modem call id. An ended call never changes again, so
    /// it is not read again; forgotten once ModemManager no longer lists it or the modem is looked up again.
    modem_ended: BTreeSet<(String, String)>,
    /// Modem calls this kernel tracked and ended. Their ModemManager object is deleted once it reports them ended.
    kernel_ended: BTreeSet<(String, String)>,
    /// New modem calls that got no card because an answer ran and they might be its call listed again. Looked at once
    /// more when the answer is over.
    held_back: BTreeMap<(String, String), ModemCall>,
    /// Latest `ModemManager1.Call.StateChanged` reason per ModemManager call id, kept across fast `CallDeleted` bursts (row 2542).
    modem_state_changes: BTreeMap<String, watcher::ModemCallStateChanged>,
    /// Recent QMI `QMI_VOICE_ALL_CALL_STATUS_IND` call end reasons from baseband QRTR (row 2542).
    qmi_end_reasons: std::collections::VecDeque<qmi_voice::QmiCallEndRecord>,
    /// True when a modem signal reconciled while a tracked call had `acting == true` and therefore
    /// skipped it. Cleared on the next reconcile so actions that finish afterward look at the modem
    /// again and never leave a caller hang-up stuck as active (row 2094).
    reconcile_skipped_acting: bool,
}

/// A ringing call whose card is not up yet, until this is dropped.
pub struct RaisingCard(tokio::sync::watch::Sender<usize>);

impl Drop for RaisingCard {
    fn drop(&mut self) {
        self.0.send_modify(|raising| *raising -= 1);
    }
}

/// Coordinates person-owned [`CallPolicy`], [`ModemBackend`], and [`CallAudioBridge`].
pub struct CallService {
    dir: PathBuf,
    backend: Arc<dyn ModemBackend>,
    bridge: Arc<dyn CallAudioBridge>,
    state: Mutex<CallServiceState>,
    /// Moves whenever a call changes; the `calls` kernel resource follows it.
    changes: Arc<crate::boundary_stores::RuntimeChangeSignal>,
    /// How many calls ring whose card is still being raised.
    raising_cards: tokio::sync::watch::Sender<usize>,
    /// The voice an agent talks through on a call.
    voice_kit: Arc<dyn agent_call::CallVoiceKit>,
    /// The live voice models an agent call can talk through instead (row 1053).
    live_voice: live_voice::LiveVoiceKit,
    /// The agent's first words on a call it takes over, ready before it does (row 1845).
    openings: opening::KeptOpenings,
    /// The first words being made now; a hand-over that comes first ends that and says them itself.
    preparing: Mutex<Option<tokio::task::AbortHandle>>,
    /// How the owner sounds (row 1409); `None` on a machine without the phone's speech runtime.
    owner_voice: Option<Arc<owner_voice::OwnerVoice>>,
    /// Hears the caller; `None` on a machine without calls.
    dictation: Option<Arc<crate::dictation::DictationService>>,
    /// This service, for work that outlives a request (an agent's voice that stops by itself).
    me: std::sync::Weak<CallService>,
    /// Calls the kernel ended by itself (an agent's voice stopped), for the next publish to store and show.
    unpublished: Mutex<Vec<crate::local::CallSnapshot>>,
    /// The agent calls, by kernel call id; an ended one stays until its agent has left its summary.
    agent_calls: Mutex<BTreeMap<String, agent_book::AgentCall>>,
    /// Which agent asked for which call, oldest first (decision 217).
    asked_calls: Mutex<std::collections::VecDeque<(String, CallAsker)>>,
    /// The prompt of the call agent's latest turn for a call. That turn runs on a little after the call.
    call_turn: Mutex<Option<String>>,
    /// Factory opening capture/playback streams for remote call audio (row 1052).
    remote_audio_factory: Arc<dyn remote_audio::RemoteAudioFactory>,
    /// Calls whose agent is starting for a hand-over; the person still talks (row 1802).
    handing_over: Mutex<std::collections::BTreeSet<String>>,
    /// How long that start may take.
    hand_over_limit: std::time::Duration,
    /// Exclusive active remote call audio sessions, keyed by kernel call id (row 1052).
    remote_audio: Mutex<BTreeMap<String, Arc<remote_audio::RemoteAudioSession>>>,
    /// Records whether a ringing/hand-over card answer came from a remote client (`!from_the_phone`).
    pending_remote_card: Mutex<BTreeMap<String, bool>>,
    /// Whose signals the kernel follows for calls (none for simulated modems).
    telephony: CallTelephony,
    /// Backoff delays between per-call decline termination checks/retries on the modem.
    decline_retry_delays: &'static [std::time::Duration],
    /// Overall wall-clock budget for a Decline operation (including all modem subprocess/QMI awaits).
    decline_timeout: std::time::Duration,
    /// Each search for the voice modem, and whether it got no list of modems.
    modem_searches: tokio::sync::watch::Sender<bool>,
    /// Incremented whenever `watch_modem` discovers or recovers a voice-capable modem, so late-starting
    /// baseband listeners (e.g. QMI voice indications) re-arm without spinning.
    modem_ready: tokio::sync::watch::Sender<u64>,
    /// The waits between the attempts to end a call that was perhaps accepted, and one attempt at a time.
    unaccepted_retry_delays: &'static [std::time::Duration],
    ending_unaccepted: tokio::sync::Mutex<()>,
    /// One reconcile at a time: two could both take the same new call for theirs.
    reconciling: tokio::sync::Mutex<()>,
    /// Told whenever an action on a call is over, for a decline or take-over that waits for a running answer.
    answer_over: tokio::sync::Notify,
    /// Told whenever a decline or take-over interrupts a running answer, so slow setup steps stop at once.
    answer_interrupted: tokio::sync::Notify,
    /// In-flight `open_parts` calls keyed by kernel call id; flips to `true` once `kit.open` finishes and drops any
    /// unused streams, so remote take-over never opens streams concurrently on the same live bridge handle.
    pending_voice_opens: Mutex<BTreeMap<String, tokio::sync::watch::Receiver<bool>>>,
    /// One call audio start or stop at a time: a stop that comes while a start runs waits for it, so a call that
    /// ends while its audio starts never keeps the audio.
    audio_ops: Arc<tokio::sync::Mutex<()>>,
    #[cfg(any(test, feature = "test-support"))]
    test_parts: Option<(Arc<MockModemBackend>, Arc<LoopbackCallBridge>)>,
    #[cfg(any(test, feature = "test-support"))]
    test_voice: Option<Arc<voice_fixture::ScriptedVoiceKit>>,
}

/// Whose signals tell the kernel that calls changed.
#[derive(Debug, Clone)]
pub enum CallTelephony {
    /// Nothing to follow: a simulated modem, or a machine whose packs declare no telephony.
    None,
    /// ModemManager's D-Bus signals. `guess`: no device pack is installed, so the machine has calls only when the
    /// ModemManager tools are (the rule before device packs).
    ModemManager { guess: bool },
    /// The telephony events of a device pack's program.
    #[cfg(unix)]
    Pack(crate::device_interface::PackClient),
}

/// The modem and call audio of this machine, as its device packs declare them (generic Linux without packs).
pub struct MachineCallParts {
    pub backend: Arc<dyn ModemBackend>,
    pub bridge: Arc<dyn CallAudioBridge>,
    pub telephony: CallTelephony,
}

impl MachineCallParts {
    pub fn for_devices(devices: &crate::device_interface::DeviceRegistry) -> Self {
        use crate::device_interface::{builtin, Service, ServiceSource, TelephonyDetection};
        let (backend, telephony): (Arc<dyn ModemBackend>, CallTelephony) = match devices.telephony()
        {
            #[cfg(unix)]
            TelephonyDetection::Declared(ServiceSource::Socket(path)) => {
                let client = crate::device_interface::PackClient::new(Service::Telephony, &path);
                (
                    Arc::new(crate::device_interface::SocketModemBackend::new(
                        client.clone(),
                    )),
                    CallTelephony::Pack(client),
                )
            }
            TelephonyDetection::Declared(source) => {
                if source != ServiceSource::Builtin(builtin::MODEMMANAGER.into()) {
                    crate::logging::warn_with_fields(
                        "calls.modem",
                        "a device pack declares telephony the kernel cannot serve; ModemManager is used",
                        serde_json::json!({ "source": format!("{source:?}") }),
                    );
                }
                (
                    Arc::new(MmcliModemBackend::new()),
                    CallTelephony::ModemManager { guess: false },
                )
            }
            TelephonyDetection::NotDeclared => {
                (Arc::new(MmcliModemBackend::new()), CallTelephony::None)
            }
            TelephonyDetection::Unmanaged => (
                Arc::new(MmcliModemBackend::new()),
                CallTelephony::ModemManager { guess: true },
            ),
        };
        let voice_call_profiles = devices.data_value(Service::Audio, "voice_call_profiles");
        let bridge: Arc<dyn CallAudioBridge> = match devices.provider(Service::Audio) {
            #[cfg(unix)]
            crate::device_interface::Provider::Pack {
                source: ServiceSource::Socket(path),
                ..
            } => Arc::new(crate::device_interface::SocketCallAudioBridge::new(
                crate::device_interface::PackClient::new(Service::Audio, &path),
            )),
            crate::device_interface::Provider::Pack {
                source: ServiceSource::Builtin(name),
                ..
            } if name == builtin::QCOM_Q6_DSP => Arc::new(DspCallBridge::with_profile(
                devices
                    .data_value(Service::Audio, "q6_dsp")
                    .unwrap_or_default(),
                voice_call_profiles,
            )),
            provider => {
                let callaudiod = matches!(
                    &provider,
                    crate::device_interface::Provider::Pack {
                        source: ServiceSource::Builtin(name),
                        ..
                    } if name == builtin::CALLAUDIOD
                );
                if !callaudiod && provider != crate::device_interface::Provider::Generic {
                    crate::logging::warn_with_fields(
                        "calls.audio",
                        "a device pack declares call audio the kernel cannot serve; the generic call audio is used",
                        serde_json::json!({ "provider": format!("{provider:?}") }),
                    );
                }
                Arc::new(GenericCallAudioBridge::new(voice_call_profiles))
            }
        };
        Self {
            backend,
            bridge,
            telephony,
        }
    }
}

/// The kernel's voice did not get the call: the phone's microphone would have stayed on the line.
pub const MICROPHONE_STAYED_ON: &str = "calls_microphone_stayed_on";
/// The modem may have accepted the call although "accept" came back with an error.
const ACCEPT_NOT_CONFIRMED: &str = "calls_accept_not_confirmed";
/// The waits between the attempts to end a call that was perhaps accepted (the last one repeats), and how long one
/// attempt may take.
const UNACCEPTED_RETRY_DELAYS: &[std::time::Duration] = &[
    std::time::Duration::from_millis(300),
    std::time::Duration::from_secs(1),
    std::time::Duration::from_secs(2),
    std::time::Duration::from_secs(5),
];
const UNACCEPTED_END_LIMIT: std::time::Duration = std::time::Duration::from_secs(6);
const DEFAULT_DECLINE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1800);
const MMCLI_DECLINE_RETRY_DELAYS: &[std::time::Duration] = &[
    std::time::Duration::from_millis(150),
    std::time::Duration::from_millis(300),
];
const TEST_DECLINE_RETRY_DELAYS: &[std::time::Duration] =
    &[std::time::Duration::ZERO, std::time::Duration::ZERO];

impl CallService {
    /// The calls of this machine: its modem and call audio come from its device packs ([`MachineCallParts`]).
    pub fn for_machine(
        dir: PathBuf,
        vault: crate::config::UserCredentialVaultConfig,
        dictation: Arc<crate::dictation::DictationService>,
        devices: &crate::device_interface::DeviceRegistry,
    ) -> Arc<Self> {
        let state_root = dir
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.clone());
        let parts = MachineCallParts::for_devices(devices);
        let mut service = Self::build(dir, parts.backend, parts.bridge.clone());
        service.owner_voice = owner_voice::OwnerVoice::for_phone(&state_root);
        service.dictation = Some(dictation.clone());
        service.voice_kit = Arc::new(agent_call::PhoneVoiceKit::new(
            &state_root,
            dictation,
            parts.bridge,
            service.owner_voice.clone(),
        ));
        service.live_voice.vault = Some(vault);
        if matches!(parts.telephony, CallTelephony::ModemManager { .. }) {
            service.decline_retry_delays = MMCLI_DECLINE_RETRY_DELAYS;
        }
        service.telephony = parts.telephony;
        service.into_arc()
    }

    /// The live voice engine; agent calls and the person's voice conversations share it (row 1248).
    pub fn live_voice_sessions(&self) -> &Arc<crate::voice_capabilities::DuplexSessionManager> {
        &self.live_voice.sessions
    }

    /// What an agent's call hears and speaks with on this phone, for the call's record.
    fn local_voice_services(&self) -> Vec<String> {
        let better = self
            .dictation
            .as_ref()
            .is_some_and(|dictation| dictation.uses_parakeet());
        agent_call::local_voice_services(better)
            .map(str::to_owned)
            .into()
    }

    pub fn owner_voice(&self) -> Option<&Arc<owner_voice::OwnerVoice>> {
        self.owner_voice.as_ref()
    }

    pub fn follows_modem_manager(&self) -> bool {
        matches!(self.telephony, CallTelephony::ModemManager { .. })
    }

    /// Whose signals the kernel follows for this machine's calls.
    pub fn telephony(&self) -> &CallTelephony {
        &self.telephony
    }

    /// The calls service of a test kernel: a simulated voice modem `0` and the loopback audio bridge.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_test_modem(dir: PathBuf) -> Arc<Self> {
        Self::with_test_live_voice(dir, crate::voice_capabilities::DuplexSessionManager::new())
    }

    /// A test kernel's calls whose live voice sessions the test configures (keys, a loopback voice service).
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_test_live_voice(
        dir: PathBuf,
        sessions: Arc<crate::voice_capabilities::DuplexSessionManager>,
    ) -> Arc<Self> {
        let backend = Arc::new(MockModemBackend::new());
        let bridge = Arc::new(LoopbackCallBridge::new());
        let voice = Arc::new(voice_fixture::ScriptedVoiceKit::default());
        let mut service = Self::build(dir, backend.clone(), bridge.clone());
        service.remote_audio_factory = Arc::new(remote_audio::LoopbackRemoteAudioFactory::new(
            bridge.clone(),
        ));
        service.test_parts = Some((backend, bridge));
        service.voice_kit = voice.clone();
        service.test_voice = Some(voice);
        service.live_voice.sessions = sessions;
        let state_root = service.dir.parent().unwrap_or(&service.dir).to_path_buf();
        service.owner_voice = Some(owner_voice_fixture::test_service(&state_root).0);
        service.live_voice.start_retry_backoffs = vec![
            std::time::Duration::from_millis(10),
            std::time::Duration::from_millis(20),
        ];
        service.live_voice.mid_call_retry_backoffs = vec![
            std::time::Duration::from_millis(10),
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(30),
        ];
        service.into_arc()
    }

    /// A test kernel's calls on a bridge the test controls (`loopback` is the bridge it wraps).
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_test_bridge(
        dir: PathBuf,
        loopback: Arc<LoopbackCallBridge>,
        bridge: Arc<dyn CallAudioBridge>,
    ) -> Arc<Self> {
        let backend = Arc::new(MockModemBackend::new());
        let voice = Arc::new(voice_fixture::ScriptedVoiceKit::default());
        let mut service = Self::build(dir, backend.clone(), bridge);
        service.remote_audio_factory = Arc::new(remote_audio::LoopbackRemoteAudioFactory::new(
            loopback.clone(),
        ));
        service.test_parts = Some((backend, loopback));
        service.voice_kit = voice.clone();
        service.test_voice = Some(voice);
        service.into_arc()
    }

    /// The scripted caller and recorded agent voice of a test kernel's calls.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_voice(&self) -> Arc<voice_fixture::ScriptedVoiceKit> {
        self.test_voice
            .clone()
            .expect("a test kernel's calls service")
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_parts(&self) -> (Arc<MockModemBackend>, Arc<LoopbackCallBridge>) {
        self.test_parts
            .clone()
            .expect("a test kernel's calls service")
    }

    pub fn with_parts(
        dir: PathBuf,
        backend: Arc<dyn ModemBackend>,
        bridge: Arc<dyn CallAudioBridge>,
    ) -> Arc<Self> {
        Self::build(dir, backend, bridge).into_arc()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_parts_and_decline_timeout(
        dir: PathBuf,
        backend: Arc<dyn ModemBackend>,
        bridge: Arc<dyn CallAudioBridge>,
        decline_timeout: std::time::Duration,
    ) -> Arc<Self> {
        let mut service = Self::build(dir, backend, bridge);
        service.decline_timeout = decline_timeout;
        service.into_arc()
    }

    fn into_arc(self) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            ..self
        })
    }

    /// Calls the kernel ended by itself since the last publish.
    pub fn take_unpublished(&self) -> Vec<crate::local::CallSnapshot> {
        std::mem::take(
            &mut *self
                .unpublished
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    pub fn has_unpublished(&self) -> bool {
        !self
            .unpublished
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty()
    }

    fn build(
        dir: PathBuf,
        backend: Arc<dyn ModemBackend>,
        bridge: Arc<dyn CallAudioBridge>,
    ) -> Self {
        let (policy, policy_warning) = match policy::load_policy(&dir) {
            Ok(policy) => (policy, None),
            Err(error) => {
                let warning = match &error {
                    DaemonError::RelayTransport { code, .. } if code == "calls_policy_invalid" =>
                        "The saved call rules were reset. Choose the call agent again in Phone settings.",
                    _ => "This phone could not read the saved call rules. It is using the default rules.",
                };
                crate::logging::warn_with_fields(
                    "calls.policy",
                    warning,
                    serde_json::json!({
                        "dir": dir.display().to_string(),
                        "error": error.to_string(),
                    }),
                );
                (CallPolicy::default(), Some(warning))
            }
        };
        let call_agent = policy::load_call_agent_ref(&dir);
        let call_agent_usage_limit =
            policy::load_call_agent_usage_limit(&dir, crate::session::unix_epoch_ms());
        let openings = opening::KeptOpenings::new(&dir);
        let remote_audio_factory: Arc<dyn remote_audio::RemoteAudioFactory> =
            Arc::new(remote_audio::BridgeRemoteAudioFactory::new(bridge.clone()));
        Self {
            dir,
            backend,
            bridge,
            state: Mutex::new(CallServiceState {
                policy,
                policy_warning,
                call_agent,
                discovered_run: None,
                start_block: None,
                call_agent_usage_limit,
                active_calls: BTreeMap::new(),
                modem: None,
                calls: BTreeMap::new(),
                modem_ended: BTreeSet::new(),
                kernel_ended: BTreeSet::new(),
                held_back: BTreeMap::new(),
                modem_state_changes: BTreeMap::new(),
                qmi_end_reasons: std::collections::VecDeque::new(),
                reconcile_skipped_acting: false,
            }),
            changes: Default::default(),
            raising_cards: tokio::sync::watch::Sender::new(0),
            voice_kit: Arc::new(agent_call::NoCallVoice),
            owner_voice: None,
            dictation: None,
            live_voice: live_voice::LiveVoiceKit {
                sessions: crate::voice_capabilities::DuplexSessionManager::new(),
                vault: None,
                start_retry_backoffs: live_voice::default_start_retry_backoffs(),
                mid_call_retry_backoffs: live_voice::default_mid_call_retry_backoffs(),
                early_replies: live_voice::early_replies(),
            },
            openings,
            preparing: Mutex::new(None),
            agent_calls: Mutex::new(BTreeMap::new()),
            asked_calls: Mutex::default(),
            call_turn: Mutex::new(None),
            remote_audio_factory,
            handing_over: Mutex::default(),
            hand_over_limit: agent_book::hand_over_limit(),
            remote_audio: Mutex::new(BTreeMap::new()),
            pending_remote_card: Mutex::new(BTreeMap::new()),
            me: std::sync::Weak::new(),
            unpublished: Mutex::new(Vec::new()),
            telephony: CallTelephony::None,
            decline_retry_delays: TEST_DECLINE_RETRY_DELAYS,
            decline_timeout: DEFAULT_DECLINE_TIMEOUT,
            modem_searches: tokio::sync::watch::Sender::new(false),
            modem_ready: tokio::sync::watch::Sender::new(0),
            unaccepted_retry_delays: UNACCEPTED_RETRY_DELAYS,
            ending_unaccepted: tokio::sync::Mutex::new(()),
            reconciling: tokio::sync::Mutex::new(()),
            answer_over: tokio::sync::Notify::new(),
            answer_interrupted: tokio::sync::Notify::new(),
            pending_voice_opens: Mutex::new(BTreeMap::new()),
            audio_ops: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(any(test, feature = "test-support"))]
            test_parts: None,
            #[cfg(any(test, feature = "test-support"))]
            test_voice: None,
        }
    }

    pub fn changes(&self) -> &crate::boundary_stores::RuntimeChangeSignal {
        &self.changes
    }

    pub fn raise_card(&self) -> RaisingCard {
        self.raising_cards.send_modify(|raising| *raising += 1);
        RaisingCard(self.raising_cards.clone())
    }

    /// Returns once every known ringing call has its card. At once when none is being raised.
    pub async fn cards_raised(&self) {
        // The sender lives as long as this service.
        let _ = self
            .raising_cards
            .subscribe()
            .wait_for(|raising| *raising == 0)
            .await;
    }

    fn lock(&self) -> MutexGuard<'_, CallServiceState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn policy(&self) -> CallPolicy {
        self.lock().policy.clone()
    }

    pub fn update_policy(&self, policy: CallPolicy) -> Result<CallPolicy, DaemonError> {
        let mut state = self.lock();
        let saved = policy::save_policy(&self.dir, &policy)?;
        state.policy = saved.clone();
        state.policy_warning = None;
        Ok(saved)
    }

    /// The agent the phone set up for its call agent.
    pub fn call_agent_ref(&self) -> Option<CallAgentRef> {
        self.lock().call_agent.clone()
    }

    pub fn discovered_call_tools(&self, run: &str) -> bool {
        self.lock().discovered_run.as_deref() == Some(run)
    }

    pub fn record_call_tools(&self, run: &str) {
        let mut state = self.lock();
        if state.discovered_run.as_deref() != Some(run) || state.start_block.is_some() {
            state.discovered_run = Some(run.to_owned());
            state.start_block = None;
            drop(state);
            self.changes.record_change();
        }
    }

    pub fn start_block(&self) -> Option<CallAgentStartBlock> {
        self.lock().start_block
    }

    pub fn set_start_block(&self, block: Option<CallAgentStartBlock>) {
        let mut state = self.lock();
        if state.start_block != block {
            state.start_block = block;
            drop(state);
            self.changes.record_change();
        }
    }

    pub fn call_agent_usage_limit(&self) -> Option<CallAgentUsageLimit> {
        self.lock().call_agent_usage_limit.clone()
    }

    pub fn record_call_agent_usage_limit(&self, limit: CallAgentUsageLimit) {
        let mut state = self.lock();
        if let Err(error) = policy::save_call_agent_usage_limit(&self.dir, Some(&limit)) {
            crate::logging::warn_with_fields(
                "calls.policy",
                "could not persist the call agent usage limit",
                serde_json::json!({
                    "dir": self.dir.display().to_string(),
                    "error": error.to_string(),
                }),
            );
        }
        state.call_agent_usage_limit = Some(limit);
        drop(state);
        self.changes.record_change();
    }

    pub fn clear_call_agent_usage_limit(&self) {
        let mut state = self.lock();
        let had_limit = state.call_agent_usage_limit.take().is_some();
        if let Err(error) = policy::save_call_agent_usage_limit(&self.dir, None) {
            crate::logging::warn_with_fields(
                "calls.policy",
                "could not remove the saved call agent usage limit",
                serde_json::json!({
                    "dir": self.dir.display().to_string(),
                    "error": error.to_string(),
                }),
            );
        }
        if had_limit {
            drop(state);
            self.changes.record_change();
        }
    }

    /// Saves the person's call policy with the agent the phone set up for its call agent (none: no call agent).
    pub fn update_policy_and_call_agent(
        &self,
        policy: CallPolicy,
        call_agent: Option<CallAgentRef>,
    ) -> Result<CallPolicy, DaemonError> {
        let mut state = self.lock();
        policy::save_call_agent_ref(&self.dir, call_agent.as_ref())?;
        let runtime_changed = match (&state.policy.call_agent, &policy.call_agent) {
            (Some(old), Some(new)) => !old.same_runtime_target(new),
            (None, None) => false,
            _ => true,
        };
        if state.call_agent != call_agent || runtime_changed {
            state.discovered_run = None;
            state.start_block = None;
            state.call_agent_usage_limit = None;
            if let Err(error) = policy::save_call_agent_usage_limit(&self.dir, None) {
                crate::logging::warn_with_fields(
                    "calls.policy",
                    "could not clear the saved call agent usage limit after policy change",
                    serde_json::json!({
                        "dir": self.dir.display().to_string(),
                        "error": error.to_string(),
                    }),
                );
            }
        }
        state.call_agent = call_agent;
        let saved = policy::save_policy(&self.dir, &policy)?;
        state.policy = saved.clone();
        state.policy_warning = None;
        Ok(saved)
    }

    pub fn policy_warning(&self) -> Option<String> {
        self.lock().policy_warning.map(str::to_owned)
    }

    pub async fn list_modems(&self) -> Result<Vec<ModemInfo>, DaemonError> {
        self.backend.list_modems().await
    }

    pub async fn list_calls(&self, modem_id: &str) -> Result<Vec<ModemCall>, DaemonError> {
        validate_modem_id(modem_id)?;
        self.backend.list_calls(modem_id).await
    }

    pub fn active_calls(&self) -> Vec<ActiveCall> {
        self.lock().active_calls.values().cloned().collect()
    }

    /// Whether the caller now looks this open call's number up in Contacts: only the first one does.
    pub fn begin_contact_lookup(&self, call_id: &str) -> bool {
        self.lock().calls.get_mut(call_id).is_some_and(|tracked| {
            tracked.snapshot.contact_name.is_none()
                && tracked.snapshot.number.is_some()
                && !std::mem::replace(&mut tracked.contact_lookup_attempted, true)
        })
    }

    /// Keeps who the other side of an open call is, for an agent that takes the call later.
    pub fn remember_context(&self, call_id: &str, context: CallContext) {
        if let Some(tracked) = self.lock().calls.get_mut(call_id) {
            if let Some(number) = tracked.snapshot.number.clone() {
                tracked.context = Some((number, context));
            }
        }
    }

    pub fn known_context(&self, call_id: &str) -> Option<CallContext> {
        let state = self.lock();
        let tracked = state.calls.get(call_id)?;
        let (number, context) = tracked.context.as_ref()?;
        (tracked.snapshot.number.as_ref() == Some(number)).then(|| context.clone())
    }

    /// Whether the caller now makes the agent's first words ready for this call: once per call, while the person talks.
    pub fn begin_hand_over_preparation(&self, call_id: &str) -> bool {
        self.lock().calls.get_mut(call_id).is_some_and(|tracked| {
            tracked.snapshot.state == crate::local::CallState::Active
                && tracked.snapshot.handler == crate::local::CallHandler::Person
                && !std::mem::replace(&mut tracked.hand_over_prepared, true)
        })
    }

    /// Contacts did not answer: the call's next change looks its number up again.
    pub fn retry_contact_lookup(&self, call_id: &str) {
        if let Some(tracked) = self.lock().calls.get_mut(call_id) {
            tracked.contact_lookup_attempted = false;
        }
    }

    /// Records the result of a Contacts lookup for an open call and marks it attempted so
    /// subsequent updates for unknown callers do not re-query Contacts.
    pub fn record_contact_lookup(&self, call_id: &str, name: Option<&str>) {
        let mut state = self.lock();
        if let Some(tracked) = state.calls.get_mut(call_id) {
            tracked.contact_lookup_attempted = true;
            if let Some(name) = name {
                if tracked.snapshot.contact_name.is_none() {
                    tracked.snapshot.contact_name = Some(name.to_owned());
                }
            }
        }
    }

    /// Own phone numbers reported by the watched voice modem's SIM, if any.
    pub fn modem_own_numbers(&self) -> Vec<String> {
        self.lock()
            .modem
            .as_ref()
            .map(|modem| modem.own_numbers.clone())
            .unwrap_or_default()
    }

    /// Evaluates policy for an incoming call and either auto-answers, waits for the owner, or declines.
    pub async fn handle_incoming_call(
        &self,
        modem_id: &str,
        call_id: &str,
        minute_of_day: u16,
    ) -> Result<IncomingCallOutcome, DaemonError> {
        validate_modem_id(modem_id)?;
        validate_call_id(call_id)?;
        let calls = self.backend.list_calls(modem_id).await?;
        let call = calls
            .into_iter()
            .find(|entry| entry.id == call_id)
            .ok_or_else(|| {
                refuse(
                    "calls_not_found",
                    format!("Call `{call_id}` on modem `{modem_id}` was not found."),
                    false,
                )
            })?;
        if call.direction != ModemCallDirection::Incoming {
            return Err(refuse(
                "calls_invalid_direction",
                format!("Call `{call_id}` is not an incoming call."),
                false,
            ));
        }

        match self.inbound_decision(&call, minute_of_day).await? {
            InboundDecision::Decline { reason } => Ok(IncomingCallOutcome::Declined {
                call: ModemCall {
                    state: ModemCallState::Terminated,
                    state_reason: Some("declined_by_policy".to_string()),
                    ..call
                },
                reason,
            }),
            InboundDecision::AskOwner { reason } => {
                Ok(IncomingCallOutcome::AwaitingOwner { call, reason })
            }
            InboundDecision::AutoAnswer => {
                let (answered, bridge) = self
                    .answer_call(modem_id, call_id, CallAudioUse::KernelVoice)
                    .await?;
                Ok(IncomingCallOutcome::Answered {
                    call: answered,
                    bridge: bridge.expect("the kernel's call voice answers only with call audio"),
                })
            }
        }
    }

    /// Rejection needs only the modem. Answering needs the runtime to bind a
    /// ready agent first, so leave approved calls ringing during reconciliation.
    async fn inbound_decision(
        &self,
        call: &ModemCall,
        minute_of_day: u16,
    ) -> Result<InboundDecision, DaemonError> {
        let decision = self.policy().evaluate_inbound(&call.number, minute_of_day);
        if matches!(decision, InboundDecision::Decline { .. }) {
            let number = (!call.number.trim().is_empty()).then_some(call.number.as_str());
            self.decline_on_modem(&call.modem_id, &call.id, "policy", number)
                .await?;
            self.lock()
                .active_calls
                .remove(&(call.modem_id.clone(), call.id.clone()));
        }
        Ok(decision)
    }

    async fn start_bridge_blocking(
        &self,
        call_id: &str,
        audio_use: CallAudioUse,
    ) -> Result<BridgeHandle, DaemonError> {
        let _audio = self.audio_ops.lock().await;
        self.start_bridge_held(call_id, audio_use).await
    }

    /// Starts a call's audio; the caller holds `audio_ops`.
    async fn start_bridge_held(
        &self,
        call_id: &str,
        audio_use: CallAudioUse,
    ) -> Result<BridgeHandle, DaemonError> {
        let bridge = Arc::clone(&self.bridge);
        let call_id = call_id.to_string();
        tokio::task::spawn_blocking(move || bridge.start_bridge(&call_id, audio_use))
            .await
            .map_err(|error| {
                refuse(
                    "calls_audio_bridge_failed",
                    format!("Audio bridge start task failed: {error}."),
                    true,
                )
            })?
    }

    async fn stop_bridge_blocking(&self, call_id: &str) -> Result<(), DaemonError> {
        let _audio = self.audio_ops.lock().await;
        self.stop_bridge_held(call_id).await
    }

    /// Stops the audio of a call that ended. While an audio start still runs (callaudiod's mode switch takes
    /// seconds), the stop runs in the background right after it, so the person's hang-up is not held meanwhile.
    async fn stop_bridge_after_end(&self, call_id: &str) -> Result<(), DaemonError> {
        if let Ok(_audio) = self.audio_ops.try_lock() {
            return self.stop_bridge_held(call_id).await;
        }
        let Some(me) = self.me.upgrade() else {
            return self.stop_bridge_blocking(call_id).await;
        };
        let call_id = call_id.to_string();
        tokio::spawn(async move {
            if let Err(error) = me.stop_bridge_blocking(&call_id).await {
                crate::logging::warn_with_fields(
                    "calls.audio",
                    "the call audio of an ended call did not stop cleanly",
                    serde_json::json!({ "modem_call_id": call_id, "error": error.to_string() }),
                );
            }
        });
        Ok(())
    }

    /// Like [`Self::stop_bridge_after_end`], after the two tones that tell the person the other side ended the call.
    /// Plays in the background so the call's end shows at once, holding `audio_ops` until both tones and teardown finish.
    async fn stop_bridge_with_end_tones(&self, call_id: &str) -> Result<(), DaemonError> {
        let Some(me) = self.me.upgrade().filter(|me| me.bridge.plays_end_tones()) else {
            return self.stop_bridge_after_end(call_id).await;
        };
        let Ok(audio) = Arc::clone(&self.audio_ops).try_lock_owned() else {
            return self.stop_bridge_after_end(call_id).await;
        };
        let call_id = call_id.to_string();
        tokio::spawn(async move {
            // Held through both, so the next call's audio starts after them.
            let _audio = audio;
            let (bridge, playing) = (Arc::clone(&me.bridge), call_id.clone());
            let _ = tokio::task::spawn_blocking(move || bridge.play_end_tones(&playing)).await;
            if let Err(error) = me.stop_bridge_held(&call_id).await {
                crate::logging::warn_with_fields(
                    "calls.audio",
                    "the call audio of an ended call did not stop cleanly",
                    serde_json::json!({ "modem_call_id": call_id, "error": error.to_string() }),
                );
            }
        });
        Ok(())
    }

    /// Stops a call's audio; the caller holds `audio_ops`.
    async fn stop_bridge_held(&self, call_id: &str) -> Result<(), DaemonError> {
        let bridge = Arc::clone(&self.bridge);
        let call_id = call_id.to_string();
        tokio::task::spawn_blocking(move || bridge.stop_bridge(&call_id))
            .await
            .map_err(|error| {
                refuse(
                    "calls_audio_bridge_failed",
                    format!("Audio bridge stop task failed: {error}."),
                    true,
                )
            })?
    }

    /// Accepts an incoming call on the modem and starts its audio bridge. For the kernel's call voice the audio comes
    /// first: the caller is connected only once the phone's microphone is off (row 1904), and without the call audio
    /// the call is not accepted and rings on. A person's call is theirs as soon as the modem accepted it: its audio
    /// starts in the background (callaudiod's mode switch takes seconds) and the call goes on without it when it fails.
    pub async fn answer_call(
        &self,
        modem_id: &str,
        call_id: &str,
        audio_use: CallAudioUse,
    ) -> Result<(ModemCall, Option<BridgeHandle>), DaemonError> {
        validate_modem_id(modem_id)?;
        validate_call_id(call_id)?;
        if self.is_unaccepted(modem_id, call_id) {
            return Err(still_ending());
        }

        let bridge = self.audio_before_accept(call_id, audio_use).await?;
        match self.backend.accept_call(modem_id, call_id).await {
            Ok(accepted) => Ok(self
                .start_answered(modem_id, call_id, accepted, bridge, audio_use)
                .await),
            Err(error) => {
                if let Some(bridge) = bridge {
                    self.give_back_unaccepted(modem_id, call_id, bridge, &error)
                        .await;
                }
                Err(error)
            }
        }
    }

    /// The call audio that has to stand before the modem accepts a call: for the kernel's call voice the phone's
    /// microphone is off once this returns.
    async fn audio_before_accept(
        &self,
        call_id: &str,
        audio_use: CallAudioUse,
    ) -> Result<Option<BridgeHandle>, DaemonError> {
        match audio_use {
            CallAudioUse::Person => Ok(None),
            CallAudioUse::KernelVoice => self
                .start_bridge_blocking(call_id, audio_use)
                .await
                .map(Some),
        }
    }

    /// The entry of a call the modem just accepted, and the audio of a person's call.
    async fn start_answered(
        &self,
        modem_id: &str,
        call_id: &str,
        mut accepted: ModemCall,
        bridge: Option<BridgeHandle>,
        audio_use: CallAudioUse,
    ) -> (ModemCall, Option<BridgeHandle>) {
        let started_at_ms = accepted
            .started_at_ms
            .unwrap_or_else(crate::session::unix_epoch_ms);
        accepted.started_at_ms = Some(started_at_ms);

        self.lock().active_calls.insert(
            (modem_id.to_string(), call_id.to_string()),
            ActiveCall {
                modem_id: modem_id.to_string(),
                call: accepted.clone(),
                bridge: bridge.clone(),
                started_at_ms,
                unaccepted: false,
            },
        );
        if matches!(audio_use, CallAudioUse::Person) {
            self.start_person_audio(modem_id, call_id).await;
        }
        (accepted, bridge)
    }

    /// The modem did not confirm that it accepted the call for the kernel's voice. It may have accepted it all the same,
    /// or do so later: only a refused call that still rings goes on ringing. Any other is ended before the phone's
    /// microphone goes back to it, and while its end is not known the microphone stays off (`ActiveCall::unaccepted`).
    async fn give_back_unaccepted(
        &self,
        modem_id: &str,
        call_id: &str,
        bridge: BridgeHandle,
        error: &DaemonError,
    ) {
        let refused = matches!(
            error,
            DaemonError::RelayTransport { code, .. } if code == "calls_modem_command_failed"
        );
        let rings_on_or_gone = is_call_already_gone_error(error)
            || (refused && self.still_rings(modem_id, call_id).await);
        let ended = !rings_on_or_gone && self.end_unaccepted(modem_id, call_id).await;
        if !rings_on_or_gone && !ended {
            crate::logging::warn_with_fields(
                "calls.modem",
                "the end of a call that was not accepted is not known; the phone's microphone stays off until it is",
                serde_json::json!({ "modem_call_id": call_id }),
            );
            self.lock().active_calls.insert(
                (modem_id.to_string(), call_id.to_string()),
                ActiveCall {
                    modem_id: modem_id.to_string(),
                    call: ModemCall {
                        id: call_id.to_string(),
                        modem_id: modem_id.to_string(),
                        dbus_path: String::new(),
                        number: String::new(),
                        direction: ModemCallDirection::Incoming,
                        state: ModemCallState::Unknown,
                        state_reason: None,
                        audio_port: None,
                        audio_format: None,
                        started_at_ms: None,
                    },
                    started_at_ms: crate::session::unix_epoch_ms(),
                    bridge: Some(bridge),
                    unaccepted: true,
                },
            );
            self.settle_unaccepted(modem_id, call_id, false);
            return;
        }
        self.stop_unaccepted_audio(call_id).await;
        if ended {
            self.settle_unaccepted(modem_id, call_id, true);
        }
    }

    /// Gives the phone's microphone back after a call that is known not to be connected.
    async fn stop_unaccepted_audio(&self, call_id: &str) {
        if let Err(error) = self.stop_bridge_blocking(call_id).await {
            crate::logging::warn_with_fields(
                "calls.audio",
                "the call audio of a call that was not accepted did not stop cleanly",
                serde_json::json!({ "modem_call_id": call_id, "error": error.to_string() }),
            );
        }
    }

    async fn still_rings(&self, modem_id: &str, call_id: &str) -> bool {
        matches!(
            self.backend.read_call(modem_id, call_id).await,
            Ok(call) if call.is_declinable_incoming()
        )
    }

    fn is_unaccepted(&self, modem_id: &str, call_id: &str) -> bool {
        self.lock()
            .active_calls
            .get(&(modem_id.to_string(), call_id.to_string()))
            .is_some_and(|active| active.unaccepted)
    }

    /// One attempt to end a call the modem may have connected; true once it is known to be over. A call that still
    /// rings is rejected on the network like a declined one: on a Qualcomm phone ModemManager calls a ringing call
    /// "terminated" after its own hang-up although the caller hears it ring on. Only a connected call is hung up.
    async fn end_unaccepted(&self, modem_id: &str, call_id: &str) -> bool {
        let _one_at_a_time = self.ending_unaccepted.lock().await;
        let (log_id, number) = self
            .lock()
            .calls
            .iter()
            .find(|(_, tracked)| tracked.modem_id == modem_id && tracked.modem_call_id == call_id)
            .map_or_else(
                || ("unaccepted".to_string(), None),
                |(id, tracked)| (id.clone(), tracked.snapshot.number.clone()),
            );
        // Whether the modem says that the call is over, and whether it is connected.
        let look = || async {
            match self.backend.read_call(modem_id, call_id).await {
                Ok(call) => (
                    call.state == ModemCallState::Terminated,
                    call.state != ModemCallState::Terminated && !call.is_declinable_incoming(),
                ),
                Err(error) => (is_call_already_gone_error(&error), false),
            }
        };
        let attempt = async {
            let not_ringing = match self
                .decline_on_modem(modem_id, call_id, &log_id, number.as_deref())
                .await
            {
                Ok(()) => return true,
                Err(DaemonError::RelayTransport { code, .. }) => code == "call_not_ringing",
                Err(_) => false,
            };
            // "Not found" says only that nothing rings, which is also so once the call is connected: look, and take
            // the time for it that a slow phone service needs.
            let (over, connected) = look().await;
            if over || !(connected || not_ringing) {
                return over;
            }
            if let Err(error) = self.backend.hangup_call(modem_id, call_id).await {
                if is_call_already_gone_error(&error) {
                    return true;
                }
            }
            look().await.0
        };
        tokio::time::timeout(UNACCEPTED_END_LIMIT, attempt)
            .await
            .unwrap_or(false)
    }

    /// Keeps trying in the background until a call that was not accepted is over (`ended`: it is), then closes it here
    /// and gives the microphone back. No signal of the modem is needed, and the person can end it meanwhile.
    fn settle_unaccepted(&self, modem_id: &str, call_id: &str, mut ended: bool) {
        let Some(me) = self.me.upgrade() else {
            return;
        };
        let (modem_id, call_id) = (modem_id.to_string(), call_id.to_string());
        tokio::spawn(async move {
            let delays = me.unaccepted_retry_delays;
            for attempt in 0.. {
                tokio::time::sleep(delays[attempt.min(delays.len() - 1)]).await;
                if !ended {
                    if !me.is_unaccepted(&modem_id, &call_id) {
                        return;
                    }
                    ended = me.end_unaccepted(&modem_id, &call_id).await;
                }
                if ended && me.close_ended(&modem_id, &call_id).await {
                    return;
                }
            }
        });
    }

    /// Starts the audio of the person's call (an entry in `active_calls` without its bridge yet) in the background.
    /// The start holds `audio_ops` from here: a hang-up meanwhile ends the call on the modem at once and stops the
    /// audio once it started; a call that already ended gets none.
    pub async fn start_person_audio(&self, modem_id: &str, call_id: &str) {
        let Some(me) = self.me.upgrade() else {
            return;
        };
        let audio = Arc::clone(&self.audio_ops).lock_owned().await;
        let key = (modem_id.to_string(), call_id.to_string());
        tokio::spawn(async move {
            let _audio = audio;
            if !me.lock().active_calls.contains_key(&key) {
                return;
            }
            match me.start_bridge_held(&key.1, CallAudioUse::Person).await {
                // A call that ended while its audio started has no entry: its stop waits for `audio_ops`, runs next.
                Ok(handle) => {
                    if let Some(active) = me.lock().active_calls.get_mut(&key) {
                        active.bridge = Some(handle);
                    }
                }
                Err(error) => crate::logging::warn_with_fields(
                    "calls.audio",
                    "the person's call goes on without the phone's call audio",
                    serde_json::json!({ "call_id": key.1, "error": error.to_string() }),
                ),
            }
        });
    }

    /// Waits until no call audio start or stop runs.
    pub async fn audio_settled(&self) {
        drop(self.audio_ops.lock().await);
    }

    pub fn emergency_numbers(&self) -> Vec<String> {
        self.lock()
            .modem
            .as_ref()
            .map(|modem| modem.emergency_numbers.clone())
            .unwrap_or_default()
    }

    /// Resolves the SIM's home country (strictly from `sim_home_mcc`, else unambiguous `+`
    /// calling code in `own_numbers`, never from the visited network) and the SIM's emergency
    /// numbers. Used by SMS so calls and texts share one phone-number rule (row 3135).
    pub async fn sim_home_country_and_emergency_numbers(
        &self,
    ) -> (Option<crate::phone_number::CountryDialRule>, Vec<String>) {
        let mut emergency_numbers = self.emergency_numbers();
        let modem = match self
            .backend
            .list_modems()
            .await
            .ok()
            .and_then(|mut modems| {
                modems
                    .iter()
                    .position(|modem| modem.voice_capable)
                    .map(|idx| modems.remove(idx))
                    .or_else(|| modems.into_iter().next())
            }) {
            Some(modem) => Some(modem),
            None => self.lock().modem.clone(),
        };
        let Some(modem) = modem else {
            return (None, emergency_numbers);
        };
        for number in modem.emergency_numbers {
            if !emergency_numbers.contains(&number) {
                emergency_numbers.push(number);
            }
        }
        if emergency_numbers.is_empty() {
            if let Some(sim_id) = modem.sim_id.as_deref() {
                if let Ok(sim_numbers) = self.backend.list_sim_emergency_numbers(sim_id).await {
                    emergency_numbers = sim_numbers;
                }
            }
        }
        let sim_home_mcc = if modem.sim_home_mcc.is_some() {
            modem.sim_home_mcc.clone()
        } else if let Some(sim_id) = modem.sim_id.as_deref() {
            self.backend.read_sim_home_mcc(sim_id).await.ok().flatten()
        } else {
            None
        };
        let home =
            crate::phone_number::resolve_home_country(sim_home_mcc.as_deref(), &modem.own_numbers);
        (home, emergency_numbers)
    }

    pub fn emergency_dial_number(&self, number: &str) -> Option<String> {
        emergency::emergency_dial_number(number, &self.emergency_numbers())
    }

    pub fn is_emergency_number(&self, number: &str) -> bool {
        self.emergency_dial_number(number).is_some()
    }

    async fn dial(
        &self,
        modem_id: &str,
        number: &str,
        source: dial_country::DialSource,
    ) -> Result<(ModemCall, String), DaemonError> {
        // An emergency uses the short number accepted by the modem even while
        // roaming or unregistered. Keep the person's number in call history.
        if let Some(short) = self.emergency_dial_number(number) {
            let call = self.backend.create_and_start_call(modem_id, &short).await?;
            return Ok((call, number.to_owned()));
        }
        let mut dial_number = number.to_owned();
        // A SIM swap can leave the watched modem voice-capable but unregistered.
        let modems = self.backend.list_modems().await.map_err(|_| {
            refuse(
                "call_service_unavailable",
                "Could not check mobile service. Try again in a moment.",
                true,
            )
        })?;
        let modem = modems
            .iter()
            .find(|modem| modem.id == modem_id && modem.voice_capable)
            .ok_or_else(|| {
                refuse(
                    "call_service_unavailable",
                    "The phone is not ready. Wait for mobile service, then try again.",
                    true,
                )
            })?;
        if let Some(short) = emergency::emergency_dial_number(number, &modem.emergency_numbers) {
            let call = self.backend.create_and_start_call(modem_id, &short).await?;
            return Ok((call, number.to_owned()));
        }
        if !matches!(
            modem.state.as_str(),
            "registered" | "connecting" | "connected" | "disconnecting"
        ) {
            return Err(refuse(
                "call_service_unavailable",
                "Only emergency numbers are available. Wait for mobile service, then try again.",
                true,
            ));
        }
        let needs_country_qualification = source
            == dial_country::DialSource::SavedContactWithoutCountryCode
            && dial_country::needs_abroad_qualification(number)
            && (modem.is_roaming() || modem.network_operator_code.is_some());
        if needs_country_qualification || number.starts_with("00") {
            let sim_home_mcc = if !needs_country_qualification {
                None
            } else if modem.sim_home_mcc.is_some() {
                modem.sim_home_mcc.clone()
            } else if let Some(sim_id) = modem.sim_id.as_deref() {
                self.backend.read_sim_home_mcc(sim_id).await.ok().flatten()
            } else {
                None
            };
            dial_number =
                dial_country::qualify_for_dial(number, source, modem, sim_home_mcc.as_deref());
        }
        let call = self
            .backend
            .create_and_start_call(modem_id, &dial_number)
            .await?;
        Ok((call, dial_number))
    }

    /// Hangs up a call and tears down its audio bridge without leaking state.
    pub async fn hangup_call(&self, modem_id: &str, call_id: &str) -> Result<(), DaemonError> {
        validate_modem_id(modem_id)?;
        validate_call_id(call_id)?;
        let key = (modem_id.to_string(), call_id.to_string());
        match self.backend.hangup_call(modem_id, call_id).await {
            Ok(()) => {
                // Removed first: an audio start still waiting for its turn then finds the call ended.
                self.lock().active_calls.remove(&key);
                self.stop_bridge_after_end(call_id).await
            }
            Err(error) if is_call_already_gone_error(&error) => {
                let removed = self.lock().active_calls.remove(&key).is_some();
                if removed {
                    let _ = self.stop_bridge_after_end(call_id).await;
                }
                Err(error)
            }
            Err(error)
                if matches!(
                    &error,
                    DaemonError::RelayTransport { code, .. }
                        if code == "calls_modem_command_failed"
                ) && self.lock().active_calls.contains_key(&key) =>
            {
                // If the modem already transitioned the call to Terminated or removed it,
                // treat hang-up as idempotent and tear down local state cleanly.
                let already_ended =
                    self.backend
                        .list_calls(modem_id)
                        .await
                        .ok()
                        .is_some_and(|calls| {
                            calls
                                .iter()
                                .find(|call| call.id == call_id)
                                .is_none_or(|call| call.state == modem::ModemCallState::Terminated)
                        });
                if already_ended {
                    crate::logging::info_with_fields(
                        "calls.modem",
                        "hangup confirmed modem call already terminated; cleaning up idempotently",
                        serde_json::json!({ "modem_id": modem_id, "modem_call_id": call_id }),
                    );
                    self.lock().active_calls.remove(&key);
                    self.stop_bridge_after_end(call_id).await
                } else {
                    Err(error)
                }
            }
            Err(error) => Err(error),
        }
    }

    /// Sends validated DTMF tones (`[0-9A-D*#]`) on an active call.
    pub async fn send_dtmf(
        &self,
        modem_id: &str,
        call_id: &str,
        tones: &str,
    ) -> Result<(), DaemonError> {
        validate_modem_id(modem_id)?;
        validate_call_id(call_id)?;
        validate_dtmf_tones(tones)?;
        // A modem diagnostic can contain the command arguments, including the tones.
        self.backend
            .send_dtmf(modem_id, call_id, tones)
            .await
            .map_err(|_| {
                refuse(
                    "call_dtmf_failed",
                    "The phone could not send the keypad tones. Try again.",
                    false,
                )
            })
    }

    /// The voice an agent call starts with, decided before the call is answered or placed: the person's live voice
    /// when it is on and its key is saved, else the step-by-step voices with the reason.
    pub async fn plan_call_voice(
        &self,
        owner_id: &str,
        live_voice: &crate::voice_capabilities::LiveVoiceSettings,
    ) -> Result<crate::voice_capabilities::LiveVoicePick, DaemonError> {
        use crate::voice_capabilities::{LiveVoiceMode, LiveVoicePick};
        if live_voice.mode == LiveVoiceMode::Off {
            return Ok(live_voice.pick(&[]));
        }
        let keys = self
            .live_voice
            .sessions
            .configured_duplex_providers(owner_id, self.live_voice.vault.clone())
            .await?;
        if keys.vault_locked {
            return Ok(LiveVoicePick::StepByStep {
                reason: Some("Unlock this phone's Vault to use live voice on calls.".to_owned()),
            });
        }
        Ok(live_voice.pick(&keys.provider_ids))
    }

    /// Whether the phone's own cascade voice (local Piper runtime + model) can speak on a call now.
    pub fn local_voice_ready(&self) -> bool {
        self.voice_kit.cascade_ready()
    }

    /// Checks whether at least one voice can speak for an agent call (row 2224):
    /// - if the phone's own local voice is ready, cascade can always speak (`Ok(())`);
    /// - otherwise a live voice must be planned (`LiveVoicePick::Live`); live voice is verified
    ///   before accepting on the modem or cutting the microphone, so topping up credit or waiting
    ///   out a rate limit works on the next call without changing phone settings.
    pub async fn check_call_voice_ready(
        &self,
        owner_id: &str,
        live_voice: &crate::voice_capabilities::LiveVoiceSettings,
    ) -> Result<(), String> {
        use crate::voice_capabilities::LiveVoicePick;
        if self.local_voice_ready() {
            return Ok(());
        }
        match self.plan_call_voice(owner_id, live_voice).await {
            Ok(LiveVoicePick::Live { .. }) => Ok(()),
            Ok(LiveVoicePick::StepByStep { reason }) => {
                Err(live_voice::no_cascade_voice_note(reason.as_deref()))
            }
            Err(_) => Err(live_voice::no_cascade_voice_note(None)),
        }
    }

    /// Hangs up any active calls whose duration reached `policy.max_call_duration_secs`.
    pub async fn enforce_max_duration(&self, now_ms: u64) -> Result<Vec<String>, DaemonError> {
        let expired: Vec<(String, String)> = {
            let state = self.lock();
            let max_duration_ms = u64::from(state.policy.max_call_duration_secs) * 1000;
            state
                .active_calls
                .values()
                // A call that was not accepted has its own way to its end.
                .filter(|active| !active.unaccepted)
                .filter(|active| now_ms.saturating_sub(active.started_at_ms) >= max_duration_ms)
                .map(|active| (active.modem_id.clone(), active.call.id.clone()))
                .collect()
        };

        let mut terminated = Vec::with_capacity(expired.len());
        let mut first_error = None;
        for (modem_id, call_id) in expired {
            match self.hangup_call(&modem_id, &call_id).await {
                Ok(()) => terminated.push(call_id),
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(terminated)
    }
}

fn still_ending() -> DaemonError {
    refuse("call_ending", "The phone is still ending this call.", true)
}

fn is_call_already_gone_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("already terminated")
        || lower.contains("does not exist")
        || lower.contains("call not found")
        || lower.contains("couldn't find call")
        || lower.contains("no such object")
}

fn is_call_already_gone_error(error: &DaemonError) -> bool {
    match error {
        DaemonError::RelayTransport { code, message, .. } => {
            code == "calls_not_found" || is_call_already_gone_message(message)
        }
        DaemonError::LocalTransport { message, .. } => is_call_already_gone_message(message),
        _ => false,
    }
}
