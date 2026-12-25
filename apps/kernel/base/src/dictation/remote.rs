//! The kernel sends a bounded WAV upload to the selected speech service.
//! Provider error bodies and transport errors are never returned: they can echo credentials.
use std::borrow::Cow;
use std::io::Read;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::languages::RecognitionLanguages;
use super::{refuse, DaemonError};
use crate::local::{DictationProvider, DICTATION_SAMPLE_RATE_HZ};

const PREWARM_COOLDOWN: Duration = Duration::from_secs(45);
const PREWARM_TIMEOUT: Duration = Duration::from_secs(5);
const IDLE_POOL_TTL: Duration = Duration::from_secs(45);
const REMOTE_PARTIAL_TIMEOUT: Duration = Duration::from_secs(12);
/// Per-chunk remote transcription ceiling (`split_remote_pcm_chunks` caps each chunk at <= 20 s)
/// so a blackholed cellular connection falls back to on-device speech recognition promptly instead
/// of hanging for 100 s.
const REMOTE_FINAL_TIMEOUT: Duration = Duration::from_secs(25);
/// Short ceiling for live calls and locked-phone voice commands so a slow or stalled network falls
/// back to the on-device model quickly on the same recorded audio.
const REMOTE_CALLER_TIMEOUT: Duration = Duration::from_secs(3);
const TRIM_FRAME_BYTES: usize = (DICTATION_SAMPLE_RATE_HZ as usize / 50) * 2; // 20 ms = 640 B
const TRIM_PAD_FRAMES: usize = 13; // 260 ms lead/trail safety padding around active speech
const REMOTE_CHUNK_MAX_FRAMES: usize = 20 * 50; // 20 s max per remote final-pass chunk (< 30 s model window)
const REMOTE_CHUNK_MIN_FRAMES: usize = 10 * 50; // 10 s min before splitting on an inter-sentence pause
const REMOTE_CHUNK_FALLBACK_START_FRAMES: usize = 15 * 50; // 15 s fallback search window for continuous speech
const REMOTE_PAUSE_WINDOW_FRAMES: usize = 15; // 300 ms silence/pause valley window
const REMOTE_PAUSE_RMS_RATIO: f64 = 0.25; // ~12 dB quieter than chunk speech RMS (works over room noise)
const REMOTE_SPEECH_MIN_ACTIVE_FRAMES: usize = 3; // >= 60 ms sustained active speech to reject clicks/room floor
const ACTIVE_RMS_THRESHOLD: f64 = 0.0075; // -42.5 dBFS
const ACTIVE_PEAK_THRESHOLD: u16 = 512; // -36.1 dBFS
const REMOTE_AGC_MIN_RMS: f64 = 0.0075; // -42.5 dBFS AC RMS floor for AGC
const REMOTE_AGC_TARGET_RMS: f64 = 0.133_352; // -17.5 dBFS target active-speech RMS
const REMOTE_AGC_MAX_GAIN: f64 = 15.848_932; // +24.0 dB gain cap for quiet speech
const REMOTE_AGC_SOFT_KNEE: f64 = 0.707_946; // -3.0 dBFS linear passband knee
const REMOTE_AGC_CEILING: f64 = 0.944_061; // -0.5 dBFS soft-limiter ceiling

struct PoolState {
    agent: ureq::Agent,
    last_activity: [Option<Instant>; 2],
    last_prewarm: [Option<Instant>; 2],
}

impl PoolState {
    fn new() -> Self {
        Self {
            agent: build_agent(),
            last_activity: [None, None],
            last_prewarm: [None, None],
        }
    }

    fn reset(&mut self) -> ureq::Agent {
        self.agent = build_agent();
        self.last_activity = [None, None];
        self.agent.clone()
    }
}

#[derive(Clone, Copy)]
enum RemoteTimeout {
    /// Regular prompt-bar dictation: each <= 20 s chunk gets its own ceiling so a long
    /// recording split into several chunks is never cut off by one total budget.
    PerChunk(Duration),
    /// Caller / locked-phone speech: the entire utterance shares one short total ceiling.
    TotalBudget(Duration),
}

pub struct SpeechServices {
    openai: String,
    elevenlabs: String,
    pool: Mutex<PoolState>,
    idle_pool_ttl: Duration,
    final_timeout: Duration,
    caller_timeout: Duration,
    #[cfg(any(test, feature = "test-support"))]
    allow_insecure_prewarm: bool,
}

fn build_agent() -> ureq::Agent {
    crate::outbound_dial::agent_builder()
        .timeout(REMOTE_FINAL_TIMEOUT)
        .max_idle_connections(2)
        // DictationService serializes transcriptions with a 1-permit semaphore.
        .max_idle_connections_per_host(1)
        // Never forward an API key to a redirect destination.
        .redirects(0)
        .build()
}

fn is_transport_timeout(error: &ureq::Error) -> bool {
    let ureq::Error::Transport(transport) = error else {
        return false;
    };
    let mut source = std::error::Error::source(transport);
    while let Some(err) = source {
        if let Some(io_err) = err.downcast_ref::<std::io::Error>() {
            if matches!(
                io_err.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) {
                return true;
            }
        }
        source = err.source();
    }
    false
}

// The ignored live drill runs the real daemon against a loopback speech server.
// Ordinary kernel binaries have no endpoint override.
#[cfg(any(test, feature = "test-support"))]
pub static LIVE_DRILL_ENDPOINT: std::sync::OnceLock<String> = std::sync::OnceLock::new();

impl Default for SpeechServices {
    fn default() -> Self {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(url) = LIVE_DRILL_ENDPOINT.get() {
            return Self::for_test(url.clone());
        }
        Self {
            openai: "https://api.openai.com/v1/audio/transcriptions".into(),
            elevenlabs: "https://api.elevenlabs.io/v1/speech-to-text".into(),
            pool: Mutex::new(PoolState::new()),
            idle_pool_ttl: IDLE_POOL_TTL,
            final_timeout: REMOTE_FINAL_TIMEOUT,
            caller_timeout: REMOTE_CALLER_TIMEOUT,
            #[cfg(any(test, feature = "test-support"))]
            allow_insecure_prewarm: false,
        }
    }
}

impl SpeechServices {
    fn provider_slot(provider: DictationProvider) -> Option<usize> {
        match provider {
            DictationProvider::Openai => Some(0),
            DictationProvider::Elevenlabs => Some(1),
            DictationProvider::Local => None,
        }
    }

    fn endpoint(&self, provider: DictationProvider) -> Option<&str> {
        match provider {
            DictationProvider::Openai => Some(self.openai.as_str()),
            DictationProvider::Elevenlabs => Some(self.elevenlabs.as_str()),
            DictationProvider::Local => None,
        }
    }

    fn note_activity(&self, provider: DictationProvider) {
        if let Some(slot) = Self::provider_slot(provider) {
            let mut pool = self
                .pool
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = Instant::now();
            pool.last_activity[slot] = Some(now);
            pool.last_prewarm[slot] = Some(now);
        }
    }

    /// Returns a pooled agent and whether a live keep-alive socket may be reused for `provider`.
    /// Stale pools older than `idle_pool_ttl` are discarded and rebuilt so we never dial into a
    /// mobile NAT-expired or server-closed idle socket.
    fn checkout_agent(&self, provider: DictationProvider) -> (ureq::Agent, bool) {
        let mut pool = self
            .pool
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(slot) = Self::provider_slot(provider) else {
            return (pool.agent.clone(), false);
        };
        match pool.last_activity[slot] {
            Some(at) if at.elapsed() >= self.idle_pool_ttl => (pool.reset(), false),
            Some(_) => (pool.agent.clone(), true),
            None => (pool.agent.clone(), false),
        }
    }

    fn reset_agent(&self) -> ureq::Agent {
        let mut pool = self
            .pool
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        pool.reset()
    }

    fn prewarm_eligible(&self, provider: DictationProvider) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if crate::is_test_harness() {
            return self.allow_insecure_prewarm;
        }
        self.endpoint(provider)
            .is_some_and(|url| url.starts_with("https://"))
    }

    /// Atomically claims a pre-warm slot if the endpoint is remote HTTPS (or explicitly opted-in
    /// under tests) and has been idle longer than `PREWARM_COOLDOWN`.
    pub fn claim_prewarm(&self, provider: DictationProvider) -> bool {
        let Some(slot) = Self::provider_slot(provider) else {
            return false;
        };
        if !self.prewarm_eligible(provider) {
            return false;
        }
        let mut pool = self
            .pool
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if pool.last_prewarm[slot].is_some_and(|at| at.elapsed() < PREWARM_COOLDOWN) {
            return false;
        }
        pool.last_prewarm[slot] = Some(Instant::now());
        true
    }

    /// Opens and pools a credential-free keep-alive TCP/TLS connection while audio is still recording.
    pub fn prewarm_now(&self, provider: DictationProvider) {
        let Some(url) = self.endpoint(provider) else {
            return;
        };
        let (agent, _) = self.checkout_agent(provider);
        match agent.head(url).timeout(PREWARM_TIMEOUT).call() {
            Ok(response) | Err(ureq::Error::Status(_, response)) => {
                // Draining the empty/short HEAD response returns the socket to ureq's keep-alive pool.
                let _ = std::io::copy(&mut response.into_reader().take(4096), &mut std::io::sink());
                self.note_activity(provider);
            }
            Err(ureq::Error::Transport(_)) => {}
        }
    }

    fn send_transcription_post(
        agent: &ureq::Agent,
        provider: DictationProvider,
        url: &str,
        boundary: &str,
        key: &str,
        body: &[u8],
        timeout: Option<Duration>,
    ) -> Result<ureq::Response, Box<ureq::Error>> {
        let mut request = agent.post(url).set(
            "Content-Type",
            &format!("multipart/form-data; boundary={boundary}"),
        );
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        let request = match provider {
            DictationProvider::Openai => request.set("Authorization", &format!("Bearer {key}")),
            DictationProvider::Elevenlabs => request.set("xi-api-key", key),
            DictationProvider::Local => unreachable!(),
        };
        request.send_bytes(body).map_err(Box::new)
    }

    fn validate_key(key: &str) -> Result<&str, DaemonError> {
        let key = key.trim();
        if !key.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(refuse("dictation_bad_key", "The speech service API key contains invalid characters. Replace it in Settings → Dictation.", false));
        }
        Ok(key)
    }

    pub fn transcribe(
        &self,
        provider: DictationProvider,
        key: &str,
        pcm: &[u8],
        languages: &RecognitionLanguages,
    ) -> Result<String, DaemonError> {
        self.transcribe_with_timeout(
            provider,
            key,
            pcm,
            languages,
            RemoteTimeout::PerChunk(self.final_timeout),
        )
    }

    pub fn transcribe_caller(
        &self,
        provider: DictationProvider,
        key: &str,
        pcm: &[u8],
        languages: &RecognitionLanguages,
    ) -> Result<String, DaemonError> {
        self.transcribe_with_timeout(
            provider,
            key,
            pcm,
            languages,
            RemoteTimeout::TotalBudget(self.caller_timeout),
        )
    }

    fn transcribe_with_timeout(
        &self,
        provider: DictationProvider,
        key: &str,
        pcm: &[u8],
        languages: &RecognitionLanguages,
        timeout: RemoteTimeout,
    ) -> Result<String, DaemonError> {
        let key = Self::validate_key(key)?;
        let Some(trimmed) = trim_remote_pcm(pcm) else {
            return Ok(String::new());
        };
        let chunks = split_remote_pcm_chunks(trimmed);
        let (single_timeout, total_deadline) = match timeout {
            RemoteTimeout::PerChunk(per_chunk) => (per_chunk, None),
            RemoteTimeout::TotalBudget(total) => (total, Some(Instant::now() + total)),
        };
        if chunks.len() == 1 {
            let text = self.transcribe_trimmed_with_timeout(
                provider,
                key,
                trimmed,
                languages,
                Some(single_timeout),
            )?;
            return Ok(filter_unexpected_script(&text, languages));
        }
        let mut parts = Vec::with_capacity(chunks.len());
        for chunk in chunks {
            let Some(trimmed_chunk) = trim_remote_pcm(chunk) else {
                continue;
            };
            let chunk_timeout = match total_deadline {
                Some(deadline) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(network());
                    }
                    remaining
                }
                None => single_timeout,
            };
            let part = self.transcribe_trimmed_with_timeout(
                provider,
                key,
                trimmed_chunk,
                languages,
                Some(chunk_timeout),
            )?;
            let filtered = filter_unexpected_script(&part, languages);
            if !filtered.is_empty() {
                parts.push(filtered);
            }
        }
        Ok(parts.join(" "))
    }

    /// Bounded partial transcription pass using the same pooled keep-alive connection with a short
    /// timeout so a stalled mobile packet never holds the transcription permit across Stop.
    pub fn transcribe_partial(
        &self,
        provider: DictationProvider,
        key: &str,
        pcm: &[u8],
        languages: &RecognitionLanguages,
    ) -> Result<String, DaemonError> {
        let key = Self::validate_key(key)?;
        let Some(trimmed) = trim_remote_pcm(pcm) else {
            return Ok(String::new());
        };
        let text = self.transcribe_trimmed_with_timeout(
            provider,
            key,
            trimmed,
            languages,
            Some(REMOTE_PARTIAL_TIMEOUT),
        )?;
        Ok(filter_unexpected_script(&text, languages))
    }

    fn transcribe_trimmed_with_timeout(
        &self,
        provider: DictationProvider,
        key: &str,
        trimmed: &[u8],
        languages: &RecognitionLanguages,
        timeout: Option<Duration>,
    ) -> Result<String, DaemonError> {
        let (url, model_field, model) = match provider {
            DictationProvider::Openai => (&self.openai, "model", "gpt-transcribe"),
            DictationProvider::Elevenlabs => (&self.elevenlabs, "model_id", "scribe_v2"),
            DictationProvider::Local => unreachable!("local speech uses whisper.cpp"),
        };
        let normalized = normalize_remote_pcm(trimmed);
        let boundary = format!("chariox-{:032x}", rand::random::<u128>());
        let mut body = Vec::with_capacity(normalized.len() + 1024);
        field(&mut body, &boundary, model_field, model);
        if let Some(language) = languages.forced() {
            field(
                &mut body,
                &boundary,
                if provider == DictationProvider::Openai {
                    "language"
                } else {
                    "language_code"
                },
                language,
            );
        } else if provider == DictationProvider::Openai {
            if let RecognitionLanguages::Only(candidates) = languages {
                if candidates.len() >= 2 {
                    field(
                        &mut body,
                        &boundary,
                        "prompt",
                        &language_constraint_prompt(candidates),
                    );
                }
            }
        }
        if provider == DictationProvider::Elevenlabs {
            field(&mut body, &boundary, "tag_audio_events", "false");
            field(&mut body, &boundary, "timestamps_granularity", "none");
        }
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"dictation.wav\"\r\nContent-Type: audio/wav\r\n\r\n").as_bytes());
        write_wav_into(&mut body, &normalized);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let (agent, reused) = self.checkout_agent(provider);
        let attempt =
            Self::send_transcription_post(&agent, provider, url, &boundary, key, &body, timeout);
        let attempt = match attempt {
            // A blackholed socket that already hit our read timeout must be discarded without
            // waiting through a second full timeout; fall straight through to offline fallback.
            Err(err) if is_transport_timeout(&err) => {
                let _ = self.reset_agent();
                Err(err)
            }
            // ureq 2.x never auto-retries non-empty POSTs on reset/stale pooled sockets.
            // Retry this stateless transcription once on a fresh TCP/TLS connection.
            Err(err) if reused && matches!(*err, ureq::Error::Transport(_)) => {
                let fresh = self.reset_agent();
                Self::send_transcription_post(&fresh, provider, url, &boundary, key, &body, timeout)
            }
            other => other,
        };
        let response = match attempt.map_err(|err| *err) {
            Ok(response) if response.status() == 200 => response,
            Ok(_) => return Err(failed()),
            Err(ureq::Error::Status(status, response)) => {
                let mut bytes = Vec::new();
                let _ = response.into_reader().take(65_536).read_to_end(&mut bytes);
                self.note_activity(provider);
                let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
                let is_quota = ["/detail/status", "/error/code", "/error/type"]
                    .into_iter()
                    .filter_map(|ptr| json.pointer(ptr).and_then(|value| value.as_str()))
                    .any(|code| {
                        matches!(
                            code,
                            "quota_exceeded"
                                | "insufficient_quota"
                                | "payment_required"
                                | "billing_hard_limit_reached"
                                | "billing_not_active"
                                | "insufficient_credits"
                                | "credit_limit_exceeded"
                        )
                    });
                return Err(if status == 429 || status == 402 || is_quota {
                    refuse("dictation_quota", "The speech service quota or rate limit was reached. Check your account's billing and limits, then try again.", true)
                } else if status == 401 || status == 403 {
                    refuse("dictation_bad_key", "The speech service rejected the API key. Replace it in Settings → Dictation.", false)
                } else if status >= 500 {
                    network()
                } else {
                    failed()
                });
            }
            Err(ureq::Error::Transport(_)) => return Err(network()),
        };
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(1_048_577)
            .read_to_end(&mut bytes)
            .map_err(|_| network())?;
        if bytes.len() > 1_048_576 {
            return Err(failed());
        }
        self.note_activity(provider);
        let json: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| failed())?;
        json.get("text")
            .and_then(|text| text.as_str())
            .map(|text| text.trim().to_owned())
            .ok_or_else(failed)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test(url: String) -> Self {
        Self {
            openai: url.clone(),
            elevenlabs: url,
            pool: Mutex::new(PoolState::new()),
            idle_pool_ttl: IDLE_POOL_TTL,
            final_timeout: REMOTE_FINAL_TIMEOUT,
            caller_timeout: REMOTE_CALLER_TIMEOUT,
            allow_insecure_prewarm: false,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test_with_prewarm(url: String) -> Self {
        Self {
            openai: url.clone(),
            elevenlabs: url,
            pool: Mutex::new(PoolState::new()),
            idle_pool_ttl: IDLE_POOL_TTL,
            final_timeout: REMOTE_FINAL_TIMEOUT,
            caller_timeout: REMOTE_CALLER_TIMEOUT,
            allow_insecure_prewarm: true,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test_with_idle_ttl(url: String, idle_pool_ttl: Duration) -> Self {
        Self {
            openai: url.clone(),
            elevenlabs: url,
            pool: Mutex::new(PoolState::new()),
            idle_pool_ttl,
            final_timeout: REMOTE_FINAL_TIMEOUT,
            caller_timeout: REMOTE_CALLER_TIMEOUT,
            allow_insecure_prewarm: false,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test_with_final_timeout(url: String, final_timeout: Duration) -> Self {
        Self {
            openai: url.clone(),
            elevenlabs: url,
            pool: Mutex::new(PoolState::new()),
            idle_pool_ttl: IDLE_POOL_TTL,
            final_timeout,
            caller_timeout: REMOTE_CALLER_TIMEOUT,
            allow_insecure_prewarm: false,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test_with_caller_timeout(url: String, caller_timeout: Duration) -> Self {
        Self {
            openai: url.clone(),
            elevenlabs: url,
            pool: Mutex::new(PoolState::new()),
            idle_pool_ttl: IDLE_POOL_TTL,
            final_timeout: REMOTE_FINAL_TIMEOUT,
            caller_timeout,
            allow_insecure_prewarm: false,
        }
    }
}

fn field(body: &mut Vec<u8>, boundary: &str, name: &str, value: &str) {
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
        )
        .as_bytes(),
    );
}

fn frame_energy(frame: &[u8]) -> (f64, u16) {
    let samples = frame.as_chunks::<2>().0;
    if samples.is_empty() {
        return (0.0, 0);
    }
    let mut sum_sq = 0.0_f64;
    let mut frame_peak = 0_u16;
    for pair in samples {
        let sample = i16::from_le_bytes(*pair);
        let abs = sample.unsigned_abs();
        if abs > frame_peak {
            frame_peak = abs;
        }
        let s = f64::from(sample);
        sum_sq += s * s;
    }
    let frame_rms = (sum_sq / samples.len() as f64).sqrt() / 32768.0;
    (frame_rms, frame_peak)
}

/// Splits long (>20 s) trimmed PCM16 audio into <=20 s chunks at natural inter-sentence pauses
/// (or the quietest 20 ms valley in 15..20 s for continuous speech) so remote single-block speech
/// models never truncate long multi-sentence dictations past 30 s.
pub fn split_remote_pcm_chunks(pcm: &[u8]) -> Vec<&[u8]> {
    let aligned = &pcm[..(pcm.len() & !1)];
    if aligned.len() <= REMOTE_CHUNK_MAX_FRAMES * TRIM_FRAME_BYTES {
        return vec![aligned];
    }
    let frame_rms: Vec<f64> = aligned
        .chunks(TRIM_FRAME_BYTES)
        .map(|frame| frame_energy(frame).0)
        .collect();
    let total_frames = frame_rms.len();
    let mut chunks = Vec::new();
    let mut start_frame = 0usize;

    while start_frame < total_frames {
        let remaining = total_frames - start_frame;
        if remaining <= REMOTE_CHUNK_MAX_FRAMES {
            chunks.push(&aligned[start_frame * TRIM_FRAME_BYTES..]);
            break;
        }
        let window_end = start_frame + REMOTE_CHUNK_MAX_FRAMES;
        let search_start = start_frame + REMOTE_CHUNK_MIN_FRAMES;
        let chunk_mean_rms = frame_rms[start_frame..window_end].iter().sum::<f64>()
            / (window_end - start_frame) as f64;

        let mut best_pause: Option<(f64, usize)> = None;
        if window_end >= search_start + REMOTE_PAUSE_WINDOW_FRAMES {
            let mut window_sum: f64 = frame_rms
                [search_start..search_start + REMOTE_PAUSE_WINDOW_FRAMES]
                .iter()
                .sum();
            let last_w = window_end - REMOTE_PAUSE_WINDOW_FRAMES;
            for w in search_start..=last_w {
                if w > search_start {
                    window_sum += frame_rms[w + REMOTE_PAUSE_WINDOW_FRAMES - 1] - frame_rms[w - 1];
                }
                let mean = window_sum / REMOTE_PAUSE_WINDOW_FRAMES as f64;
                if best_pause.is_none_or(|(best_mean, _)| mean < best_mean) {
                    best_pause = Some((mean, w + REMOTE_PAUSE_WINDOW_FRAMES / 2));
                }
            }
        }

        let split_frame = match best_pause {
            Some((pause_rms, midpoint))
                if pause_rms
                    <= (chunk_mean_rms * REMOTE_PAUSE_RMS_RATIO).max(ACTIVE_RMS_THRESHOLD) =>
            {
                midpoint
            }
            _ => {
                let fallback_start = start_frame + REMOTE_CHUNK_FALLBACK_START_FRAMES;
                (fallback_start..window_end)
                    .min_by(|&a, &b| frame_rms[a].total_cmp(&frame_rms[b]))
                    .unwrap_or(window_end)
            }
        };

        let end_byte = (split_frame * TRIM_FRAME_BYTES).min(aligned.len());
        chunks.push(&aligned[start_frame * TRIM_FRAME_BYTES..end_byte]);
        start_frame = split_frame;
    }

    chunks
}

/// Formats a concise language-constraint prompt for OpenAI when the person configured 2+
/// specific languages (so OpenAI does not drift into unrelated languages on quiet speech).
pub fn language_constraint_prompt(candidates: &[String]) -> String {
    let names: Vec<String> = candidates
        .iter()
        .map(|code| match code.as_str() {
            "en" => "English".to_string(),
            "es" => "Spanish".to_string(),
            "fr" => "French".to_string(),
            "de" => "German".to_string(),
            "pt" => "Portuguese".to_string(),
            "it" => "Italian".to_string(),
            "nl" => "Dutch".to_string(),
            "sv" => "Swedish".to_string(),
            "da" => "Danish".to_string(),
            "no" => "Norwegian".to_string(),
            "fi" => "Finnish".to_string(),
            "pl" => "Polish".to_string(),
            "cs" => "Czech".to_string(),
            "ro" => "Romanian".to_string(),
            "hu" => "Hungarian".to_string(),
            "tr" => "Turkish".to_string(),
            "ja" => "Japanese".to_string(),
            "zh" => "Chinese".to_string(),
            "ko" => "Korean".to_string(),
            "ru" => "Russian".to_string(),
            "ar" => "Arabic".to_string(),
            other => other.to_ascii_uppercase(),
        })
        .collect();
    let list = match names.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        many => format!(
            "{}, and {}",
            many[..many.len() - 1].join(", "),
            many[many.len() - 1]
        ),
    };
    if names.len() >= 2 {
        format!("Transcribe verbatim in {list}, preserving switches between them.")
    } else {
        format!("Transcribe only in {list}.")
    }
}

fn is_latin_only_language(code: &str) -> bool {
    matches!(
        code,
        "en" | "es"
            | "fr"
            | "de"
            | "pt"
            | "it"
            | "nl"
            | "sv"
            | "da"
            | "no"
            | "fi"
            | "pl"
            | "cs"
            | "sk"
            | "ro"
            | "hu"
            | "hr"
            | "sl"
            | "et"
            | "lt"
            | "lv"
            | "mt"
            | "tr"
            | "id"
            | "ms"
            | "vi"
            | "ca"
            | "eu"
            | "gl"
    )
}

fn is_latin_letter(ch: char) -> bool {
    ch.is_ascii_alphabetic()
        || matches!(
            ch as u32,
            0x00C0..=0x024F | 0x1E00..=0x1EFF
        )
}

/// Drops phantom non-Latin hallucinations (e.g. CJK/Cyrillic/Arabic noise bursts) when every
/// configured dictation language uses Latin script.
pub fn filter_unexpected_script(text: &str, languages: &RecognitionLanguages) -> String {
    let RecognitionLanguages::Only(candidates) = languages else {
        return text.to_string();
    };
    if candidates.is_empty() || !candidates.iter().all(|c| is_latin_only_language(c)) {
        return text.to_string();
    }
    let mut alpha_total = 0usize;
    let mut non_latin = 0usize;
    for ch in text.chars() {
        if ch.is_alphabetic() {
            alpha_total += 1;
            if !is_latin_letter(ch) {
                non_latin += 1;
            }
        }
    }
    if alpha_total > 0 && non_latin * 2 > alpha_total {
        String::new()
    } else {
        text.to_string()
    }
}

fn soft_limit(sample: f64) -> f64 {
    let mag = sample.abs();
    if mag <= REMOTE_AGC_SOFT_KNEE {
        return sample;
    }
    let headroom = REMOTE_AGC_CEILING - REMOTE_AGC_SOFT_KNEE;
    let excess = (mag - REMOTE_AGC_SOFT_KNEE) / headroom;
    sample.signum() * (REMOTE_AGC_SOFT_KNEE + headroom * excess.tanh())
}

/// Applies DC-removed, soft-limited active-speech AGC toward `-17.5 dBFS` (capped at `+24 dB`,
/// linear below `-3 dBFS`, smooth `tanh` soft limiter up to `-0.5 dBFS`) so quiet phone captures
/// (e.g. `-32.1 dBFS` with a loud screen-tap click or DC offset) reach remote models clearly
/// without distorting constant-DC test fixtures or clipping transients.
pub fn normalize_remote_pcm(pcm: &[u8]) -> Cow<'_, [u8]> {
    let samples = pcm.as_chunks::<2>().0;
    if samples.is_empty() {
        return Cow::Borrowed(pcm);
    }
    let count = samples.len() as f64;
    let mut sum = 0.0_f64;
    for pair in samples {
        sum += f64::from(i16::from_le_bytes(*pair));
    }
    let mean = sum / count;
    let mut ac_sum_sq = 0.0_f64;
    for pair in samples {
        let diff = f64::from(i16::from_le_bytes(*pair)) - mean;
        ac_sum_sq += diff * diff;
    }
    let ac_rms = (ac_sum_sq / count).sqrt() / 32768.0;
    if ac_rms < REMOTE_AGC_MIN_RMS {
        return Cow::Borrowed(pcm);
    }
    // Estimate active-speech AC RMS per 20 ms frame and drop top transient outlier frames
    // (e.g. a screen-tap click at Start/Stop) so they neither inflate speech RMS nor collapse gain.
    let frame_samples = TRIM_FRAME_BYTES / 2;
    let mut active_frame_rms: Vec<f64> = Vec::new();
    for frame in samples.chunks(frame_samples) {
        if frame.is_empty() {
            continue;
        }
        let mut frame_sq = 0.0_f64;
        for pair in frame {
            let diff = f64::from(i16::from_le_bytes(*pair)) - mean;
            frame_sq += diff * diff;
        }
        let rms = (frame_sq / frame.len() as f64).sqrt() / 32768.0;
        if rms >= REMOTE_AGC_MIN_RMS {
            active_frame_rms.push(rms);
        }
    }
    let speech_rms = if !active_frame_rms.is_empty() {
        active_frame_rms.sort_by(f64::total_cmp);
        let trim_top = if active_frame_rms.len() >= 5 {
            (active_frame_rms.len() / 10).clamp(1, active_frame_rms.len() / 5)
        } else {
            0
        };
        let kept = &active_frame_rms[..active_frame_rms.len() - trim_top];
        (kept.iter().map(|r| r * r).sum::<f64>() / kept.len() as f64).sqrt()
    } else {
        ac_rms
    };
    if speech_rms < REMOTE_AGC_MIN_RMS || speech_rms >= REMOTE_AGC_TARGET_RMS {
        return Cow::Borrowed(pcm);
    }
    let gain = (REMOTE_AGC_TARGET_RMS / speech_rms).clamp(1.0, REMOTE_AGC_MAX_GAIN);
    if gain <= 1.01 {
        return Cow::Borrowed(pcm);
    }
    let mut out = Vec::with_capacity(pcm.len());
    for pair in samples {
        let centered = (f64::from(i16::from_le_bytes(*pair)) - mean) / 32768.0;
        let limited = soft_limit(centered * gain);
        let scaled = (limited * 32768.0)
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        out.extend_from_slice(&scaled.to_le_bytes());
    }
    Cow::Owned(out)
}

/// Trims dead leading/trailing silence while keeping generous safety padding around speech.
/// Returns `None` when fewer than [`REMOTE_SPEECH_MIN_ACTIVE_FRAMES`] (60 ms) exceed the active
/// speech threshold so ambient room noise and clicks never trigger remote hallucinations.
pub fn trim_remote_pcm(pcm: &[u8]) -> Option<&[u8]> {
    let aligned_len = pcm.len() & !1;
    let pcm = &pcm[..aligned_len];
    if pcm.is_empty() {
        return None;
    }
    let mut active_frames = 0usize;
    let mut first_active: Option<usize> = None;
    let mut last_active: Option<usize> = None;

    for (frame_idx, frame) in pcm.chunks(TRIM_FRAME_BYTES).enumerate() {
        if frame.len() < 2 {
            continue;
        }
        let (frame_rms, frame_peak) = frame_energy(frame);
        if frame_rms >= ACTIVE_RMS_THRESHOLD || frame_peak >= ACTIVE_PEAK_THRESHOLD {
            active_frames += 1;
            if first_active.is_none() {
                first_active = Some(frame_idx);
            }
            last_active = Some(frame_idx);
        }
    }

    if active_frames < REMOTE_SPEECH_MIN_ACTIVE_FRAMES {
        return None;
    }
    let (Some(first), Some(last)) = (first_active, last_active) else {
        return None;
    };
    let start = first.saturating_sub(TRIM_PAD_FRAMES) * TRIM_FRAME_BYTES;
    let end = ((last + 1 + TRIM_PAD_FRAMES) * TRIM_FRAME_BYTES).min(pcm.len());
    Some(&pcm[start..end])
}

fn write_wav_into(out: &mut Vec<u8>, pcm: &[u8]) {
    out.reserve(pcm.len() + 44);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(pcm.len() as u32 + 36).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&DICTATION_SAMPLE_RATE_HZ.to_le_bytes());
    out.extend_from_slice(&(DICTATION_SAMPLE_RATE_HZ * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    out.extend_from_slice(pcm);
}

fn network() -> DaemonError {
    refuse("dictation_network", "The kernel could not reach the speech service. Check its network connection and try again.", true)
}
fn failed() -> DaemonError {
    refuse(
        "dictation_transcription_failed",
        "The speech service could not transcribe that recording. Try again.",
        true,
    )
}
