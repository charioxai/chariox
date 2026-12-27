// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Level-only proof that agent call audio reaches the cellular uplink (`MultiMedia5` / `VOICE_RECORD_TX`).
//!
//! Computes only frame peak amplitude (no audio samples are kept or written to disk). When the agent
//! writes audible reply audio while unmuted, this monitor logs the player position once uplink sound
//! is confirmed; if `VOICE_RECORD_TX` stays silent for 300 ms while a reply plays, it logs
//! `"the agent's voice does not reach the line"` with route, call state, and player position.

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
/// Continuous audible reply duration with silent uplink before logging the warning line.
pub(super) const SILENT_UPLINK_THRESHOLD_MS: u64 = 300;
/// Maximum age of the latest loud `VOICE_RECORD_TX` sample that still counts as live uplink sound.
const UPLINK_FRESHNESS_MS: u64 = 350;

/// Read-only snapshot of `VOICE_RECORD_TX` amplitude (level only, never audio samples).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct UplinkLevelSnapshot {
    pub frames: u64,
    pub recent_peak: u16,
    pub loud_within_ms: bool,
}

/// Source of live `VOICE_RECORD_TX` level snapshots.
pub(super) trait UplinkLevelSource: Send + Sync {
    fn snapshot(&self, freshness_ms: u64) -> UplinkLevelSnapshot;
}

impl UplinkLevelSource for UplinkLevelTap {
    fn snapshot(&self, freshness_ms: u64) -> UplinkLevelSnapshot {
        let (frames, recent_peak, loud_within_ms) = self.read_level(freshness_ms);
        UplinkLevelSnapshot {
            frames,
            recent_peak,
            loud_within_ms,
        }
    }
}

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
    logged_confirmed_turn: bool,
    alerted_route_epoch: bool,
    last_speaker: Option<bool>,
}

/// Wraps a call's outbound [`CallAudioSink`] to verify `VOICE_RECORD_TX` carries audio while replies play.
pub(super) struct UplinkProofSink {
    call_id: String,
    modem_call_id: String,
    sample_rate_hz: u32,
    channels: u16,
    inner: Arc<dyn CallAudioSink>,
    tap: Box<dyn UplinkLevelSource>,
    route: Arc<dyn Fn() -> CallAudioRoute + Send + Sync>,
    state: Mutex<ProofState>,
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
            tap,
            route,
            state: Mutex::new(ProofState::default()),
        }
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
        if pcm_16khz_s16le.is_empty() {
            return Ok(());
        }
        let reply_peak = pcm16_peak(pcm_16khz_s16le);
        let frame_ms = self.frame_duration_ms(pcm_16khz_s16le.len());
        let route = (self.route)();
        let snap = self.tap.snapshot(UPLINK_FRESHNESS_MS);
        let spawns = self.inner.spawn_count();

        let mut state = self.lock();
        state.frames_written += 1;
        state.bytes_written += pcm_16khz_s16le.len() as u64;
        if state.last_speaker != Some(route.speaker) {
            state.last_speaker = Some(route.speaker);
            state.silent_uplink_ms = 0;
            state.logged_confirmed_turn = false;
            state.alerted_route_epoch = false;
        }
        if route.muted || reply_peak < REPLY_AUDIBLE_PEAK {
            return Ok(());
        }
        if snap.loud_within_ms {
            state.silent_uplink_ms = 0;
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
                    }),
                );
            }
        } else {
            state.silent_uplink_ms += frame_ms;
            if state.silent_uplink_ms >= SILENT_UPLINK_THRESHOLD_MS && !state.alerted_route_epoch {
                state.alerted_route_epoch = true;
                crate::logging::warn_with_fields(
                    "calls.audio",
                    "the agent's voice does not reach the line",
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
                        "silent_ms": state.silent_uplink_ms,
                    }),
                );
            }
        }
        Ok(())
    }

    fn stop_playback(&self) -> Result<(), DaemonError> {
        {
            let mut state = self.lock();
            state.silent_uplink_ms = 0;
            state.logged_confirmed_turn = false;
        }
        self.inner.stop_playback()
    }

    fn silence_line(&self) -> Result<(), DaemonError> {
        {
            let mut state = self.lock();
            state.silent_uplink_ms = 0;
            state.logged_confirmed_turn = false;
        }
        self.inner.silence_line()
    }

    fn finish_turn_playback(&self) -> Result<(), DaemonError> {
        {
            let mut state = self.lock();
            state.silent_uplink_ms = 0;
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

/// Wraps `sink` with a live `MultiMedia5` (`VOICE_RECORD_TX`) level monitor if the capture device opens.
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
    let route_id = modem_call_id.clone();
    Arc::new(UplinkProofSink::new(
        call_id,
        modem_call_id,
        sample_rate_hz,
        channels,
        sink,
        Box::new(tap),
        Arc::new(move || bridge.audio_route(&route_id).unwrap_or_default()),
    ))
}
