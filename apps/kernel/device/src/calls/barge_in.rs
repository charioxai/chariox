// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Local fast barge-in detection and RTT-aware mid-sentence backchannel guarding for live voice calls.
//!
//! Pauses playback locally within ~120 ms when the caller clearly speaks over the agent instead of
//! waiting 560-880 ms for the remote service's `StopPlayback`.
//!
//! The local pause keeps unwritten reply audio buffered in `outbound`:
//! - If the remote service confirms with `StopPlayback` mid-sentence while >= 400 ms of reply
//!   remains buffered on an `early_replies` (`TurnEnd::Early`) session, playback stays silent in
//!   [`PendingBackchannel`] until we know whether the caller only uttered a brief backchannel
//!   ("Mm." / "Yes.") or a real interruption:
//!   - Real interruption (non-backchannel words, locally heard voice span > 750 ms, second speech
//!     onset, or open turn exceeding the call's measured-RTT safety window): `outbound` is discarded
//!     immediately and the new reply proceeds normally.
//!   - Brief backchannel ("Mm." / "Yes." / wordless <= 750 ms heard): the service's early reply is
//!     discarded cleanly and buffered `outbound` resumes 450 ms after the backchannel ended with
//!     zero words lost or repeated.
//! - While the caller keeps speaking without remote `StopPlayback`, the local pause stays held so
//!   slow confirmations (560-740 ms) never briefly resume over the caller.
//! - Once the caller stops speaking without remote `StopPlayback`, playback resumes automatically
//!   after [`LOCAL_BARGEIN_CONFIRM_TIMEOUT`] (550 ms) — or [`LOCAL_BARGEIN_MAX_PAUSE`] (2.0 s) —
//!   from the exact buffered position with no words lost or repeated.
//!
//! Holds a 240 ms sliding-max outbound peak window (`outbound_peak - 11 dB`) so delayed echo down
//! to `-30 dBFS` active RMS (`40-160 ms` lag) never triggers a pause. Tracks an 8.0 s p90 ambient
//! room envelope (cold-guarded at 3.0 s so short quiet turns stay crisp while 3-5 s passing-car
//! street lulls do not forget street noise), fed through a 200 ms onset lag and never fed during
//! active caller turns, `LocalPause`, or `PendingBackchannel` so the caller's own voice never
//! poisons p90. Also verifies voiced human vocal-fold periodicity (< 1 kHz autocorrelation and
//! formant-band ratio, rejecting pure-tone car horns) across the 3-frame streak so broadband
//! street/engine roar and car horns do not cause false pauses. Quiet callers below `-24 dBFS` keep
//! remote `StopPlayback` untouched.

use std::time::{Duration, Instant};

use crate::dictation::streaming::pcm16_rms_dbfs;
use crate::voice_capabilities::duplex::OPENAI_REALTIME_EARLY_SILENCE_MS;

/// Audio duration of one 16 kHz PCM16 VAD frame (`VAD_FRAME_BYTES` = 640 bytes = 20 ms).
const CALLER_FRAME_DURATION: Duration = Duration::from_millis(20);
/// Server VAD silence window configured on early-reply duplex sessions
/// (`OPENAI_REALTIME_EARLY_SILENCE_MS` = 300 ms).
const SERVER_VAD_SILENCE: Duration = Duration::from_millis(OPENAI_REALTIME_EARLY_SILENCE_MS as u64);
/// Default call round-trip estimate before any turn in this call has measured one.
const INITIAL_CALL_RTT: Duration = Duration::from_millis(400);
/// Bounds on the per-call measured round-trip estimate used for backchannel safety windows.
const MIN_CALL_RTT: Duration = Duration::from_millis(50);
const MAX_CALL_RTT: Duration = Duration::from_millis(1_500);
/// Margin above `voice_span + SERVER_VAD_SILENCE + measured_rtt` for cellular/service jitter.
const BACKCHANNEL_RTT_MARGIN: Duration = Duration::from_millis(350);
/// Additional wait for transcript/wordless confirmation after the open-turn safety end.
const BACKCHANNEL_TRANSCRIPT_WAIT: Duration = Duration::from_millis(600);
/// Maximum silence gap within one local caller speech burst before starting a new burst.
const LOCAL_SPEECH_GAP: Duration = Duration::from_millis(500);
/// Window during which a just-finished local speech burst pairs with a delayed `StopPlayback`.
pub(super) const RECENT_SPEECH_LINK_WINDOW: Duration = Duration::from_millis(1_500);
/// Ambient noise threshold above which foreground voice span requires clearing the room floor.
const FOREGROUND_NOISE_GUARD_DBFS: f32 = -35.0;
const FOREGROUND_FLOOR_MARGIN_DB: f32 = 4.0;

#[derive(Clone, Copy)]
pub(super) struct LocalSpeechBurst {
    pub(super) first_voiced: Instant,
    pub(super) last_voiced: Instant,
    pub(super) voiced_frames: u32,
}

impl LocalSpeechBurst {
    pub(super) fn note_voiced(current: Option<Self>, now: Instant) -> Self {
        match current {
            Some(burst) if now.saturating_duration_since(burst.last_voiced) <= LOCAL_SPEECH_GAP => {
                Self {
                    first_voiced: burst.first_voiced,
                    last_voiced: now,
                    voiced_frames: burst.voiced_frames.saturating_add(1),
                }
            }
            _ => Self {
                first_voiced: now,
                last_voiced: now,
                voiced_frames: 1,
            },
        }
    }
}

/// Tracks this call's observed round-trip latency to the far voice service so wall-clock safety
/// deadlines adapt to fast or slow networks instead of hard-coding a single fixed timeout.
pub(super) struct CallRttTracker {
    estimate: Duration,
    measured: bool,
}

impl Default for CallRttTracker {
    fn default() -> Self {
        Self {
            estimate: INITIAL_CALL_RTT,
            measured: false,
        }
    }
}

impl CallRttTracker {
    pub(super) fn current(&self) -> Duration {
        self.estimate
    }

    fn record_sample(&mut self, sample: Duration) {
        let clamped = sample.clamp(MIN_CALL_RTT, MAX_CALL_RTT);
        if !self.measured {
            self.estimate = clamped;
            self.measured = true;
        } else if clamped >= self.estimate {
            // Fast upward adaptation so a slow turn widens safety windows immediately.
            self.estimate = clamped;
        } else {
            // Gentle downward decay so one fast event does not under-estimate jitter.
            self.estimate = (self.estimate * 3 + clamped) / 4;
        }
    }

    /// Measures round trip from the caller's last locally voiced frame to remote
    /// `CallerSpeechStopped` (`elapsed ~= SERVER_VAD_SILENCE + rtt`).
    pub(super) fn observe_speech_stopped(&mut self, now: Instant, last_voiced: Option<Instant>) {
        let Some(last) = last_voiced else {
            return;
        };
        let elapsed = now.saturating_duration_since(last);
        if elapsed <= MAX_CALL_RTT + SERVER_VAD_SILENCE {
            self.record_sample(elapsed.saturating_sub(SERVER_VAD_SILENCE));
        }
    }

    /// Upward-only round-trip observation from local barge-in onset (~60 ms into speech) to
    /// remote `StopPlayback` (~100 ms server VAD onset + rtt) so even the very first turn on a
    /// slow link widens its safety window immediately.
    pub(super) fn observe_stop_playback(&mut self, now: Instant, local_pause_started: Instant) {
        let elapsed = now.saturating_duration_since(local_pause_started);
        if elapsed <= MAX_CALL_RTT + Duration::from_millis(200) {
            let sample = elapsed
                .saturating_sub(Duration::from_millis(40))
                .clamp(MIN_CALL_RTT, MAX_CALL_RTT);
            if sample > self.estimate {
                self.estimate = sample;
                self.measured = true;
            }
        }
    }
}

fn is_foreground_voice(vad_voiced: bool, frame_dbfs: f32, ambient_floor_dbfs: f32) -> bool {
    if !vad_voiced {
        return false;
    }
    if ambient_floor_dbfs <= FOREGROUND_NOISE_GUARD_DBFS {
        return true;
    }
    frame_dbfs
        >= (ambient_floor_dbfs + FOREGROUND_FLOOR_MARGIN_DB)
            .min(LOCAL_BARGEIN_NOISY_LINE_DISABLE_DBFS)
}

#[derive(Clone, Copy)]
pub(super) struct LocalPause {
    pub(super) started: Instant,
    pub(super) last_voiced: Instant,
    pub(super) voiced_frames: u32,
    pub(super) ambient_floor_dbfs: f32,
}

impl LocalPause {
    pub(super) fn start(now: Instant, ambient_floor_dbfs: f32) -> Self {
        Self {
            started: now,
            last_voiced: now,
            voiced_frames: LOCAL_BARGEIN_STREAK_FRAMES as u32,
            ambient_floor_dbfs,
        }
    }

    pub(super) fn is_foreground_voiced(&self, vad_voiced: bool, frame_dbfs: f32) -> bool {
        is_foreground_voice(vad_voiced, frame_dbfs, self.ambient_floor_dbfs)
    }

    pub(super) fn note_voiced(&mut self, now: Instant) {
        self.last_voiced = now;
        self.voiced_frames = self.voiced_frames.saturating_add(1);
    }

    pub(super) fn should_resume(&self, now: Instant, measured_rtt: Duration) -> bool {
        let confirm_timeout = LOCAL_BARGEIN_CONFIRM_TIMEOUT
            .max(measured_rtt + Duration::from_millis(150))
            .min(LOCAL_BARGEIN_MAX_PAUSE);
        now.saturating_duration_since(self.last_voiced) >= confirm_timeout
            || now.saturating_duration_since(self.started) >= LOCAL_BARGEIN_MAX_PAUSE
    }
}

/// Minimum buffered reply audio required to guard a mid-sentence `StopPlayback` against short
/// backchannels (400 ms at 16 kHz PCM16). Shorter tails (including replies already finished after
/// a question) always treat "Yes." as a real caller turn.
const BACKCHANNEL_MIN_REMAINING_BYTES: usize = 12_800;

pub(super) fn can_guard_mid_sentence_backchannel(
    early_replies: bool,
    waiting: bool,
    waits: bool,
    already_guarding: bool,
    outbound_len: usize,
) -> bool {
    early_replies
        && !waiting
        && !waits
        && !already_guarding
        && outbound_len >= BACKCHANNEL_MIN_REMAINING_BYTES
}

/// Maximum caller heard voice span still eligible to be treated as a brief backchannel ("Mm."/"Yes.").
const BACKCHANNEL_MAX_SPEECH: Duration = Duration::from_millis(750);
/// Quiet hold after the caller's last voiced frame before resuming the paused sentence (0.4-0.6 s).
const BACKCHANNEL_RESUME_SILENCE: Duration = Duration::from_millis(450);
/// Minimum hold after `CallerSpeechStopped` (which already includes `SERVER_VAD_SILENCE` = 300 ms).
const BACKCHANNEL_POST_SERVICE_STOP: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum BackchannelDecision {
    Hold,
    Resume,
    ConfirmInterrupt,
}

/// Guards buffered mid-sentence `outbound` across a remote `StopPlayback` long enough to tell a
/// brief listener backchannel ("Mm.", "Yes.") from a real interruption, without slowing real stops.
///
/// Eligibility is decided by how long the caller's voice was actually HEARD locally (up to 750 ms),
/// not by how long the far service's `speech_stopped` took to return over the network. Wall-clock
/// timeouts serve only as a safety end derived from this call's measured round trip.
pub(super) struct PendingBackchannel {
    started: Instant,
    first_voiced: Option<Instant>,
    pub(super) last_voiced: Option<Instant>,
    voiced_frames: u32,
    ambient_floor_dbfs: f32,
    pub(super) measured_rtt: Duration,
    pub(super) speech_stopped: Option<Instant>,
    pub(super) confirmed_backchannel: bool,
    pub(super) held_transcript: Option<String>,
}

impl PendingBackchannel {
    pub(super) fn start(
        started: Instant,
        first_voiced: Option<Instant>,
        last_voiced: Option<Instant>,
        voiced_frames: u32,
        ambient_floor_dbfs: f32,
        measured_rtt: Duration,
    ) -> Self {
        Self {
            started,
            first_voiced,
            last_voiced,
            voiced_frames,
            ambient_floor_dbfs,
            measured_rtt,
            speech_stopped: None,
            confirmed_backchannel: false,
            held_transcript: None,
        }
    }

    pub(super) fn is_foreground_voiced(&self, vad_voiced: bool, frame_dbfs: f32) -> bool {
        is_foreground_voice(vad_voiced, frame_dbfs, self.ambient_floor_dbfs)
    }

    pub(super) fn note_voiced(&mut self, now: Instant) {
        if self.first_voiced.is_none() {
            self.first_voiced = Some(now);
        }
        self.last_voiced = Some(now);
        self.voiced_frames = self.voiced_frames.saturating_add(1);
    }

    /// Caller's actual locally heard voice span (max of elapsed voiced window and 20 ms frame count).
    fn voiced_span(&self) -> Duration {
        let wall_span = match (self.first_voiced, self.last_voiced) {
            (Some(first), Some(last)) => last.saturating_duration_since(first),
            _ => Duration::ZERO,
        };
        let frame_span = CALLER_FRAME_DURATION.saturating_mul(self.voiced_frames);
        wall_span.max(frame_span)
    }

    pub(super) fn speech_within_backchannel_limit(&self) -> bool {
        if self.first_voiced.is_some() {
            self.voiced_span() <= BACKCHANNEL_MAX_SPEECH
        } else {
            // Fallback when the caller was too quiet for local VAD: `started` is `StopPlayback`
            // arrival (~onset + RTT) and `speech_stopped` is (~end + SERVER_VAD_SILENCE + RTT),
            // so RTT cancels.
            self.speech_stopped.is_none_or(|st| {
                st.saturating_duration_since(self.started)
                    .saturating_sub(SERVER_VAD_SILENCE)
                    <= BACKCHANNEL_MAX_SPEECH
            })
        }
    }

    /// Wall-clock safety deadline while the remote service still reports the caller turn open:
    /// `span + SERVER_VAD_SILENCE (300 ms) + measured_rtt + margin`.
    fn open_turn_safety_end(&self) -> Duration {
        let span = if self.first_voiced.is_some() {
            self.voiced_span().min(BACKCHANNEL_MAX_SPEECH)
        } else {
            BACKCHANNEL_MAX_SPEECH
        };
        span + SERVER_VAD_SILENCE + self.measured_rtt + BACKCHANNEL_RTT_MARGIN
    }

    /// Overall wall-clock safety cap if transcript/wordless confirmation never arrives.
    fn total_safety_end(&self) -> Duration {
        self.open_turn_safety_end() + BACKCHANNEL_TRANSCRIPT_WAIT
    }

    pub(super) fn decide(&self, now: Instant, caller_turn_open: bool) -> BackchannelDecision {
        if !self.speech_within_backchannel_limit() {
            return BackchannelDecision::ConfirmInterrupt;
        }
        if caller_turn_open
            && now.saturating_duration_since(self.started) > self.open_turn_safety_end()
        {
            return BackchannelDecision::ConfirmInterrupt;
        }
        if self.confirmed_backchannel && !caller_turn_open {
            if let Some(stopped) = self.speech_stopped {
                let post_stop_ready =
                    now.saturating_duration_since(stopped) >= BACKCHANNEL_POST_SERVICE_STOP;
                let local_quiet_ready = self.last_voiced.is_none_or(|lv| {
                    now.saturating_duration_since(lv) >= BACKCHANNEL_RESUME_SILENCE
                });
                if post_stop_ready && local_quiet_ready {
                    return BackchannelDecision::Resume;
                }
            }
        }
        if now.saturating_duration_since(self.started) >= self.total_safety_end() {
            return BackchannelDecision::ConfirmInterrupt;
        }
        BackchannelDecision::Hold
    }
}

#[derive(Clone)]
struct FloorSnapshot {
    ring: [f32; LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES],
    idx: usize,
    count: usize,
    burst_threshold_dbfs: f32,
}

pub(super) struct LocalBargeIn {
    outbound_ring: [f32; LOCAL_BARGEIN_OUTBOUND_HOLD_FRAMES],
    outbound_idx: usize,
    pending_outbound_dbfs: f32,
    floor_ring: [f32; LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES],
    floor_idx: usize,
    floor_count: usize,
    floor_lag_ring: [f32; LOCAL_BARGEIN_FLOOR_LAG_FRAMES],
    floor_lag_idx: usize,
    floor_lag_len: usize,
    pre_burst_floor: Option<FloorSnapshot>,
    post_burst_ambient: [f32; LOCAL_BARGEIN_IDLE_SPEECH_SETTLE_FRAMES],
    post_burst_ambient_len: usize,
    idle_quiet_streak: usize,
    streak: usize,
    recent_speech: [bool; LOCAL_BARGEIN_STREAK_FRAMES],
    recent_speech_idx: usize,
    noisy_line: bool,
    quiet_clear_streak: usize,
}

const LOCAL_BARGEIN_MIN_DBFS: f32 = -24.0;
const LOCAL_BARGEIN_ECHO_MARGIN_DB: f32 = 11.0;
const LOCAL_BARGEIN_OUTBOUND_HOLD_FRAMES: usize = 12; // 240 ms sliding max window
const LOCAL_BARGEIN_STREAK_FRAMES: usize = 3; // 60 ms post-VAD (120 ms total incl. 80 ms VAD onset)
const LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES: usize = 400; // 8.0 s ambient p90 memory spans 3-5 s street lulls
const LOCAL_BARGEIN_FLOOR_MIN_WINDOW_FRAMES: usize = 150; // 3.0 s cold-start guard after quiet reset
const LOCAL_BARGEIN_FLOOR_LAG_FRAMES: usize = 10; // 200 ms onset lag prevents caller ramp-up poisoning p90
const LOCAL_BARGEIN_FLOOR_MARGIN_DB: f32 = 8.0; // p90 + 8 dB separates close speaker from demo room/music/TV
const LOCAL_BARGEIN_FLOOR_CONTINUE_HYSTERESIS_DB: f32 = 2.0; // once frame 1 clears p90 + 8 dB, hold streak across shallow intra-syllable dips
const LOCAL_BARGEIN_NOISY_LINE_DISABLE_DBFS: f32 = -18.0; // disable only on saturating roar (p90 >= -18 dBFS)
const LOCAL_BARGEIN_NOISY_LINE_CLEAR_DBFS: f32 = -24.0;
const LOCAL_BARGEIN_NOISY_LINE_CLEAR_FRAMES: usize = 100; // 2.0 s quiet floor to re-enable mid-reply
/// Unvoiced idle frames at or below this level count toward purging a caller's prior speaking
/// turn from `floor_ring` on normal and comfort-noise (-44..-35 dBFS) phone lines, without
/// resetting loud demo rooms (-26 dBFS) or street traffic (-24 dBFS).
const LOCAL_BARGEIN_IDLE_QUIET_RESET_DBFS: f32 = -32.0;
const LOCAL_BARGEIN_IDLE_QUIET_RESET_FRAMES: usize = 25; // 500 ms quiet turn-end clears caller's prior turn
/// Minimum voiced level during idle that triggers a pre-speech floor snapshot so a caller's own
/// question (before high-RTT `CallerSpeechStarted` or on `TurnEnd::Certain` / Gemini sessions)
/// does not poison `floor_ring`, while `-26 dBFS` demo babble and `-24 dBFS` traffic still learn.
const LOCAL_BARGEIN_IDLE_SPEECH_MIN_DBFS: f32 = -22.0;
/// Consecutive non-foreground ambient frames (160 ms) after an idle voiced burst that confirm the
/// burst was a finite caller turn rather than continuous choppy roar (e.g. 60 ms lulls).
const LOCAL_BARGEIN_IDLE_SPEECH_SETTLE_FRAMES: usize = 8;
const LOCAL_BARGEIN_CONFIRM_TIMEOUT: Duration = Duration::from_millis(550);
const LOCAL_BARGEIN_MAX_PAUSE: Duration = Duration::from_secs(2);
/// Vocal-fold pitch autocorrelation threshold on the <1 kHz low-passed 20 ms frame (75-400 Hz).
const LOCAL_BARGEIN_MIN_SPEECH_AC: f32 = 0.75;
/// Minimum fraction of frame energy below ~1 kHz (voiced vowel formants vs high-freq horns/hiss).
const LOCAL_BARGEIN_MIN_LOW_BAND_RATIO: f32 = 0.50;
/// Pure-tone car horn detector: ultra-periodic (`ac >= 0.96`), low crest (`< 6.2 dB`), and narrow mid/high energy.
const LOCAL_BARGEIN_HORN_AC: f32 = 0.96;
const LOCAL_BARGEIN_HORN_MAX_CREST_DB: f32 = 6.2;
const LOCAL_BARGEIN_HORN_MAX_LOW_RATIO: f32 = 0.60;

impl Default for LocalBargeIn {
    fn default() -> Self {
        Self {
            outbound_ring: [-90.0; LOCAL_BARGEIN_OUTBOUND_HOLD_FRAMES],
            outbound_idx: 0,
            pending_outbound_dbfs: -90.0,
            floor_ring: [-90.0; LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES],
            floor_idx: 0,
            floor_count: 0,
            floor_lag_ring: [-90.0; LOCAL_BARGEIN_FLOOR_LAG_FRAMES],
            floor_lag_idx: 0,
            floor_lag_len: 0,
            pre_burst_floor: None,
            post_burst_ambient: [-90.0; LOCAL_BARGEIN_IDLE_SPEECH_SETTLE_FRAMES],
            post_burst_ambient_len: 0,
            idle_quiet_streak: 0,
            streak: 0,
            recent_speech: [false; LOCAL_BARGEIN_STREAK_FRAMES],
            recent_speech_idx: 0,
            noisy_line: false,
            quiet_clear_streak: 0,
        }
    }
}

/// Returns `true` when a 20 ms 16 kHz mono PCM16 frame exhibits voiced human vocal-fold periodicity
/// (75-400 Hz autocorrelation on the `< 1 kHz` band) and vowel-band spectral balance, rejecting
/// broadband engine/road roar, high-frequency hiss/squeals, and pure-tone car horns.
fn is_voiced_speech_frame(pcm_16khz: &[u8]) -> bool {
    let n = (pcm_16khz.len() / 2).min(320);
    if n < 220 {
        return true;
    }
    let mut raw = [0.0f32; 320];
    let mut mean = 0.0f32;
    for (i, slot) in raw[..n].iter_mut().enumerate() {
        let v = i16::from_le_bytes([pcm_16khz[2 * i], pcm_16khz[2 * i + 1]]) as f32;
        *slot = v;
        mean += v;
    }
    mean /= n as f32;

    // Single-pole 1 kHz low-pass at 16 kHz: alpha = 1 - exp(-2*pi*1000/16000) ~= 0.3247.
    const LP_ALPHA: f32 = 0.3247;
    let mut lp_buf = [0.0f32; 320];
    let mut energy = 0.0f32;
    let mut peak = 0.0f32;
    let mut lp = 0.0f32;
    let mut lp_energy = 0.0f32;
    for (&sample, lp_slot) in raw[..n].iter().zip(lp_buf[..n].iter_mut()) {
        let v = sample - mean;
        energy += v * v;
        peak = peak.max(v.abs());
        lp += LP_ALPHA * (v - lp);
        *lp_slot = lp;
        lp_energy += lp * lp;
    }
    if energy <= 1.0 || lp_energy <= 1.0 {
        return false;
    }
    let low_ratio = lp_energy / energy;
    if low_ratio < LOCAL_BARGEIN_MIN_LOW_BAND_RATIO {
        return false;
    }
    let rms = (energy / n as f32).sqrt();
    let crest_db = 20.0 * (peak / rms.max(1.0)).log10();

    let lp_mean = lp_buf[..n].iter().sum::<f32>() / n as f32;
    for v in &mut lp_buf[..n] {
        *v -= lp_mean;
    }

    // Normalized autocorrelation over human F0 pitch lags 40..=213 (75..400 Hz at 16 kHz).
    let corr_at = |lag: usize| -> f32 {
        let m = n - lag;
        let (mut num, mut e1, mut e2) = (0.0f32, 0.0f32, 0.0f32);
        for (&a, &b) in lp_buf[..m].iter().zip(&lp_buf[lag..lag + m]) {
            num += a * b;
            e1 += a * a;
            e2 += b * b;
        }
        let den = (e1 * e2).sqrt();
        if den > 1.0 {
            num / den
        } else {
            0.0
        }
    };
    let mut best_ac = 0.0f32;
    let mut best_lag = 40usize;
    let mut lag = 40usize;
    while lag <= 212 && lag < n {
        let r = corr_at(lag);
        if r > best_ac {
            best_ac = r;
            best_lag = lag;
        }
        lag += 2;
    }
    for refine in [best_lag.saturating_sub(1).max(40), (best_lag + 1).min(213)] {
        if refine < n {
            best_ac = best_ac.max(corr_at(refine));
        }
    }

    let pure_horn = best_ac >= LOCAL_BARGEIN_HORN_AC
        && crest_db < LOCAL_BARGEIN_HORN_MAX_CREST_DB
        && low_ratio < LOCAL_BARGEIN_HORN_MAX_LOW_RATIO;
    best_ac >= LOCAL_BARGEIN_MIN_SPEECH_AC && !pure_horn
}

impl LocalBargeIn {
    #[cfg(test)]
    fn reset_all(&mut self) {
        *self = Self::default();
    }

    fn clear_floor_lag(&mut self) {
        self.floor_lag_ring = [-90.0; LOCAL_BARGEIN_FLOOR_LAG_FRAMES];
        self.floor_lag_idx = 0;
        self.floor_lag_len = 0;
    }

    fn restore_pre_burst_floor(&mut self) {
        if let Some(snap) = self.pre_burst_floor.take() {
            self.floor_ring = snap.ring;
            self.floor_idx = snap.idx;
            self.floor_count = snap.count;
            self.clear_floor_lag();
        }
        self.post_burst_ambient_len = 0;
    }

    /// Called when the remote service confirms `CallerSpeechStarted`: rolls back any pre-onset
    /// foreground caller speech frames that entered `floor_ring` during high-RTT onset.
    pub(super) fn on_caller_speech_started(&mut self) {
        self.restore_pre_burst_floor();
        self.clear_floor_lag();
        self.noisy_line = self.caller_noise_floor_dbfs() >= LOCAL_BARGEIN_NOISY_LINE_DISABLE_DBFS;
    }

    pub(super) fn reset_outbound(&mut self) {
        self.outbound_ring = [-90.0; LOCAL_BARGEIN_OUTBOUND_HOLD_FRAMES];
        self.outbound_idx = 0;
        self.pending_outbound_dbfs = -90.0;
        self.streak = 0;
        self.recent_speech = [false; LOCAL_BARGEIN_STREAK_FRAMES];
        self.recent_speech_idx = 0;
    }

    pub(super) fn reset(&mut self) {
        self.reset_outbound();
        if self.idle_quiet_streak >= LOCAL_BARGEIN_IDLE_QUIET_RESET_FRAMES {
            self.floor_ring = [-90.0; LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES];
            self.floor_idx = 0;
            self.floor_count = 0;
            self.clear_floor_lag();
        }
        self.pre_burst_floor = None;
        self.post_burst_ambient_len = 0;
        self.noisy_line = self.caller_noise_floor_dbfs() >= LOCAL_BARGEIN_NOISY_LINE_DISABLE_DBFS;
        self.quiet_clear_streak = 0;
    }

    pub(super) fn observe_outbound(&mut self, pcm_16khz: &[u8]) {
        let level = pcm16_rms_dbfs(pcm_16khz);
        if level > self.pending_outbound_dbfs {
            self.pending_outbound_dbfs = level;
        }
    }

    fn advance_outbound_window(&mut self) {
        let level = std::mem::replace(&mut self.pending_outbound_dbfs, -90.0);
        self.outbound_ring[self.outbound_idx] = level;
        self.outbound_idx = (self.outbound_idx + 1) % LOCAL_BARGEIN_OUTBOUND_HOLD_FRAMES;
    }

    /// Advances the outbound echo window while playback is locally paused (`LocalPause` or
    /// `PendingBackchannel`), without feeding the caller's own foreground voice into `floor_ring`.
    pub(super) fn advance_outbound_only(&mut self) {
        self.pending_outbound_dbfs = -90.0;
        self.advance_outbound_window();
        self.clear_floor_lag();
        self.streak = 0;
        self.recent_speech = [false; LOCAL_BARGEIN_STREAK_FRAMES];
        self.recent_speech_idx = 0;
    }

    fn outbound_peak_dbfs(&self) -> f32 {
        self.outbound_ring
            .iter()
            .copied()
            .fold(self.pending_outbound_dbfs, f32::max)
    }

    pub(super) fn caller_noise_floor_dbfs(&self) -> f32 {
        let eff = self.floor_count.clamp(
            LOCAL_BARGEIN_FLOOR_MIN_WINDOW_FRAMES,
            LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES,
        );
        let mut sorted = [-90.0f32; LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES];
        if self.floor_count >= LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES {
            sorted = self.floor_ring;
        } else {
            sorted[..self.floor_count].copy_from_slice(&self.floor_ring[..self.floor_count]);
        }
        sorted[..eff].sort_unstable_by(f32::total_cmp);
        sorted[eff * 9 / 10]
    }

    fn push_caller_floor(&mut self, level_dbfs: f32) {
        self.floor_ring[self.floor_idx] = level_dbfs;
        self.floor_idx = (self.floor_idx + 1) % LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES;
        self.floor_count = (self.floor_count + 1).min(LOCAL_BARGEIN_FLOOR_WINDOW_FRAMES);
    }

    fn push_lagged_caller_floor(&mut self, level_dbfs: f32) {
        if self.floor_lag_len < LOCAL_BARGEIN_FLOOR_LAG_FRAMES {
            self.floor_lag_ring[self.floor_lag_len] = level_dbfs;
            self.floor_lag_len += 1;
        } else {
            let delayed = self.floor_lag_ring[self.floor_lag_idx];
            self.floor_lag_ring[self.floor_lag_idx] = level_dbfs;
            self.floor_lag_idx = (self.floor_lag_idx + 1) % LOCAL_BARGEIN_FLOOR_LAG_FRAMES;
            self.push_caller_floor(delayed);
        }
    }

    #[cfg(test)]
    fn is_noisy_line(&self) -> bool {
        self.noisy_line
    }

    fn threshold_dbfs(&self) -> f32 {
        let echo_thr = self.outbound_peak_dbfs() - LOCAL_BARGEIN_ECHO_MARGIN_DB;
        let floor_thr = self.caller_noise_floor_dbfs() + LOCAL_BARGEIN_FLOOR_MARGIN_DB;
        echo_thr.max(floor_thr).max(LOCAL_BARGEIN_MIN_DBFS)
    }

    fn continue_threshold_dbfs(&self) -> f32 {
        let echo_thr = self.outbound_peak_dbfs() - LOCAL_BARGEIN_ECHO_MARGIN_DB;
        let floor_thr = self.caller_noise_floor_dbfs() + LOCAL_BARGEIN_FLOOR_MARGIN_DB
            - LOCAL_BARGEIN_FLOOR_CONTINUE_HYSTERESIS_DB;
        echo_thr.max(floor_thr).max(LOCAL_BARGEIN_MIN_DBFS)
    }

    /// Updates ambient noise tracking while the agent is not playing audio.
    ///
    /// - Always counts unvoiced quiet frames (`<= -32 dBFS`) toward `idle_quiet_streak`, even while
    ///   `caller_turn_open` is `true` (so post-speech silence waiting for `CallerSpeechStopped` on
    ///   high-RTT links still qualifies for a clean quiet reset).
    /// - While `caller_turn_open` is `true`, never feeds caller frames into `floor_ring`.
    /// - While `caller_turn_open` is `false` (before high-RTT `CallerSpeechStarted`, or on
    ///   `TurnEnd::Certain` / Gemini Live sessions that never emit `CallerSpeechStarted` in idle),
    ///   snapshots `floor_ring` before a voiced foreground speech burst (`>= max(floor + 8 dB, -22 dBFS)`)
    ///   and restores the pre-burst ambient floor either on `on_caller_speech_started()` or once
    ///   160 ms (8 frames) of post-speech ambient settles. Continuous roar (including choppy 60 ms
    ///   lulls) never settles for 160 ms, so `noisy_line` still engages reliably.
    pub(super) fn observe_caller_idle(
        &mut self,
        pcm_16khz: &[u8],
        vad_voiced: bool,
        caller_turn_open: bool,
    ) {
        self.pending_outbound_dbfs = -90.0;
        self.advance_outbound_window();
        self.streak = 0;
        self.recent_speech = [false; LOCAL_BARGEIN_STREAK_FRAMES];
        self.recent_speech_idx = 0;
        let level = pcm16_rms_dbfs(pcm_16khz);
        if !vad_voiced && level <= LOCAL_BARGEIN_IDLE_QUIET_RESET_DBFS {
            self.idle_quiet_streak = self.idle_quiet_streak.saturating_add(1);
        } else {
            self.idle_quiet_streak = 0;
        }
        if caller_turn_open {
            if self.pre_burst_floor.is_some() {
                self.restore_pre_burst_floor();
            } else {
                self.clear_floor_lag();
            }
            self.noisy_line =
                self.caller_noise_floor_dbfs() >= LOCAL_BARGEIN_NOISY_LINE_DISABLE_DBFS;
            self.quiet_clear_streak = 0;
            return;
        }
        let burst_threshold = self.pre_burst_floor.as_ref().map_or_else(
            || {
                (self.caller_noise_floor_dbfs() + LOCAL_BARGEIN_FLOOR_MARGIN_DB)
                    .max(LOCAL_BARGEIN_IDLE_SPEECH_MIN_DBFS)
            },
            |snap| snap.burst_threshold_dbfs,
        );
        let is_foreground_speech =
            vad_voiced && level >= burst_threshold && is_voiced_speech_frame(pcm_16khz);
        if is_foreground_speech {
            if self.pre_burst_floor.is_none() && !self.noisy_line {
                self.pre_burst_floor = Some(FloorSnapshot {
                    ring: self.floor_ring,
                    idx: self.floor_idx,
                    count: self.floor_count,
                    burst_threshold_dbfs: burst_threshold,
                });
            }
            self.post_burst_ambient_len = 0;
            self.push_lagged_caller_floor(level);
        } else if self.pre_burst_floor.is_some() {
            self.post_burst_ambient[self.post_burst_ambient_len] = level;
            self.post_burst_ambient_len += 1;
            if self.post_burst_ambient_len >= LOCAL_BARGEIN_IDLE_SPEECH_SETTLE_FRAMES {
                let settled = self.post_burst_ambient;
                let count = self.post_burst_ambient_len;
                self.restore_pre_burst_floor();
                for &amb_level in &settled[..count] {
                    self.push_lagged_caller_floor(amb_level);
                }
            } else {
                self.push_lagged_caller_floor(level);
            }
        } else {
            self.push_lagged_caller_floor(level);
        }
        self.noisy_line = self.caller_noise_floor_dbfs() >= LOCAL_BARGEIN_NOISY_LINE_DISABLE_DBFS;
        self.quiet_clear_streak = 0;
    }

    pub(super) fn observe_caller(&mut self, pcm_16khz: &[u8], vad_voiced: bool) -> bool {
        self.advance_outbound_window();
        let level = pcm16_rms_dbfs(pcm_16khz);
        // Onset must clear the full p90 + 8 dB margin; once a streak has started, allow 2.0 dB
        // continuation hysteresis on the ambient-floor term only (echo and -24 dBFS floor stay strict).
        let threshold = if self.streak > 0 {
            self.continue_threshold_dbfs()
        } else {
            self.threshold_dbfs()
        };
        // Feed the ambient envelope through a 200 ms lag during active playback so the caller's
        // own cut-in ramp-up cannot raise p90 ahead of their vowel peak in busy rooms, while
        // continuous background noise (demo talk, music, TV, cafe, traffic) still tracks cleanly.
        self.push_lagged_caller_floor(level);
        self.idle_quiet_streak = 0;
        let new_floor = self.caller_noise_floor_dbfs();
        if new_floor >= LOCAL_BARGEIN_NOISY_LINE_DISABLE_DBFS {
            self.noisy_line = true;
            self.quiet_clear_streak = 0;
        } else if self.noisy_line {
            if new_floor <= LOCAL_BARGEIN_NOISY_LINE_CLEAR_DBFS {
                self.quiet_clear_streak = self.quiet_clear_streak.saturating_add(1);
                if self.quiet_clear_streak >= LOCAL_BARGEIN_NOISY_LINE_CLEAR_FRAMES {
                    self.noisy_line = false;
                    self.quiet_clear_streak = 0;
                }
            } else {
                self.quiet_clear_streak = 0;
            }
        }
        if self.noisy_line {
            self.streak = 0;
            self.recent_speech = [false; LOCAL_BARGEIN_STREAK_FRAMES];
            self.recent_speech_idx = 0;
            return false;
        }
        if vad_voiced && level >= threshold {
            self.recent_speech[self.recent_speech_idx % LOCAL_BARGEIN_STREAK_FRAMES] =
                is_voiced_speech_frame(pcm_16khz);
            self.recent_speech_idx += 1;
            self.streak += 1;
            if self.streak >= LOCAL_BARGEIN_STREAK_FRAMES {
                if self
                    .recent_speech
                    .iter()
                    .any(|&voiced_harmonic| voiced_harmonic)
                {
                    self.streak = 0;
                    self.recent_speech = [false; LOCAL_BARGEIN_STREAK_FRAMES];
                    self.recent_speech_idx = 0;
                    return true;
                }
                // Keep a rolling 3-frame window across initial voiceless fricatives ("s-", "sh-")
                // so the following vowel triggers immediately on the next frame.
                self.streak = LOCAL_BARGEIN_STREAK_FRAMES - 1;
            }
        } else {
            self.streak = 0;
            self.recent_speech = [false; LOCAL_BARGEIN_STREAK_FRAMES];
            self.recent_speech_idx = 0;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::streaming::VAD_FRAME_BYTES;

    fn pcm_frame_at_dbfs(dbfs: f32) -> Vec<u8> {
        // Voiced harmonic speech waveform (160 Hz F0 + 320 Hz + 480 Hz) scaled to exact target RMS.
        let target_rms = 32767.0 * 10f32.powf(dbfs / 20.0);
        let scale = target_rms / 0.455_521_7;
        let sr = 16_000.0f32;
        let f0 = 160.0f32;
        (0..VAD_FRAME_BYTES / 2)
            .flat_map(|i| {
                let t = i as f32 / sr;
                let w = 2.0 * std::f32::consts::PI * f0 * t;
                let v = 0.55 * w.sin() + 0.30 * (2.0 * w).sin() + 0.15 * (3.0 * w).sin();
                ((v * scale).round().clamp(-32767.0, 32767.0) as i16).to_le_bytes()
            })
            .collect()
    }

    fn pure_tone_frame_at_dbfs(freq_hz: f32, dbfs: f32) -> Vec<u8> {
        let amp = (32767.0 * 10f32.powf(dbfs / 20.0) * std::f32::consts::SQRT_2).min(32767.0);
        (0..VAD_FRAME_BYTES / 2)
            .flat_map(|i| {
                let w = 2.0 * std::f32::consts::PI * freq_hz * (i as f32 / 16_000.0);
                ((w.sin() * amp).round().clamp(-32767.0, 32767.0) as i16).to_le_bytes()
            })
            .collect()
    }

    fn broadband_noise_frame_at_dbfs(dbfs: f32, seed: u64) -> Vec<u8> {
        let mut x = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut vals = [0.0f32; VAD_FRAME_BYTES / 2];
        let mut sq = 0.0f32;
        for slot in &mut vals {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let u = ((x >> 40) as f32 / ((1u64 << 24) as f32)) * 2.0 - 1.0;
            *slot = u;
            sq += u * u;
        }
        let cur_rms = (sq / vals.len() as f32).sqrt().max(1e-6);
        let target_rms = 32767.0 * 10f32.powf(dbfs / 20.0);
        let gain = target_rms / cur_rms;
        vals.into_iter()
            .flat_map(|v| ((v * gain).round().clamp(-32767.0, 32767.0) as i16).to_le_bytes())
            .collect()
    }

    #[test]
    fn local_barge_in_holds_echo_window_adapts_noise_floor_and_stops_on_speech() {
        let mut gate = LocalBargeIn::default();
        let agent_peak = pcm_frame_at_dbfs(-10.0);
        let silence = pcm_frame_at_dbfs(-58.0);
        let echo_m22 = pcm_frame_at_dbfs(-22.0);
        let soft_mhm = pcm_frame_at_dbfs(-30.0);
        let quiet_caller = pcm_frame_at_dbfs(-26.0);
        let caller = pcm_frame_at_dbfs(-14.0);

        // 1. Loud agent syllable followed by a 160 ms pause with delayed -22 dBFS echo peaks
        // (matching -30 dBFS active-RMS echo) must never false-pause playback.
        gate.observe_outbound(&agent_peak);
        assert!(!gate.observe_caller(&silence, false));
        for _ in 0..8 {
            assert!(!gate.observe_caller(&echo_m22, true));
        }

        // 2. Soft "mhm" backchannel / quiet voice below -24 dBFS must not locally pause playback
        // AND must not poison the room noise floor into disabling local barge-in.
        gate.reset_all();
        for _ in 0..50 {
            gate.observe_caller_idle(&silence, false, false);
        }
        gate.reset();
        for _ in 0..50 {
            gate.observe_outbound(&agent_peak);
            assert!(!gate.observe_caller(&quiet_caller, true));
        }
        assert!(
            !gate.is_noisy_line(),
            "quiet caller's own voiced speech must not poison the ambient room noise floor"
        );
        for _ in 0..10 {
            gate.observe_outbound(&agent_peak);
            assert!(!gate.observe_caller(&soft_mhm, true));
        }

        // 3. Demo-room background talk (-26 dBFS) stays silent on its own, while a closer
        // caller speaking at -14 dBFS peaks breaks through cleanly; continuous -12 dBFS roar
        // (row 1845 choppy 8-on/3-off) disables local pause completely.
        gate.reset_all();
        let demo_room = pcm_frame_at_dbfs(-26.0);
        let close_caller = pcm_frame_at_dbfs(-14.0);
        for _ in 0..50 {
            gate.observe_caller_idle(&demo_room, true, false);
        }
        gate.reset();
        assert!(!gate.is_noisy_line());
        for _ in 0..20 {
            gate.observe_outbound(&agent_peak);
            assert!(!gate.observe_caller(&demo_room, true));
        }
        let mut demo_triggered_at = None;
        for frame_no in 1..=6 {
            gate.observe_outbound(&pcm_frame_at_dbfs(-16.0));
            if gate.observe_caller(&close_caller, true) {
                demo_triggered_at = Some(frame_no);
                break;
            }
        }
        assert_eq!(demo_triggered_at, Some(LOCAL_BARGEIN_STREAK_FRAMES));

        // 3b. In a loud -26 dBFS demo room (onset -18 dBFS, continuation -20.0 dBFS):
        // a steady -19 dBFS background swell must never start a streak, while a close caller who
        // clears onset (-17 dBFS), dips briefly to -19.5 dBFS on frame 2, and returns to -17.5 dBFS
        // triggers on frame 3 without echo or -24 dBFS relaxation; a deeper -21 dBFS dip resets streak.
        gate.reset_all();
        for _ in 0..50 {
            gate.observe_caller_idle(&demo_room, true, false);
        }
        gate.reset();
        let bg_swell = pcm_frame_at_dbfs(-19.0);
        for _ in 0..10 {
            gate.observe_outbound(&pcm_frame_at_dbfs(-16.0));
            assert!(
                !gate.observe_caller(&bg_swell, true),
                "background swell below p90 + 8 dB must not start a streak"
            );
        }
        gate.observe_outbound(&pcm_frame_at_dbfs(-16.0));
        assert!(!gate.observe_caller(&pcm_frame_at_dbfs(-17.0), true));
        gate.observe_outbound(&pcm_frame_at_dbfs(-16.0));
        assert!(!gate.observe_caller(&pcm_frame_at_dbfs(-21.0), true));
        gate.observe_outbound(&pcm_frame_at_dbfs(-16.0));
        assert!(
            !gate.observe_caller(&pcm_frame_at_dbfs(-17.5), true),
            "dip deeper than 2.0 dB hysteresis must reset the streak"
        );
        gate.observe_outbound(&pcm_frame_at_dbfs(-16.0));
        assert!(!gate.observe_caller(&pcm_frame_at_dbfs(-19.5), true));
        gate.observe_outbound(&pcm_frame_at_dbfs(-16.0));
        assert!(
            gate.observe_caller(&pcm_frame_at_dbfs(-17.5), true),
            "caller clearing onset must survive a 2.0 dB intra-syllable dip on frame 2"
        );

        gate.reset_all();
        let loud_roar = pcm_frame_at_dbfs(-16.0);
        for _ in 0..5 {
            for _ in 0..8 {
                gate.observe_caller_idle(&loud_roar, true, false);
            }
            for _ in 0..3 {
                gate.observe_caller_idle(&silence, false, false);
            }
        }
        gate.reset();
        assert!(gate.is_noisy_line());
        for _ in 0..40 {
            gate.observe_outbound(&agent_peak);
            assert!(!gate.observe_caller(&loud_roar, true));
        }
        assert!(gate.is_noisy_line());

        // 4. After a normal caller turn followed by 600 ms (30 frames) of silence, reset()
        // re-enables local pause and sustained -14 dBFS caller speech triggers on frame 3.
        gate.reset_all();
        for _ in 0..60 {
            gate.observe_caller_idle(&caller, true, false);
        }
        for _ in 0..30 {
            gate.observe_caller_idle(&silence, false, false);
        }
        gate.reset();
        assert!(!gate.is_noisy_line());
        let mut triggered_at = None;
        for frame_no in 1..=6 {
            gate.observe_outbound(&pcm_frame_at_dbfs(-16.0));
            if gate.observe_caller(&caller, true) {
                triggered_at = Some(frame_no);
                break;
            }
        }
        assert_eq!(triggered_at, Some(LOCAL_BARGEIN_STREAK_FRAMES));

        // 5. LocalPause counts 550 ms from the END of caller speech, capped at 2.0 s total.
        let t0 = Instant::now();
        let mut pause = LocalPause::start(t0, -58.0);
        let normal_rtt = Duration::from_millis(300);
        assert!(!pause.should_resume(t0 + Duration::from_millis(500), normal_rtt));
        pause.note_voiced(t0 + Duration::from_millis(400));
        assert!(!pause.should_resume(t0 + Duration::from_millis(900), normal_rtt));
        assert!(pause.should_resume(t0 + Duration::from_millis(950), normal_rtt));
        pause.note_voiced(t0 + Duration::from_millis(1_900));
        assert!(
            pause.should_resume(t0 + Duration::from_millis(2_000), normal_rtt),
            "firm 2.0 s upper cap must resume even if continuous sound refreshes last_voiced"
        );
    }

    #[test]
    fn mid_sentence_backchannel_and_comfort_noise_caller_turns_do_not_poison_floor() {
        let mut gate = LocalBargeIn::default();
        let agent = pcm_frame_at_dbfs(-16.0);
        let caller = pcm_frame_at_dbfs(-14.0);
        let comfort_noise = broadband_noise_frame_at_dbfs(-38.0, 42);

        // 1. Comfort-noise phone line (-38 dBFS) + caller turn (10 onset frames before
        // `CallerSpeechStarted` + 80 frames with `caller_turn_open == true`) followed by an
        // immediate agent reply (< 500 ms later): floor must stay clean and fast barge-in active.
        for _ in 0..30 {
            gate.observe_caller_idle(&comfort_noise, false, false);
        }
        for _ in 0..10 {
            gate.observe_caller_idle(&caller, true, false);
        }
        for _ in 0..80 {
            gate.observe_caller_idle(&caller, true, true);
        }
        for _ in 0..5 {
            gate.observe_caller_idle(&comfort_noise, false, false);
        }
        gate.reset();
        assert!(
            !gate.is_noisy_line(),
            "caller's own speaking turn on a -38 dBFS comfort-noise line must not flip noisy_line"
        );
        assert!(
            gate.caller_noise_floor_dbfs() < -32.0,
            "caller turn must not raise ambient floor (got {} dBFS)",
            gate.caller_noise_floor_dbfs()
        );
        let mut cut_at = None;
        for frame_no in 1..=6 {
            gate.observe_outbound(&agent);
            if gate.observe_caller(&caller, true) {
                cut_at = Some(frame_no);
                break;
            }
        }
        assert_eq!(cut_at, Some(LOCAL_BARGEIN_STREAK_FRAMES));

        // 2. During LocalPause / PendingBackchannel (300-500 ms of -14 dBFS "Mm."), calling
        // `advance_outbound_only()` keeps `floor_ring` untouched so interrupting the resumed
        // sentence still triggers fast local barge-in on frame 3.
        for _ in 0..25 {
            gate.advance_outbound_only();
        }
        gate.reset_outbound();
        assert!(
            !gate.is_noisy_line(),
            "mid-sentence backchannel pause must not flip noisy_line"
        );
        let mut resumed_cut_at = None;
        for frame_no in 1..=6 {
            gate.observe_outbound(&agent);
            if gate.observe_caller(&caller, true) {
                resumed_cut_at = Some(frame_no);
                break;
            }
        }
        assert_eq!(
            resumed_cut_at,
            Some(LOCAL_BARGEIN_STREAK_FRAMES),
            "interrupting a resumed sentence after 'Mm.' must still trigger fast barge-in on frame 3"
        );

        // 3. Even if a service never sets `caller_turn_open`, 500 ms of -38 dBFS unvoiced comfort
        // noise at turn-end still lets `reset()` purge the prior caller turn from `floor_ring`.
        gate.reset_all();
        for _ in 0..60 {
            gate.observe_caller_idle(&caller, true, false);
        }
        for _ in 0..25 {
            gate.observe_caller_idle(&comfort_noise, false, false);
        }
        gate.reset();
        assert!(
            !gate.is_noisy_line(),
            "500 ms of -38 dBFS unvoiced comfort noise must allow reset() to clear prior caller turn"
        );

        // 4. High-RTT (+600 ms = 35 onset frames before CallerSpeechStarted) in a -26 dBFS demo
        // room AND quiet silence while caller_turn_open == true: on_caller_speech_started() rolls
        // back the 35 pre-onset frames so floor stays at -26 dBFS and fast barge-in stays active.
        let demo_room = pcm_frame_at_dbfs(-26.0);
        gate.reset_all();
        for _ in 0..50 {
            gate.observe_caller_idle(&demo_room, true, false);
        }
        gate.reset();
        for _ in 0..35 {
            gate.observe_caller_idle(&caller, true, false);
        }
        gate.on_caller_speech_started();
        for _ in 0..40 {
            gate.observe_caller_idle(&caller, true, true);
        }
        // Post-speech demo-room ambient while waiting for CallerSpeechStopped.
        for _ in 0..20 {
            gate.observe_caller_idle(&demo_room, true, true);
        }
        gate.reset();
        assert!(
            !gate.is_noisy_line(),
            "high-RTT pre-onset caller speech must be rolled back on CallerSpeechStarted"
        );
        assert!(
            gate.caller_noise_floor_dbfs() <= -25.0 && gate.caller_noise_floor_dbfs() >= -27.0,
            "demo room ambient floor must remain ~-26 dBFS after high-RTT caller turn (got {} dBFS)",
            gate.caller_noise_floor_dbfs()
        );
        let mut rtt_cut_at = None;
        for frame_no in 1..=6 {
            gate.observe_outbound(&agent);
            if gate.observe_caller(&caller, true) {
                rtt_cut_at = Some(frame_no);
                break;
            }
        }
        assert_eq!(rtt_cut_at, Some(LOCAL_BARGEIN_STREAK_FRAMES));

        // 5. Gemini Live (`TurnEnd::Certain`, `caller_turn_open` always `false`): 1.5 s -14 dBFS
        // caller turn in a -26 dBFS demo room followed by only 200 ms (10 frames) of demo-room
        // ambient before ResponseStarted must preserve -26 dBFS floor and keep fast barge-in active.
        gate.reset_all();
        for _ in 0..50 {
            gate.observe_caller_idle(&demo_room, true, false);
        }
        gate.reset();
        for _ in 0..75 {
            gate.observe_caller_idle(&caller, true, false);
        }
        for _ in 0..10 {
            gate.observe_caller_idle(&demo_room, true, false);
        }
        gate.reset();
        assert!(
            !gate.is_noisy_line(),
            "Gemini Live caller turn followed by 200 ms demo-room ambient must not flip noisy_line"
        );
        assert!(
            gate.caller_noise_floor_dbfs() <= -25.0 && gate.caller_noise_floor_dbfs() >= -27.0,
            "Gemini Live demo-room floor must stay ~-26 dBFS after caller turn (got {} dBFS)",
            gate.caller_noise_floor_dbfs()
        );
        let mut gemini_cut_at = None;
        for frame_no in 1..=6 {
            gate.observe_outbound(&agent);
            if gate.observe_caller(&caller, true) {
                gemini_cut_at = Some(frame_no);
                break;
            }
        }
        assert_eq!(gemini_cut_at, Some(LOCAL_BARGEIN_STREAK_FRAMES));

        // 6. Quiet frames while `caller_turn_open == true` (waiting for high-RTT speech_stopped)
        // must still accumulate `idle_quiet_streak` so `reset()` clears cleanly.
        gate.reset_all();
        for _ in 0..50 {
            gate.observe_caller_idle(&demo_room, true, false);
        }
        for _ in 0..30 {
            gate.observe_caller_idle(&comfort_noise, false, true);
        }
        gate.reset();
        assert!(
            gate.caller_noise_floor_dbfs() <= -40.0,
            "quiet frames during caller_turn_open must still allow quiet reset (got {} dBFS)",
            gate.caller_noise_floor_dbfs()
        );
    }

    #[test]
    fn pending_backchannel_uses_heard_voice_span_and_measured_rtt_safety_end() {
        let ms = Duration::from_millis;

        // 1. CallRttTracker measures this call's RTT across fast, medium, and slow networks.
        for rtt_ms in [200u64, 400, 600, 1_000] {
            let mut tracker = CallRttTracker::default();
            let t0 = Instant::now();
            tracker.observe_speech_stopped(t0 + SERVER_VAD_SILENCE + ms(rtt_ms), Some(t0));
            assert_eq!(tracker.current(), ms(rtt_ms));

            // 360 ms heard "Mm." (18 frames) MUST stay held while waiting for speech_stopped at
            // 360 + SERVER_VAD_SILENCE (300 ms) + rtt_ms, then resume once confirmed and quiet.
            let mut pb = PendingBackchannel::start(
                t0,
                Some(t0),
                Some(t0 + ms(360)),
                18,
                -58.0,
                tracker.current(),
            );
            assert!(pb.speech_within_backchannel_limit());
            let stop_at = t0 + ms(360) + SERVER_VAD_SILENCE + ms(rtt_ms);
            assert_eq!(
                pb.decide(stop_at, true),
                BackchannelDecision::Hold,
                "rtt={rtt_ms}: 360 ms heard 'Mm.' must still be held when speech_stopped arrives"
            );

            // Wall-clock safety end scales dynamically with measured_rtt (span + 300 + rtt + margin),
            // NOT a fixed 1300 ms cap.
            let past_safety =
                t0 + ms(360) + SERVER_VAD_SILENCE + ms(rtt_ms) + BACKCHANNEL_RTT_MARGIN + ms(10);
            assert_eq!(
                pb.decide(past_safety, true),
                BackchannelDecision::ConfirmInterrupt,
                "rtt={rtt_ms}: open turn past measured-RTT safety end must confirm interrupt"
            );

            pb.speech_stopped = Some(stop_at);
            pb.confirmed_backchannel = true;
            assert_eq!(
                pb.decide(stop_at + BACKCHANNEL_POST_SERVICE_STOP, false),
                BackchannelDecision::Resume,
                "rtt={rtt_ms}: confirmed 360 ms 'Mm.' must resume cleanly"
            );
        }

        // 2. Real interruption (> 750 ms heard locally) confirms immediately regardless of slow RTT.
        let t0 = Instant::now();
        let mut long_pb =
            PendingBackchannel::start(t0, Some(t0), Some(t0 + ms(740)), 37, -58.0, ms(1_000));
        assert_eq!(
            long_pb.decide(t0 + ms(740), true),
            BackchannelDecision::Hold
        );
        long_pb.note_voiced(t0 + ms(760));
        assert_eq!(
            long_pb.decide(t0 + ms(760), true),
            BackchannelDecision::ConfirmInterrupt,
            "heard voice span > 750 ms must confirm interrupt immediately even on a 1000 ms RTT link"
        );

        // 3. In a loud -26 dBFS room, -26 dBFS background talk does not extend foreground voice span,
        // while -18 dBFS foreground caller speech does.
        let loud_pb =
            PendingBackchannel::start(t0, Some(t0), Some(t0 + ms(200)), 10, -26.0, ms(400));
        assert!(!loud_pb.is_foreground_voiced(true, -26.0));
        assert!(loud_pb.is_foreground_voiced(true, -18.0));
    }

    #[test]
    fn quiet_reset_keeps_fast_stop_active_and_still_learns_new_noise() {
        let mut gate = LocalBargeIn::default();
        let silence = pcm_frame_at_dbfs(-58.0);
        let agent = pcm_frame_at_dbfs(-16.0);
        let caller = pcm_frame_at_dbfs(-14.0);
        let new_cafe = pcm_frame_at_dbfs(-24.0);
        let new_roar = pcm_frame_at_dbfs(-16.0);

        // 1. Quiet 1.0 s idle -> reset() -> 0.5 s quiet playback -> normal caller cuts in.
        // Fast stop MUST trigger on frame 3 and must NOT mark the caller's own voice as noisy_line.
        for _ in 0..50 {
            gate.observe_caller_idle(&silence, false, false);
        }
        gate.reset();
        for _ in 0..25 {
            gate.observe_outbound(&agent);
            assert!(!gate.observe_caller(&silence, false));
        }
        let mut triggered_at = None;
        for frame_no in 1..=6 {
            gate.observe_outbound(&agent);
            if gate.observe_caller(&caller, true) {
                triggered_at = Some(frame_no);
                break;
            }
        }
        assert!(
            !gate.is_noisy_line(),
            "caller's own 3-frame cut-in after quiet reset must not flip noisy_line"
        );
        assert_eq!(
            triggered_at,
            Some(LOCAL_BARGEIN_STREAK_FRAMES),
            "fast stop must stay active in quiet room after 500 ms quiet reset"
        );

        // 2. A genuinely new noise starting after a quiet reset MUST still be learned within ~500 ms
        // (200 ms onset lag + 300 ms p90 fill = 25 frames).
        gate.reset_all();
        for _ in 0..50 {
            gate.observe_caller_idle(&silence, false, false);
        }
        gate.reset();
        for _ in 0..30 {
            gate.observe_outbound(&agent);
            let _ = gate.observe_caller(&new_cafe, true);
        }
        assert!(
            gate.caller_noise_floor_dbfs() >= -25.0,
            "new -24 dBFS ambient noise after quiet reset must be learned (got {} dBFS)",
            gate.caller_noise_floor_dbfs()
        );
        // Once learned, continued -24 dBFS noise stays well below p90 + 8 dB and stops triggering.
        for _ in 0..20 {
            gate.observe_outbound(&agent);
            assert!(!gate.observe_caller(&new_cafe, true));
        }
        // Continuous -16 dBFS roar after a quiet reset must still disable local stop via is_noisy_line.
        gate.reset_all();
        for _ in 0..50 {
            gate.observe_caller_idle(&silence, false, false);
        }
        gate.reset();
        for _ in 0..30 {
            gate.observe_outbound(&agent);
            let _ = gate.observe_caller(&new_roar, true);
        }
        assert!(
            gate.is_noisy_line(),
            "continuous -16 dBFS roar after quiet reset must still flip noisy_line"
        );
    }

    #[test]
    fn demo_room_onset_ramp_does_not_poison_floor_p90() {
        // Reproduces the exact demo_bgtalk -26 dBFS miss cause: a populated room tail around
        // -24 dBFS followed by a caller's gradual 100 ms onset ramp (-23 -> -18 dBFS) before
        // reaching their -15 dBFS vowel peak. Without the 200 ms floor lag, those 5 ramp frames
        // immediately shifted p90 upward by +2..+3 dB and blocked the -15 dBFS vowel peak.
        let mut gate = LocalBargeIn::default();
        let agent = pcm_frame_at_dbfs(-16.0);
        for i in 0..150 {
            let bg_db = if i % 10 == 0 { -23.5 } else { -26.5 };
            gate.observe_caller_idle(&pcm_frame_at_dbfs(bg_db), true, false);
        }
        gate.reset();
        let floor_before = gate.caller_noise_floor_dbfs();
        assert!(floor_before <= -23.0, "room p90={floor_before}");

        // 5 frames (100 ms) of gradual caller ramp-up below p90 + 8 dB, then 3 vowel peak frames at -14.5 dBFS.
        for ramp_db in [-23.0, -22.0, -21.0, -19.5, -18.5] {
            gate.observe_outbound(&agent);
            assert!(!gate.observe_caller(&pcm_frame_at_dbfs(ramp_db), true));
        }
        let mut triggered_on = None;
        for step in 1..=4 {
            gate.observe_outbound(&agent);
            if gate.observe_caller(&pcm_frame_at_dbfs(-14.5), true) {
                triggered_on = Some(step);
                break;
            }
        }
        assert_eq!(
            triggered_on,
            Some(LOCAL_BARGEIN_STREAK_FRAMES),
            "caller ramp-up must not poison p90 ahead of the -14.5 dBFS vowel peak"
        );
    }

    #[test]
    fn traffic_engine_roar_car_horns_and_street_lulls_do_not_false_pause() {
        let mut gate = LocalBargeIn::default();
        let agent = pcm_frame_at_dbfs(-16.0);
        let silence = pcm_frame_at_dbfs(-58.0);
        for _ in 0..50 {
            gate.observe_caller_idle(&silence, false, false);
        }
        gate.reset();

        // 1. Broadband aperiodic engine roar at -16 dBFS must not trigger local pause.
        for idx in 0..20u64 {
            gate.observe_outbound(&agent);
            let engine = broadband_noise_frame_at_dbfs(-16.0, idx + 1);
            assert!(
                !gate.observe_caller(&engine, true),
                "broadband engine roar must not trigger voiced local barge-in"
            );
        }

        // 2. High-frequency (2350 Hz) and mid-band (1000 Hz) pure-tone car horns must not trigger.
        gate.reset_all();
        for _ in 0..50 {
            gate.observe_caller_idle(&silence, false, false);
        }
        gate.reset();
        for freq in [2350.0f32, 1000.0f32] {
            let horn = pure_tone_frame_at_dbfs(freq, -15.0);
            for _ in 0..10 {
                gate.observe_outbound(&agent);
                assert!(
                    !gate.observe_caller(&horn, true),
                    "pure-tone {freq} Hz car horn must not trigger local barge-in"
                );
            }
        }

        // 3. Passing-car -24 dBFS street burst followed by a 4.0 s lull (-45 dBFS) must retain
        // memory of the street floor across the lull (8.0 s window) so a -20 dBFS follow-up does
        // not look like +25 dB over a quiet room.
        gate.reset_all();
        let passing_car = pcm_frame_at_dbfs(-24.0);
        let street_lull = pcm_frame_at_dbfs(-45.0);
        for _ in 0..60 {
            gate.observe_caller_idle(&passing_car, true, false);
        }
        gate.reset();
        for _ in 0..200 {
            gate.observe_outbound(&agent);
            assert!(!gate.observe_caller(&street_lull, false));
        }
        assert!(
            gate.caller_noise_floor_dbfs() >= -25.0,
            "8 s ambient window must remember -24 dBFS passing traffic across a 4 s street lull (got {} dBFS)",
            gate.caller_noise_floor_dbfs()
        );
    }
}
