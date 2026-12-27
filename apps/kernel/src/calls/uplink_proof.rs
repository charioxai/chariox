// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Level-only proof and bounded closed-loop recovery for agent call audio on the cellular uplink
//! (`MultiMedia5` / `VOICE_RECORD_TX`).
//!
//! Computes only frame peak amplitude (no audio samples are kept or written to disk). When the agent
//! writes audible reply audio while unmuted:
//! - Once `VOICE_RECORD_TX` confirms sound, this monitor logs the player position.
//! - If `VOICE_RECORD_TX` stays silent for 300 ms, it triggers a bounded reopen of the voice path
//!   (`reopen_voice()` + in-call switch re-arm) up to [`MAX_UPLINK_RECOVERY_ATTEMPTS`] times.
//! - If uplink remains silent after the bounded attempts, it stops retrying, emits one clear log
//!   line, and marks the call state [`OTHER_SIDE_CANNOT_HEAR`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::error::DaemonError;
use crate::local::CallAudioRoute;

use super::agent_loop::CallAudioSink;
use super::alsa_bridge::{AlsaCallBridge, UplinkLevelTap};
use super::bridge::CallAudioBridge;

/// Minimum peak amplitude (~-44 dBFS) for an outgoing reply frame to count as audible speech.
pub(super) const REPLY_AUDIBLE_PEAK: u16 = 200;
/// Minimum peak amplitude (~-60 dBFS) on `VOICE_RECORD_TX` to confirm audio reached the line.
pub(super) const UPLINK_AUDIBLE_PEAK: u16 = 32;
/// Continuous audible reply duration with silent uplink before triggering recovery or alerting.
pub(super) const SILENT_UPLINK_THRESHOLD_MS: u64 = 300;
/// Maximum age of the latest loud `VOICE_RECORD_TX` sample that still counts as live uplink sound
/// (6 ALSA 20 ms periods).
const UPLINK_FRESHNESS_MS: u64 = 120;
/// Bounded maximum closed-loop voice-path reopen attempts per route epoch.
pub(super) const MAX_UPLINK_RECOVERY_ATTEMPTS: u32 = 2;
/// Plain-language state recorded once bounded silent-uplink recovery attempts are exhausted.
pub(super) const OTHER_SIDE_CANNOT_HEAR: &str = "the other side cannot hear";

/// Read-only snapshot of `VOICE_RECORD_TX` amplitude (level only, never audio samples).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct UplinkLevelSnapshot {
    pub frames: u64,
    pub recent_peak: u16,
    pub loud_within_ms: bool,
    /// True only when the uplink recorder is alive and delivered at least one frame (loud or
    /// silent) within the freshness window; missing measurement must never be treated as silence.
    pub measured_within_ms: bool,
}

/// Source of live `VOICE_RECORD_TX` level snapshots.
pub(super) trait UplinkLevelSource: Send + Sync {
    fn snapshot(&self, freshness_ms: u64) -> UplinkLevelSnapshot;
    /// Restarts a stopped reader once when the voice path is reopened (never retries in a loop).
    fn restart_if_stopped(&self) {}
}

impl UplinkLevelSource for UplinkLevelTap {
    fn snapshot(&self, freshness_ms: u64) -> UplinkLevelSnapshot {
        let (frames, recent_peak, loud_within_ms, measured_within_ms) =
            self.read_level(freshness_ms);
        UplinkLevelSnapshot {
            frames,
            recent_peak,
            loud_within_ms,
            measured_within_ms,
        }
    }

    fn restart_if_stopped(&self) {
        UplinkLevelTap::restart_if_stopped(self);
    }
}

/// Callback invoked when `VOICE_RECORD_TX` stays silent for [`SILENT_UPLINK_THRESHOLD_MS`] during
/// audible outbound reply playback. Must invoke `on_done(reopened, gap_ms)` once the attempt ends.
pub(super) type UplinkRecoverFn = Arc<dyn Fn(u32, Box<dyn FnOnce(bool, u64) + Send>) + Send + Sync>;

/// Callback invoked once bounded silent-uplink recovery attempts are exhausted.
pub(super) type UplinkDeadFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Computes peak absolute amplitude of 16-bit signed little-endian PCM without keeping any samples.
pub(super) fn pcm16_peak(pcm: &[u8]) -> u16 {
    pcm.as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair).unsigned_abs())
        .max()
        .unwrap_or(0)
}

#[derive(Debug, Default)]
struct ProofState {
    frames_written: u64,
    bytes_written: u64,
    silent_uplink_ms: u64,
    unmeasured_uplink_ms: u64,
    logged_confirmed_turn: bool,
    logged_unmeasured_call: bool,
    alerted_route_epoch: bool,
    recovery_attempts: u32,
    recovery_in_flight: bool,
    last_recovery_gap_ms: Option<u64>,
    last_speaker: Option<bool>,
    last_reopen_count: u64,
}

/// Wraps a call's outbound [`CallAudioSink`] to verify `VOICE_RECORD_TX` carries audio while replies
/// play, with optional bounded closed-loop voice-path reopen recovery.
pub(super) struct UplinkProofSink {
    call_id: String,
    modem_call_id: String,
    sample_rate_hz: u32,
    channels: u16,
    inner: Arc<dyn CallAudioSink>,
    tap: Arc<dyn UplinkLevelSource>,
    route: Arc<dyn Fn() -> CallAudioRoute + Send + Sync>,
    reopen_count: Arc<dyn Fn() -> u64 + Send + Sync>,
    cancelled: Arc<AtomicBool>,
    max_recovery_attempts: u32,
    recover: Option<UplinkRecoverFn>,
    on_dead: Option<UplinkDeadFn>,
    state: Arc<Mutex<ProofState>>,
}

impl UplinkProofSink {
    pub(super) fn new(
        call_id: String,
        modem_call_id: String,
        sample_rate_hz: u32,
        channels: u16,
        inner: Arc<dyn CallAudioSink>,
        tap: Box<dyn UplinkLevelSource>,
        route: Arc<dyn Fn() -> CallAudioRoute + Send + Sync>,
    ) -> Self {
        Self {
            call_id,
            modem_call_id,
            sample_rate_hz: sample_rate_hz.max(1),
            channels: channels.max(1),
            inner,
            tap: Arc::from(tap),
            route,
            reopen_count: Arc::new(|| 0),
            cancelled: Arc::new(AtomicBool::new(false)),
            max_recovery_attempts: 0,
            recover: None,
            on_dead: None,
            state: Arc::new(Mutex::new(ProofState::default())),
        }
    }

    /// Tracks real bridge voice-path reopens by monotonic count (captured at setup before the
    /// first outbound write) so even a muted speaker ON->OFF round-trip or pre-first-write reopen
    /// restarts a stopped uplink reader once.
    pub(super) fn with_reopen_count(
        mut self,
        reopen_count: Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Self {
        let initial = reopen_count();
        self.lock().last_reopen_count = initial;
        self.reopen_count = reopen_count;
        self
    }

    /// Enables bounded closed-loop reopen recovery when `VOICE_RECORD_TX` stays silent for 0.3 s.
    pub(super) fn with_recovery(
        mut self,
        max_recovery_attempts: u32,
        cancelled: Arc<AtomicBool>,
        recover: UplinkRecoverFn,
        on_dead: UplinkDeadFn,
    ) -> Self {
        self.max_recovery_attempts = max_recovery_attempts;
        self.cancelled = cancelled;
        self.recover = Some(recover);
        self.on_dead = Some(on_dead);
        self
    }

    fn lock(&self) -> MutexGuard<'_, ProofState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn frame_duration_ms(&self, byte_len: usize) -> u64 {
        let bytes_per_sec = u64::from(self.sample_rate_hz) * u64::from(self.channels) * 2;
        if bytes_per_sec == 0 {
            return 0;
        }
        ((byte_len as u64) * 1000 / bytes_per_sec).max(1)
    }
}

impl CallAudioSink for UplinkProofSink {
    fn write_16khz_pcm(&self, pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
        self.inner.write_16khz_pcm(pcm_16khz_s16le)?;
        if pcm_16khz_s16le.is_empty() || self.cancelled.load(Ordering::Acquire) {
            return Ok(());
        }
        let reply_peak = pcm16_peak(pcm_16khz_s16le);
        let frame_ms = self.frame_duration_ms(pcm_16khz_s16le.len());
        let route = (self.route)();
        let reopens = (self.reopen_count)();
        let should_restart_reader = {
            let mut state = self.lock();
            let speaker_flipped = state.last_speaker != Some(route.speaker);
            let had_prior_speaker = state.last_speaker.is_some();
            let reopened = reopens > state.last_reopen_count;
            if speaker_flipped {
                state.last_speaker = Some(route.speaker);
            }
            if reopened {
                state.last_reopen_count = reopens;
            }
            let external_route_change =
                (speaker_flipped && had_prior_speaker) || (reopened && !state.recovery_in_flight);
            if external_route_change || speaker_flipped {
                state.silent_uplink_ms = 0;
                state.unmeasured_uplink_ms = 0;
                state.logged_confirmed_turn = false;
                state.alerted_route_epoch = false;
                state.recovery_attempts = 0;
            }
            external_route_change || reopened
        };
        if should_restart_reader {
            // A real voice-path reopen (or route switch) occurred; restart a stopped reader once
            // so real silence later in the same call is still caught (never spins in a loop).
            self.tap.restart_if_stopped();
        }
        let snap = self.tap.snapshot(UPLINK_FRESHNESS_MS);
        let spawns = self.inner.spawn_count();

        let mut trigger_recovery: Option<u32> = None;
        let mut notify_dead = false;

        {
            let mut state = self.lock();
            state.frames_written += 1;
            state.bytes_written += pcm_16khz_s16le.len() as u64;
            if route.muted || reply_peak < REPLY_AUDIBLE_PEAK {
                return Ok(());
            }
            if snap.loud_within_ms {
                state.silent_uplink_ms = 0;
                state.unmeasured_uplink_ms = 0;
                state.alerted_route_epoch = false;
                if !state.logged_confirmed_turn {
                    state.logged_confirmed_turn = true;
                    crate::logging::info_with_fields(
                        "calls.audio",
                        "agent uplink audio reached the line",
                        serde_json::json!({
                            "call_id": self.call_id,
                            "modem_call_id": self.modem_call_id,
                            "call_state": "active",
                            "speaker": route.speaker,
                            "muted": route.muted,
                            "frames_written": state.frames_written,
                            "bytes_written": state.bytes_written,
                            "aplay_spawns": spawns,
                            "reply_peak": reply_peak,
                            "uplink_frames": snap.frames,
                            "uplink_peak": snap.recent_peak,
                            "recovery_attempts": state.recovery_attempts,
                            "recovery_gap_ms": state.last_recovery_gap_ms,
                        }),
                    );
                }
            } else if !snap.measured_within_ms {
                // No live measurement from VOICE_RECORD_TX (recorder exited, device busy, or no
                // frames arriving): never treat missing measurement as measured silence.
                state.silent_uplink_ms = 0;
                if !state.recovery_in_flight && !state.logged_unmeasured_call {
                    state.unmeasured_uplink_ms += frame_ms;
                    if state.unmeasured_uplink_ms >= SILENT_UPLINK_THRESHOLD_MS {
                        state.logged_unmeasured_call = true;
                        crate::logging::warn_with_fields(
                            "calls.audio",
                            "uplink level measurement unavailable; skipping silent-uplink check",
                            serde_json::json!({
                                "call_id": self.call_id,
                                "modem_call_id": self.modem_call_id,
                                "call_state": "active",
                                "speaker": route.speaker,
                                "muted": route.muted,
                                "frames_written": state.frames_written,
                                "bytes_written": state.bytes_written,
                                "aplay_spawns": spawns,
                                "reply_peak": reply_peak,
                                "uplink_frames": snap.frames,
                                "uplink_peak": snap.recent_peak,
                            }),
                        );
                    }
                }
            } else if !state.recovery_in_flight && !state.alerted_route_epoch {
                state.unmeasured_uplink_ms = 0;
                state.silent_uplink_ms += frame_ms;
                if state.silent_uplink_ms >= SILENT_UPLINK_THRESHOLD_MS {
                    if self.recover.is_some()
                        && state.recovery_attempts < self.max_recovery_attempts
                    {
                        state.recovery_attempts += 1;
                        let attempt = state.recovery_attempts;
                        let silent_ms = state.silent_uplink_ms;
                        state.recovery_in_flight = true;
                        state.silent_uplink_ms = 0;
                        crate::logging::warn_with_fields(
                            "calls.audio",
                            "the agent's voice does not reach the line; reopening voice path",
                            serde_json::json!({
                                "call_id": self.call_id,
                                "modem_call_id": self.modem_call_id,
                                "call_state": "active",
                                "speaker": route.speaker,
                                "muted": route.muted,
                                "frames_written": state.frames_written,
                                "bytes_written": state.bytes_written,
                                "aplay_spawns": spawns,
                                "reply_peak": reply_peak,
                                "uplink_frames": snap.frames,
                                "uplink_peak": snap.recent_peak,
                                "silent_ms": silent_ms,
                                "attempt": attempt,
                                "max_attempts": self.max_recovery_attempts,
                            }),
                        );
                        trigger_recovery = Some(attempt);
                    } else {
                        state.alerted_route_epoch = true;
                        let message = if self.recover.is_some() {
                            OTHER_SIDE_CANNOT_HEAR
                        } else {
                            "the agent's voice does not reach the line"
                        };
                        crate::logging::warn_with_fields(
                            "calls.audio",
                            message,
                            serde_json::json!({
                                "call_id": self.call_id,
                                "modem_call_id": self.modem_call_id,
                                "call_state": "active",
                                "state": OTHER_SIDE_CANNOT_HEAR,
                                "speaker": route.speaker,
                                "muted": route.muted,
                                "frames_written": state.frames_written,
                                "bytes_written": state.bytes_written,
                                "aplay_spawns": spawns,
                                "reply_peak": reply_peak,
                                "uplink_frames": snap.frames,
                                "uplink_peak": snap.recent_peak,
                                "silent_ms": state.silent_uplink_ms,
                                "recovery_attempts": state.recovery_attempts,
                                "max_attempts": self.max_recovery_attempts,
                                "recovery_gap_ms": state.last_recovery_gap_ms,
                            }),
                        );
                        notify_dead = true;
                    }
                }
            }
        }

        if let (Some(attempt), Some(recover)) = (trigger_recovery, &self.recover) {
            let shared_state = Arc::clone(&self.state);
            let tap_for_recover = Arc::clone(&self.tap);
            let reopen_count_for_recover = Arc::clone(&self.reopen_count);
            let reopens_before = (self.reopen_count)();
            recover(
                attempt,
                Box::new(move |reopened, gap_ms| {
                    let reopens_after = reopen_count_for_recover();
                    let voice_path_reopened = reopened || reopens_after > reopens_before;
                    if voice_path_reopened {
                        tap_for_recover.restart_if_stopped();
                    }
                    let mut state = shared_state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    // Account for the attempt's own low-level `reopen_voice()` increment even
                    // when later switch re-arm or mixer readback fails (`reopened == false`), so
                    // the next reply does not misclassify it as an external route change and reset
                    // `recovery_attempts`. Cap to `reopens_before + 1` so a concurrent external
                    // speaker toggle is never swallowed.
                    if voice_path_reopened {
                        let accounted = reopens_after.min(reopens_before.saturating_add(1));
                        state.last_reopen_count = state.last_reopen_count.max(accounted);
                    }
                    if reopened {
                        state.last_recovery_gap_ms = Some(gap_ms);
                    }
                    state.recovery_in_flight = false;
                    state.silent_uplink_ms = 0;
                    state.unmeasured_uplink_ms = 0;
                }),
            );
        }
        if notify_dead {
            if let Some(on_dead) = &self.on_dead {
                on_dead(OTHER_SIDE_CANNOT_HEAR);
            }
        }
        Ok(())
    }

    fn stop_playback(&self) -> Result<(), DaemonError> {
        {
            let mut state = self.lock();
            state.silent_uplink_ms = 0;
            state.unmeasured_uplink_ms = 0;
            state.logged_confirmed_turn = false;
        }
        self.inner.stop_playback()
    }

    fn silence_line(&self) -> Result<(), DaemonError> {
        {
            let mut state = self.lock();
            state.silent_uplink_ms = 0;
            state.unmeasured_uplink_ms = 0;
            state.logged_confirmed_turn = false;
        }
        self.inner.silence_line()
    }

    fn finish_turn_playback(&self) -> Result<(), DaemonError> {
        {
            let mut state = self.lock();
            state.silent_uplink_ms = 0;
            state.unmeasured_uplink_ms = 0;
            state.logged_confirmed_turn = false;
        }
        self.inner.finish_turn_playback()
    }

    fn warm_playback(&self) -> Result<(), DaemonError> {
        self.inner.warm_playback()
    }

    fn reset_finished_playback(&self) -> Result<(), DaemonError> {
        self.inner.reset_finished_playback()
    }

    fn underrun_count(&self) -> u64 {
        self.inner.underrun_count()
    }

    fn spawn_count(&self) -> u64 {
        self.inner.spawn_count()
    }
}

/// Wraps `sink` with a live `MultiMedia5` (`VOICE_RECORD_TX`) level monitor and bounded closed-loop
/// voice-path reopen recovery if the capture device opens.
#[allow(clippy::too_many_arguments)]
pub(super) fn wrap_with_alsa_tap(
    call_id: String,
    modem_call_id: String,
    sink: Arc<dyn CallAudioSink>,
    arecord_binary: &str,
    uplink_device: &str,
    sample_rate_hz: u32,
    channels: u16,
    bridge: Arc<dyn CallAudioBridge>,
    cancelled: Arc<AtomicBool>,
    recover: UplinkRecoverFn,
    on_dead: UplinkDeadFn,
) -> Arc<dyn CallAudioSink> {
    let alsa = AlsaCallBridge::with_binaries(arecord_binary, "aplay");
    let tap = match alsa.open_uplink_level_tap(
        uplink_device,
        sample_rate_hz,
        channels,
        UPLINK_AUDIBLE_PEAK,
    ) {
        Ok(tap) => tap,
        Err(error) => {
            crate::logging::warn_with_fields(
                "calls.audio",
                "could not open uplink level monitor; continuing without line level proof",
                serde_json::json!({
                    "call_id": call_id,
                    "modem_call_id": modem_call_id,
                    "device": uplink_device,
                    "error": error.to_string(),
                }),
            );
            return sink;
        }
    };
    let route_bridge = Arc::clone(&bridge);
    let route_id = modem_call_id.clone();
    let reopen_id = modem_call_id.clone();
    Arc::new(
        UplinkProofSink::new(
            call_id,
            modem_call_id,
            sample_rate_hz,
            channels,
            sink,
            Box::new(tap),
            Arc::new(move || route_bridge.audio_route(&route_id).unwrap_or_default()),
        )
        .with_reopen_count(Arc::new(move || bridge.voice_reopen_count(&reopen_id)))
        .with_recovery(MAX_UPLINK_RECOVERY_ATTEMPTS, cancelled, recover, on_dead),
    )
}
