// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1052: bidirectional call audio streamed between the phone kernel's call audio bridge and one remote client.
//!
//! The phone kernel owns the call's DSP routes and keeps the phone's physical handset microphone cut while a remote
//! client holds the stream (`CallAudioUse::KernelVoice`). Downlink caller audio is captured in 40 ms mono S16_LE
//! frames and pushed to the attached client over the `call_audio` kernel resource feed; uplink frames from that
//! client flow directly into the call's persistent ALSA playback pipe (or `LoopbackCallBridge` in tests).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use super::agent_loop::{resample_pcm16_linear, CallAudioSink};
use super::alsa_bridge::CallAudioCapture;
use super::bridge::{
    BridgeHandle, CallAudioBridge, LoopbackCallBridge, DEFAULT_CALL_SAMPLE_RATE_HZ,
};
use super::refuse;
use crate::error::DaemonError;

/// Maximum decoded bytes accepted in one remote uplink `PushAudio` frame (32 KiB = 1.0 s at 16 kHz mono s16le).
pub const MAX_REMOTE_AUDIO_FRAME_BYTES: usize = 32 * 1024;
/// Downlink capture chunk size: 40 ms at 16 kHz mono s16le (640 samples = 1280 bytes).
pub const REMOTE_DOWNLINK_FRAME_BYTES: usize = 1_280;
/// Bounded broadcast queue depth (~2.5 s at 25 frames/s); lagged receivers skip stale audio instead of growing memory.
const DOWNLINK_BROADCAST_CAPACITY: usize = 64;

/// One event delivered to the client watching `call_audio` for a live `stream_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemoteAudioEvent {
    Frame {
        seq: u64,
        sample_rate_hz: u32,
        channels: u16,
        pcm_base64: String,
    },
    Ended {
        reason: String,
    },
}

/// Summary returned when a remote audio stream attaches to a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachedRemoteAudio {
    pub call_id: String,
    pub stream_id: String,
    pub sample_rate_hz: u32,
    pub channels: u16,
}

/// Capture + playback stream pair for one remote call audio session.
pub type RemoteAudioPair = (Box<dyn CallAudioCapture>, Arc<dyn CallAudioSink>);

/// Opens the capture and playback sides of a bridged call for remote streaming.
pub trait RemoteAudioFactory: Send + Sync {
    fn open(
        &self,
        handle: &BridgeHandle,
        stopped: Arc<AtomicBool>,
    ) -> Result<RemoteAudioPair, DaemonError>;
}

/// Production factory: the streams the call's audio bridge opens for the kernel ([`CallAudioBridge::open_streams`]),
/// so the device decides where a call's audio is.
pub struct BridgeRemoteAudioFactory {
    bridge: Arc<dyn CallAudioBridge>,
}

impl BridgeRemoteAudioFactory {
    pub fn new(bridge: Arc<dyn CallAudioBridge>) -> Self {
        Self { bridge }
    }
}

impl RemoteAudioFactory for BridgeRemoteAudioFactory {
    fn open(
        &self,
        handle: &BridgeHandle,
        _stopped: Arc<AtomicBool>,
    ) -> Result<RemoteAudioPair, DaemonError> {
        self.bridge.open_streams(handle)
    }
}

/// Deterministic test factory reading/writing PCM directly through a [`LoopbackCallBridge`].
pub struct LoopbackRemoteAudioFactory {
    bridge: Arc<LoopbackCallBridge>,
}

impl LoopbackRemoteAudioFactory {
    pub fn new(bridge: Arc<LoopbackCallBridge>) -> Self {
        Self { bridge }
    }
}

impl RemoteAudioFactory for LoopbackRemoteAudioFactory {
    fn open(
        &self,
        handle: &BridgeHandle,
        stopped: Arc<AtomicBool>,
    ) -> Result<RemoteAudioPair, DaemonError> {
        let capture = LoopbackRemoteCapture {
            bridge: Arc::clone(&self.bridge),
            call_id: handle.call_id.clone(),
            stopped,
            pending: Vec::new(),
        };
        let sink = LoopbackRemoteSink {
            bridge: Arc::clone(&self.bridge),
            call_id: handle.call_id.clone(),
        };
        Ok((Box::new(capture), Arc::new(sink)))
    }
}

struct LoopbackRemoteCapture {
    bridge: Arc<LoopbackCallBridge>,
    call_id: String,
    stopped: Arc<AtomicBool>,
    pending: Vec<u8>,
}

impl CallAudioCapture for LoopbackRemoteCapture {
    fn read_16khz_frame(&mut self, buf: &mut [u8]) -> Result<usize, DaemonError> {
        if self.stopped.load(Ordering::Acquire) || buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.stopped.load(Ordering::Acquire) || !self.bridge.is_bridged(&self.call_id) {
                return Ok(0);
            }
            if self.pending.is_empty() {
                let chunk = self.bridge.take_rx_audio(&self.call_id);
                if !chunk.is_empty() {
                    self.pending = chunk;
                }
            }
            if !self.pending.is_empty() {
                let take = self.pending.len().min(buf.len());
                buf[..take].copy_from_slice(&self.pending[..take]);
                self.pending.drain(..take);
                return Ok(take);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn stop_capture(&mut self) -> Result<(), DaemonError> {
        self.stopped.store(true, Ordering::Release);
        Ok(())
    }
}

struct LoopbackRemoteSink {
    bridge: Arc<LoopbackCallBridge>,
    call_id: String,
}

impl CallAudioSink for LoopbackRemoteSink {
    fn write_16khz_pcm(&self, pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
        self.bridge.push_tx_audio(&self.call_id, pcm_16khz_s16le)
    }

    fn stop_playback(&self) -> Result<(), DaemonError> {
        Ok(())
    }
}

/// Validates and decodes one remote uplink PCM frame, resampling to the bridge's sample rate when needed.
pub fn decode_remote_uplink_pcm(
    pcm_base64: &str,
    sample_rate_hz: u32,
    target_rate_hz: u32,
) -> Result<Vec<u8>, DaemonError> {
    if !matches!(sample_rate_hz, 8_000 | 16_000) {
        return Err(refuse(
            "call_audio_invalid_rate",
            format!("Unsupported call audio sample rate `{sample_rate_hz}`; use 8000 or 16000 Hz."),
            false,
        ));
    }
    let pcm = base64::engine::general_purpose::STANDARD
        .decode(pcm_base64)
        .map_err(|error| {
            refuse(
                "call_audio_invalid_pcm",
                format!("Invalid base64 call audio frame: {error}."),
                false,
            )
        })?;
    if pcm.is_empty() || pcm.len() > MAX_REMOTE_AUDIO_FRAME_BYTES || !pcm.len().is_multiple_of(2) {
        return Err(refuse(
            "call_audio_invalid_pcm",
            format!(
                "Call audio frame must be 2..={MAX_REMOTE_AUDIO_FRAME_BYTES} even bytes of mono S16_LE PCM."
            ),
            false,
        ));
    }
    if sample_rate_hz == target_rate_hz {
        Ok(pcm)
    } else {
        Ok(resample_pcm16_linear(&pcm, sample_rate_hz, target_rate_hz))
    }
}

/// Live remote audio stream bound exclusively to one call and one `stream_id`.
pub struct RemoteAudioSession {
    pub call_id: String,
    pub stream_id: String,
    pub sample_rate_hz: u32,
    pub channels: u16,
    muted: AtomicBool,
    stopped: Arc<AtomicBool>,
    sink: Arc<dyn CallAudioSink>,
    events: broadcast::Sender<RemoteAudioEvent>,
    capture_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl RemoteAudioSession {
    pub fn start(
        call_id: String,
        handle: &BridgeHandle,
        factory: &dyn RemoteAudioFactory,
        initial_muted: bool,
    ) -> Result<Arc<Self>, DaemonError> {
        let stopped = Arc::new(AtomicBool::new(false));
        let (mut capture, sink) = factory.open(handle, Arc::clone(&stopped))?;
        let stream_id = format!("stream-{:016x}", rand::random::<u64>());
        let sample_rate_hz = if handle.sample_rate_hz == 0 {
            DEFAULT_CALL_SAMPLE_RATE_HZ
        } else {
            handle.sample_rate_hz
        };
        let channels = handle.channels.max(1);
        let (events, _) = broadcast::channel(DOWNLINK_BROADCAST_CAPACITY);

        let thread_stopped = Arc::clone(&stopped);
        let thread_events = events.clone();
        let thread_call_id = call_id.clone();
        let frame_bytes = ((sample_rate_hz as usize * 40) / 1000) * 2;
        let frame_bytes = frame_bytes.clamp(320, REMOTE_DOWNLINK_FRAME_BYTES * 2);

        let join = std::thread::Builder::new()
            .name(format!(
                "call-remote-rx-{}",
                &stream_id[..13.min(stream_id.len())]
            ))
            .spawn(move || {
                let mut buf = vec![0u8; frame_bytes];
                let mut seq: u64 = 0;
                while !thread_stopped.load(Ordering::Acquire) {
                    match capture.read_16khz_frame(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let valid = n - (n % 2);
                            if valid == 0 {
                                continue;
                            }
                            seq = seq.wrapping_add(1);
                            let pcm_base64 =
                                base64::engine::general_purpose::STANDARD.encode(&buf[..valid]);
                            let _ = thread_events.send(RemoteAudioEvent::Frame {
                                seq,
                                sample_rate_hz,
                                channels,
                                pcm_base64,
                            });
                        }
                        Err(error) => {
                            crate::logging::warn_with_fields(
                                "calls.remote_audio",
                                "remote call audio capture stopped with error",
                                serde_json::json!({
                                    "call_id": thread_call_id,
                                    "error": error.to_string(),
                                }),
                            );
                            break;
                        }
                    }
                }
                let _ = capture.stop_capture();
                if !thread_stopped.swap(true, Ordering::AcqRel) {
                    let _ = thread_events.send(RemoteAudioEvent::Ended {
                        reason: "capture_ended".into(),
                    });
                }
            })
            .map_err(|error| {
                let _ = sink.stop_playback();
                refuse(
                    "call_audio_stream_failed",
                    format!("Could not start remote call audio capture thread: {error}."),
                    true,
                )
            })?;

        Ok(Arc::new(Self {
            call_id,
            stream_id,
            sample_rate_hz,
            channels,
            muted: AtomicBool::new(initial_muted),
            stopped,
            sink,
            events,
            capture_thread: Mutex::new(Some(join)),
        }))
    }

    pub fn info(&self) -> AttachedRemoteAudio {
        AttachedRemoteAudio {
            call_id: self.call_id.clone(),
            stream_id: self.stream_id.clone(),
            sample_rate_hz: self.sample_rate_hz,
            channels: self.channels,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<RemoteAudioEvent> {
        self.events.subscribe()
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Release);
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Acquire)
    }

    pub fn push_uplink_pcm(
        &self,
        pcm_base64: &str,
        sample_rate_hz: u32,
    ) -> Result<(), DaemonError> {
        if self.is_stopped() {
            return Err(refuse(
                "call_audio_not_attached",
                "This remote call audio stream has ended.",
                false,
            ));
        }
        let pcm = decode_remote_uplink_pcm(pcm_base64, sample_rate_hz, self.sample_rate_hz)?;
        if self.is_muted() {
            return Ok(());
        }
        self.sink.write_16khz_pcm(&pcm)
    }

    pub fn stop(&self, reason: &str) {
        if !self.stopped.swap(true, Ordering::AcqRel) {
            let _ = self.sink.stop_playback();
            let _ = self.events.send(RemoteAudioEvent::Ended {
                reason: reason.to_string(),
            });
        }
    }

    pub fn stop_and_join(&self, reason: &str) {
        self.stop(reason);
        if let Some(handle) = self
            .capture_thread
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for RemoteAudioSession {
    fn drop(&mut self) {
        self.stop("dropped");
    }
}

impl super::CallService {
    /// Records whether a pending ringing/hand-over card decision came from a remote client (`!from_the_phone`).
    pub fn mark_pending_remote_card(&self, call_id: &str, remote: bool) {
        self.pending_remote_card
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(call_id.to_string(), remote);
    }

    pub fn take_pending_remote_card(&self, call_id: &str) -> bool {
        self.pending_remote_card
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(call_id)
            .unwrap_or(false)
    }

    fn remote_audio_lock(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::BTreeMap<String, Arc<RemoteAudioSession>>>
    {
        self.remote_audio
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Updates mute state on an active remote audio stream, returning true if a remote stream owns this call.
    pub fn set_remote_audio_muted(&self, call_id: &str, muted: bool) -> bool {
        let session = self
            .remote_audio_lock()
            .get(call_id)
            .filter(|session| !session.is_stopped())
            .cloned();
        if let Some(session) = session {
            session.set_muted(muted);
            true
        } else {
            false
        }
    }

    /// Stops and removes any active remote audio session for `call_id`.
    pub fn stop_remote_audio(&self, call_id: &str, reason: &str) {
        let session = self.remote_audio_lock().remove(call_id);
        if let Some(session) = session {
            session.stop(reason);
        }
    }

    fn ensure_remote_audio_available(&self, call_id: &str) -> Result<(), DaemonError> {
        let mut active = self.remote_audio_lock();
        if let Some(existing) = active.get(call_id) {
            if !existing.is_stopped() {
                return Err(refuse(
                    "call_audio_already_attached",
                    "Another device already holds the audio for this call.",
                    false,
                ));
            }
            active.remove(call_id);
        }
        Ok(())
    }

    /// Opens an exclusive remote audio session on `handle` for `call_id`.
    async fn start_remote_session(
        &self,
        call_id: &str,
        handle: BridgeHandle,
        initial_muted: bool,
    ) -> Result<Arc<RemoteAudioSession>, DaemonError> {
        self.ensure_remote_audio_available(call_id)?;
        let factory = Arc::clone(&self.remote_audio_factory);
        let owned_call_id = call_id.to_string();
        let session = tokio::task::spawn_blocking(move || {
            RemoteAudioSession::start(owned_call_id, &handle, factory.as_ref(), initial_muted)
        })
        .await
        .map_err(|error| refuse("call_audio_stream_failed", error.to_string(), true))??;

        let mut active = self.remote_audio_lock();
        if active
            .get(call_id)
            .is_some_and(|existing| !existing.is_stopped())
        {
            session.stop("race");
            return Err(refuse(
                "call_audio_already_attached",
                "Another device already holds the audio for this call.",
                false,
            ));
        }
        active.insert(call_id.to_string(), Arc::clone(&session));
        Ok(session)
    }

    /// A remote client answers a ringing call: answers with the phone handset mic cut (`KernelVoice`)
    /// and attaches bidirectional call audio to that client.
    pub async fn answer_for_remote(
        &self,
        call_id: &str,
        actor: crate::local::CallActor,
    ) -> Result<crate::local::CallSnapshot, DaemonError> {
        if self.take_over_running_answer(call_id).await
            && self.open_call(call_id).is_some_and(|call| {
                call.state == crate::local::CallState::Active
                    && matches!(call.handler, crate::local::CallHandler::Agent { .. })
            })
        {
            return self.take_over_active_for_remote(call_id, actor).await;
        }
        self.answer_ringing_for_remote(call_id, actor).await
    }

    async fn answer_ringing_for_remote(
        &self,
        call_id: &str,
        actor: crate::local::CallActor,
    ) -> Result<crate::local::CallSnapshot, DaemonError> {
        let mut tracked = self.begin_answer(call_id)?;
        let (_accepted, bridge_handle) = match self
            .answer_ringing(
                call_id,
                &mut tracked,
                super::bridge::CallAudioUse::KernelVoice,
            )
            .await
        {
            Ok(answered) => answered,
            Err(error) => {
                self.finish_action(call_id, None);
                return Err(error);
            }
        };
        let Some(handle) = bridge_handle else {
            self.finish_action(call_id, None);
            return Err(refuse(
                "call_audio_unavailable",
                "The phone could not open call audio for this device.",
                true,
            ));
        };
        let session = match self
            .start_remote_session(call_id, handle, tracked.snapshot.audio.muted)
            .await
        {
            Ok(session) => session,
            Err(error) => {
                // Keep the call alive on the phone handset if remote audio setup failed rather than dropping it.
                let bridge = Arc::clone(&self.bridge);
                let modem_call_id = tracked.modem_call_id.clone();
                let _ = tokio::task::spawn_blocking(move || bridge.hand_to_person(&modem_call_id))
                    .await;
                self.finish_action(call_id, None);
                return Err(error);
            }
        };
        let mut snapshot = tracked.snapshot;
        snapshot.state = crate::local::CallState::Active;
        snapshot.handler = crate::local::CallHandler::Person;
        snapshot.audio_owner = Some(crate::local::CallAudioOwner::Remote {
            stream_id: session.stream_id.clone(),
        });
        snapshot.answered_at_ms = Some(crate::session::unix_epoch_ms());
        snapshot.audit.handler_chosen_by = Some(actor);
        self.finish_action(call_id, Some(snapshot))
            .ok_or_else(|| refuse("call_not_found", "The call ended.", false))
    }

    /// A remote client takes over an agent's active call: stops the agent voice while keeping the phone
    /// handset mic cut, and attaches bidirectional call audio to that client.
    pub async fn take_over_for_remote(
        &self,
        call_id: &str,
        actor: crate::local::CallActor,
    ) -> Result<crate::local::CallSnapshot, DaemonError> {
        if self.take_over_running_answer(call_id).await
            && self
                .open_call(call_id)
                .is_some_and(|call| call.state == crate::local::CallState::RingingIn)
        {
            return self.answer_ringing_for_remote(call_id, actor).await;
        }
        self.take_over_active_for_remote(call_id, actor).await
    }

    async fn take_over_active_for_remote(
        &self,
        call_id: &str,
        actor: crate::local::CallActor,
    ) -> Result<crate::local::CallSnapshot, DaemonError> {
        let tracked =
            self.begin_preemptable_action(call_id, |call| match (&call.state, &call.handler) {
                (
                    crate::local::CallState::Active
                    | crate::local::CallState::Dialing
                    | crate::local::CallState::RingingOut,
                    crate::local::CallHandler::Agent { .. },
                ) => Ok(()),
                (
                    crate::local::CallState::Active
                    | crate::local::CallState::Dialing
                    | crate::local::CallState::RingingOut,
                    _,
                ) => Err(refuse(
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
        let handle = {
            self.lock()
                .active_calls
                .get(&(tracked.modem_id.clone(), tracked.modem_call_id.clone()))
                .and_then(|active| active.bridge.clone())
        };
        let Some(handle) = handle else {
            self.finish_action(call_id, None);
            return Err(refuse(
                "calls_voice_unavailable",
                "The call has no call audio bridge on this phone.",
                false,
            ));
        };
        // Stop the agent's voice loop first so it releases capture/playback cleanly; handset mic stays cut.
        if let Some(conversation) = &conversation {
            conversation.end(super::agent_call::ConversationEnd::PersonTookOver);
            self.join_voice(call_id).await;
        }
        // If take-over interrupted an in-flight `kit.open`, wait for it to finish and drop its streams before
        // opening remote audio on the same live bridge handle.
        self.wait_for_pending_voice_open(call_id).await;
        if self.call_is_ending_or_ended(call_id) {
            return Err(refuse("call_not_found", "The call ended.", false));
        }

        let session = match self
            .start_remote_session(call_id, handle, tracked.snapshot.audio.muted)
            .await
        {
            Ok(session) => session,
            Err(error) => {
                self.finish_action(call_id, None);
                return Err(error);
            }
        };
        if self.call_is_ending_or_ended(call_id) {
            self.stop_remote_audio(call_id, "call_ended");
            return Err(refuse("call_not_found", "The call ended.", false));
        }
        if let Some(conversation) = &conversation {
            conversation.note("The person took over the call on another device.");
        }
        let mut snapshot = tracked.snapshot;
        snapshot.handler = crate::local::CallHandler::Person;
        snapshot.audio_owner = Some(crate::local::CallAudioOwner::Remote {
            stream_id: session.stream_id.clone(),
        });
        let _ = actor;
        let Some(snapshot) = self.finish_action(call_id, Some(snapshot)) else {
            self.stop_remote_audio(call_id, "call_ended");
            return Err(refuse("call_not_found", "The call ended.", false));
        };
        Ok(snapshot)
    }

    /// Attaches exclusive remote call audio to an already-active person call (cutting the phone handset mic).
    pub async fn attach_remote_audio(
        &self,
        call_id: &str,
    ) -> Result<(AttachedRemoteAudio, crate::local::CallSnapshot), DaemonError> {
        // Answer returns while the handset bridge starts. Wait before reserving
        // the action so the person can still hang up during startup.
        self.audio_settled().await;
        let tracked = self.begin_action(call_id, |call| match (&call.state, &call.handler) {
            (crate::local::CallState::Active, crate::local::CallHandler::Person) => Ok(()),
            (crate::local::CallState::Active, _) => Err(refuse(
                "call_handled_by_agent",
                "Take over the call before attaching remote audio.",
                false,
            )),
            _ => Err(refuse(
                "call_not_active",
                "Call audio can attach only to an active call.",
                false,
            )),
        })?;
        let handle = {
            self.lock()
                .active_calls
                .get(&(tracked.modem_id.clone(), tracked.modem_call_id.clone()))
                .and_then(|active| active.bridge.clone())
        };
        let Some(handle) = handle else {
            self.finish_action(call_id, None);
            return Err(refuse(
                "calls_voice_unavailable",
                "The call has no call audio bridge on this phone.",
                false,
            ));
        };
        // A competing attachment must not touch the live stream's microphone route.
        if let Err(error) = self.ensure_remote_audio_available(call_id) {
            self.finish_action(call_id, None);
            return Err(error);
        }
        let bridge = Arc::clone(&self.bridge);
        let modem_call_id = tracked.modem_call_id.clone();
        let cut = tokio::task::spawn_blocking(move || bridge.hand_to_kernel_voice(&modem_call_id))
            .await
            .map_err(|error| refuse("call_audio_stream_failed", error.to_string(), true))
            .and_then(|res| res);
        if let Err(error) = cut {
            self.finish_action(call_id, None);
            return Err(error);
        }
        let session = match self
            .start_remote_session(call_id, handle, tracked.snapshot.audio.muted)
            .await
        {
            Ok(session) => session,
            Err(error) => {
                // Keep the action reserved through recovery. Never switch to the handset
                // if another stream won the ownership check during setup.
                if self.ensure_remote_audio_available(call_id).is_err() {
                    self.finish_action(call_id, None);
                    return Err(error);
                }
                let bridge = Arc::clone(&self.bridge);
                let modem_call_id = tracked.modem_call_id;
                let restored =
                    tokio::task::spawn_blocking(move || bridge.hand_to_person(&modem_call_id))
                        .await
                        .map_err(|error| {
                            refuse("call_audio_stream_failed", error.to_string(), true)
                        })
                        .and_then(|res| res);
                let mut snapshot = tracked.snapshot;
                snapshot.audio_owner = restored
                    .is_ok()
                    .then_some(crate::local::CallAudioOwner::Phone);
                self.finish_action(call_id, Some(snapshot));
                if let Err(reason) = restored {
                    return Err(refuse(
                        "call_audio_stream_failed",
                        format!("Remote audio failed ({error}). Could not restore the phone microphone ({reason}). Try attaching again."),
                        true,
                    ));
                }
                return Err(error);
            }
        };
        let info = session.info();
        let mut snapshot = tracked.snapshot;
        snapshot.audio_owner = Some(crate::local::CallAudioOwner::Remote {
            stream_id: info.stream_id.clone(),
        });
        let snapshot = self
            .finish_action(call_id, Some(snapshot))
            .ok_or_else(|| refuse("call_not_found", "The call ended.", false))?;
        Ok((info, snapshot))
    }

    /// Writes one validated uplink PCM frame from the remote client into the call's playback stream.
    pub fn push_remote_audio(
        &self,
        call_id: &str,
        stream_id: &str,
        sample_rate_hz: u32,
        pcm_base64: &str,
    ) -> Result<(), DaemonError> {
        let session = self
            .remote_audio_lock()
            .get(call_id)
            .cloned()
            .ok_or_else(|| {
                refuse(
                    "call_audio_not_attached",
                    "No remote call audio stream is attached to this call.",
                    false,
                )
            })?;
        if session.stream_id != stream_id {
            return Err(refuse(
                "call_audio_stream_mismatch",
                "That call audio stream is no longer active for this call.",
                false,
            ));
        }
        session.push_uplink_pcm(pcm_base64, sample_rate_hz)
    }

    /// Subscribes to downlink PCM frames for an active `(call_id, stream_id)` pair.
    pub fn subscribe_remote_audio(
        &self,
        call_id: &str,
        stream_id: &str,
    ) -> Result<(AttachedRemoteAudio, broadcast::Receiver<RemoteAudioEvent>), DaemonError> {
        let session = self
            .remote_audio_lock()
            .get(call_id)
            .filter(|session| !session.is_stopped() && session.stream_id == stream_id)
            .cloned()
            .ok_or_else(|| {
                refuse(
                    "call_audio_not_attached",
                    "That remote call audio stream is not active.",
                    false,
                )
            })?;
        Ok((session.info(), session.subscribe()))
    }

    /// Detaches an active remote audio stream, optionally handing the call back to the phone handset.
    pub async fn detach_remote_audio(
        &self,
        call_id: &str,
        stream_id: &str,
        hand_to_phone: bool,
    ) -> Result<crate::local::CallSnapshot, DaemonError> {
        let session = {
            let mut active = self.remote_audio_lock();
            match active.get(call_id) {
                Some(current) if current.stream_id == stream_id => active.remove(call_id),
                Some(_) => {
                    return Err(refuse(
                        "call_audio_stream_mismatch",
                        "That call audio stream is not attached to this call.",
                        false,
                    ));
                }
                None => {
                    return Err(refuse(
                        "call_audio_not_attached",
                        "No remote call audio stream is attached to this call.",
                        false,
                    ));
                }
            }
        };
        if let Some(session) = session {
            let reason = if hand_to_phone {
                "handed_to_phone"
            } else {
                "detached"
            };
            let _ = tokio::task::spawn_blocking(move || session.stop_and_join(reason)).await;
        }
        let tracked = self.begin_action(call_id, |_| Ok(()))?;
        if hand_to_phone && tracked.snapshot.state == crate::local::CallState::Active {
            let bridge = Arc::clone(&self.bridge);
            let modem_call_id = tracked.modem_call_id.clone();
            let _ =
                tokio::task::spawn_blocking(move || bridge.hand_to_person(&modem_call_id)).await;
        }
        let mut snapshot = tracked.snapshot;
        snapshot.audio_owner = if hand_to_phone {
            Some(crate::local::CallAudioOwner::Phone)
        } else {
            None
        };
        self.finish_action(call_id, Some(snapshot))
            .ok_or_else(|| refuse("call_not_found", "The call ended.", false))
    }

    /// Best-effort cleanup when a client's `call_audio` subscription drops (disconnect/tab close).
    pub fn detach_remote_audio_on_drop(&self, call_id: &str, stream_id: &str) {
        let removed = {
            let mut active = self.remote_audio_lock();
            if active
                .get(call_id)
                .is_some_and(|session| session.stream_id == stream_id)
            {
                active.remove(call_id)
            } else {
                None
            }
        };
        if let Some(session) = removed {
            session.stop("client_disconnected");
            let modem_call_id = {
                let mut state = self.lock();
                let tracked = state.calls.get_mut(call_id);
                if let Some(tracked) = tracked {
                    if tracked.snapshot.audio_owner
                        == Some(crate::local::CallAudioOwner::Remote {
                            stream_id: stream_id.to_string(),
                        })
                    {
                        tracked.snapshot.audio_owner = Some(crate::local::CallAudioOwner::Phone);
                    }
                    (tracked.snapshot.state == crate::local::CallState::Active)
                        .then(|| tracked.modem_call_id.clone())
                } else {
                    None
                }
            };
            if let Some(modem_call_id) = modem_call_id {
                let bridge = Arc::clone(&self.bridge);
                let _ = bridge.hand_to_person(&modem_call_id);
            }
            self.changes.record_change();
        }
    }
}
