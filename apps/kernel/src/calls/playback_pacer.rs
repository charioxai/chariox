//! Wall-clock outbound playback pacing and per-call underrun/tick-lag tracking (row 1335).
//!
//! Replaces fixed one-frame-per-delay-tick pacing (which drifts slower than real time and
//! starves `aplay` on any loop stall) with wall-clock frame accounting that pre-fills a short
//! lead buffer, catches up after late ticks without flooding the ALSA buffer, and records
//! underrun and tick-lag counters for `calls.audio`.

use std::time::{Duration, Instant};

/// One 16 kHz mono s16le frame (640 bytes = 20 ms).
pub const PLAYBACK_FRAME_DURATION: Duration = Duration::from_millis(20);
/// Pre-fill lead written at the start of each continuous playback burst (8 frames = 160 ms).
pub const PLAYBACK_PREFILL_FRAMES: usize = 8;
/// Cap per tick so a long stall resyncs cleanly instead of flooding the ALSA buffer and
/// hurting barge-in stop latency (12 frames = 240 ms).
pub const PLAYBACK_MAX_CATCHUP_FRAMES: usize = 12;
/// Tick overshoot above this threshold (tick interval > 40 ms) increments `late_ticks`.
const LATE_TICK_LAG_MS: u64 = 20;

/// Env flag enabling rate-bounded verbose per-tick `calls.audio.verbose` NDJSON telemetry.
pub const ENV_CALL_AUDIO_VERBOSE: &str = "CHARIOX_CALL_AUDIO_VERBOSE";

pub fn call_audio_verbose_enabled() -> bool {
    std::env::var(ENV_CALL_AUDIO_VERBOSE)
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
}

/// Per-call playback pacing counters logged under `calls.audio` (no audio, text, or numbers).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlaybackPacerStats {
    pub frames_written: u64,
    pub underruns: u64,
    pub late_ticks: u64,
    pub max_tick_lag_ms: u64,
    pub last_tick_lag_ms: u64,
}

/// Tracks wall-clock outbound playback timing across one or more continuous bursts in a call.
#[derive(Debug, Clone)]
pub struct PlaybackPacer {
    burst_started_at: Option<Instant>,
    burst_frames_written: u64,
    last_tick_at: Option<Instant>,
    stats: PlaybackPacerStats,
}

impl Default for PlaybackPacer {
    fn default() -> Self {
        Self::new()
    }
}

impl PlaybackPacer {
    pub fn new() -> Self {
        Self {
            burst_started_at: None,
            burst_frames_written: 0,
            last_tick_at: None,
            stats: PlaybackPacerStats::default(),
        }
    }

    /// Returns how many 20 ms frames should be written at wall-clock `now` to maintain the
    /// pre-fill lead ahead of real time, updating tick-lag and underrun counters.
    pub fn frames_due(&mut self, now: Instant) -> usize {
        let Some(started_at) = self.burst_started_at else {
            self.burst_started_at = Some(now);
            self.burst_frames_written = 0;
            self.last_tick_at = Some(now);
            return PLAYBACK_PREFILL_FRAMES;
        };

        if let Some(prev) = self.last_tick_at {
            let lag_ms = now
                .saturating_duration_since(prev)
                .saturating_sub(PLAYBACK_FRAME_DURATION)
                .as_millis() as u64;
            self.stats.last_tick_lag_ms = lag_ms;
            if lag_ms > self.stats.max_tick_lag_ms {
                self.stats.max_tick_lag_ms = lag_ms;
            }
            if lag_ms > LATE_TICK_LAG_MS {
                self.stats.late_ticks += 1;
            }
        } else {
            self.stats.last_tick_lag_ms = 0;
        }
        self.last_tick_at = Some(now);

        let elapsed = now.saturating_duration_since(started_at);
        let frame_ms = PLAYBACK_FRAME_DURATION.as_millis() as u64;
        let buffered_ms = self.burst_frames_written.saturating_mul(frame_ms);
        if self.burst_frames_written > 0 && elapsed.as_millis() as u64 >= buffered_ms {
            self.stats.underruns += 1;
        }

        let elapsed_frames = elapsed.as_millis() as u64 / frame_ms;
        let target_frames = elapsed_frames.saturating_add(PLAYBACK_PREFILL_FRAMES as u64);
        let due = target_frames.saturating_sub(self.burst_frames_written) as usize;
        if due > PLAYBACK_MAX_CATCHUP_FRAMES {
            // Resync the burst clock after a major stall so we refill cleanly without
            // fast-forwarding stale audio into the ALSA pipe.
            self.burst_started_at = Some(now);
            self.burst_frames_written = 0;
            return PLAYBACK_PREFILL_FRAMES;
        }
        due
    }

    /// Records that one 20 ms frame was written to the sink.
    pub fn record_frame_written(&mut self) {
        self.burst_frames_written += 1;
        self.stats.frames_written += 1;
    }

    /// Advances `last_tick_at` while waiting for remote audio deltas during an active response so
    /// remote pauses are not misattributed to local event-loop tick lag.
    pub fn note_tick(&mut self, now: Instant) {
        if self.last_tick_at.is_some() {
            self.last_tick_at = Some(now);
        }
    }

    /// Ends the current playback burst (on barge-in or idle between replies) while preserving
    /// lifetime per-call counters.
    pub fn reset_burst(&mut self) {
        self.burst_started_at = None;
        self.burst_frames_written = 0;
        self.last_tick_at = None;
    }

    pub fn stats(&self) -> PlaybackPacerStats {
        self.stats
    }

    /// Emits the per-call playback timing summary under `calls.audio`.
    pub fn log_call_summary(
        &self,
        call_id: &str,
        mode: &str,
        sink_underruns: u64,
        uplink_dropped_frames: u64,
        aplay_spawns: u64,
        interrupted: u32,
    ) {
        crate::logging::info_with_fields(
            "calls.audio",
            "call audio playback timing summary",
            serde_json::json!({
                "call_id": call_id,
                "mode": mode,
                "frames_written": self.stats.frames_written,
                "pacer_underruns": self.stats.underruns,
                "sink_underruns": sink_underruns,
                "late_ticks": self.stats.late_ticks,
                "max_tick_lag_ms": self.stats.max_tick_lag_ms,
                "uplink_dropped_frames": uplink_dropped_frames,
                "aplay_spawns": aplay_spawns,
                "interrupted": interrupted,
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row1335_pacer_prefills_and_catches_up_after_injected_tick_delay() {
        let mut pacer = PlaybackPacer::new();
        let t0 = Instant::now();

        // Start of burst pre-fills 8 frames (160 ms lead).
        let due0 = pacer.frames_due(t0);
        assert_eq!(due0, PLAYBACK_PREFILL_FRAMES);
        for _ in 0..due0 {
            pacer.record_frame_written();
        }

        // Normal 20 ms tick writes 1 frame (total 9 frames = 180 ms buffered at t=20 ms).
        let due1 = pacer.frames_due(t0 + Duration::from_millis(20));
        assert_eq!(due1, 1);
        pacer.record_frame_written();

        // Injected 140 ms stall (next tick arrives at t=160 ms -> 120 ms lag; buffered was 180 ms -> 0 underruns!).
        let due2 = pacer.frames_due(t0 + Duration::from_millis(160));
        assert_eq!(due2, 7, "must catch up missed frames in one tick");
        for _ in 0..due2 {
            pacer.record_frame_written();
        }

        let stats = pacer.stats();
        assert_eq!(stats.frames_written, 16);
        assert_eq!(stats.underruns, 0, "160 ms pre-fill absorbed 140 ms stall");
        assert_eq!(stats.late_ticks, 1);
        assert_eq!(stats.max_tick_lag_ms, 120);
    }

    #[test]
    fn row1335_pacer_counts_underrun_and_resyncs_on_stall_exceeding_lead() {
        let mut pacer = PlaybackPacer::new();
        let t0 = Instant::now();

        for _ in 0..pacer.frames_due(t0) {
            pacer.record_frame_written();
        }
        // Stall of 300 ms exceeds both the 160 ms pre-fill lead and max catch-up cap.
        let due = pacer.frames_due(t0 + Duration::from_millis(300));
        assert_eq!(due, PLAYBACK_PREFILL_FRAMES, "major stall resyncs cleanly");
        for _ in 0..due {
            pacer.record_frame_written();
        }

        let stats = pacer.stats();
        assert_eq!(stats.underruns, 1);
        assert_eq!(stats.late_ticks, 1);
        assert_eq!(stats.max_tick_lag_ms, 280);

        // Resetting between turns preserves lifetime call counters.
        pacer.reset_burst();
        assert_eq!(pacer.stats(), stats);
    }
}
