// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use super::{run, StepByStep};
use crate::calls::{CallFuture, CallTranscriber};
use crate::error::DaemonError;
use crate::local::{VoiceConversationEngine, VoiceConversationTarget};
use crate::voice::conversation::Shared;
use crate::voice_capabilities::duplex::{AgentToolInvoker, BoxFuture};

/// Hears "hello" after a while, so a test can end the conversation while the words are still being worked out.
struct SlowTranscriber {
    started: Arc<AtomicBool>,
}

impl CallTranscriber for SlowTranscriber {
    fn transcribe_16khz_pcm<'a>(&'a self, _pcm: &'a [u8]) -> CallFuture<'a, String> {
        Box::pin(async move {
            self.started.store(true, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(300)).await;
            Ok("hello".to_owned())
        })
    }
}

struct CountingAgent(Arc<AtomicUsize>);

impl AgentToolInvoker for CountingAgent {
    fn invoke_agent<'a>(
        &'a self,
        _session_id: &'a str,
        _agent_id: &'a str,
        _prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok("Hi.".to_owned()) })
    }
}

fn frames(level: i16, ms: usize) -> Vec<Vec<u8>> {
    (0..ms / 20)
        .map(|_| {
            (0..320)
                .flat_map(|i| {
                    let sample = if i % 2 == 0 { level } else { -level };
                    sample.to_le_bytes()
                })
                .collect()
        })
        .collect()
}

#[tokio::test]
async fn ending_the_conversation_stops_the_answer_still_being_worked_out() {
    let temp = crate::test_temp_dir::TestTempDir::new("voice-step-by-step-end");
    let started = Arc::new(AtomicBool::new(false));
    let prompts = Arc::new(AtomicUsize::new(0));
    let parts = StepByStep {
        transcriber: Arc::new(SlowTranscriber {
            started: Arc::clone(&started),
        }),
        invoker: Arc::new(CountingAgent(Arc::clone(&prompts))),
        voice: crate::voice::VoiceService::new(temp.path().join("voice")),
        vault: None,
        owner_id: "owner".into(),
        session_id: "room".into(),
        agent_id: "ada".into(),
    };
    let shared = Shared::new(
        "voice-test",
        VoiceConversationTarget {
            session_id: "room".into(),
            agent_id: "ada".into(),
        },
        "ada".into(),
        VoiceConversationEngine::StepByStep {
            reason: "Live voice is off.".into(),
        },
    );
    let (microphone, heard) = mpsc::channel(super::FRAME_BACKLOG);
    let conversation = tokio::spawn(run(parts, heard, shared));
    for frame in frames(8_000, 600).into_iter().chain(frames(0, 800)) {
        microphone.send(frame).await.unwrap();
    }
    for _ in 0..200 {
        if started.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        started.load(Ordering::SeqCst),
        "the person's words are being recognized"
    );

    // The person ends the conversation while their last words are still being recognized.
    conversation.abort();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        prompts.load(Ordering::SeqCst),
        0,
        "no prompt reaches the agent after the conversation ended"
    );
}

#[tokio::test]
async fn row2567_step_by_step_noise_and_speech_never_stop_answer_and_real_sentence_answers_afterward(
) {
    use std::sync::Mutex;
    use tokio::sync::Notify;

    use crate::local::{VoiceCaptionSpeaker, VoiceConversationFeedEvent};
    use crate::voice::catalog::{FileSpec, RuntimeKind, RuntimeSpec, VoiceCatalog, VoiceSpec};
    use crate::voice::engine::{SynthesizedAudio, TtsEngine};
    use crate::voice::remote::CloudVoiceServices;

    struct SlowTts {
        started: Arc<Notify>,
        release: Arc<Notify>,
    }

    impl TtsEngine for SlowTts {
        fn synthesize(
            &self,
            _dir: &std::path::Path,
            voice: &VoiceSpec,
            _text: &str,
        ) -> Result<SynthesizedAudio, DaemonError> {
            self.started.notify_one();
            let release = Arc::clone(&self.release);
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            let notified = Arc::new(AtomicBool::new(false));
            let notified_clone = Arc::clone(&notified);
            tokio::runtime::Handle::current().spawn(async move {
                release.notified().await;
                notified_clone.store(true, Ordering::SeqCst);
            });
            while !notified.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(SynthesizedAudio {
                pcm: vec![0x10; 4_410],
                sample_rate_hz: voice.sample_rate_hz,
            })
        }

        fn release(&self) {}
    }

    struct ScriptedTranscriber {
        outputs: Mutex<std::collections::VecDeque<String>>,
    }

    impl CallTranscriber for ScriptedTranscriber {
        fn transcribe_16khz_pcm<'a>(&'a self, _pcm: &'a [u8]) -> CallFuture<'a, String> {
            let next = self.outputs.lock().unwrap().pop_front().unwrap_or_default();
            Box::pin(async move { Ok(next) })
        }
    }

    struct EchoAgent(Arc<Mutex<Vec<String>>>);

    impl AgentToolInvoker for EchoAgent {
        fn invoke_agent<'a>(
            &'a self,
            _session_id: &'a str,
            _agent_id: &'a str,
            prompt: &'a str,
        ) -> BoxFuture<'a, Result<String, DaemonError>> {
            let prompt = prompt.to_owned();
            self.0.lock().unwrap().push(prompt.clone());
            Box::pin(async move { Ok(format!("Answer to: {prompt}")) })
        }
    }

    let temp = crate::test_temp_dir::TestTempDir::new("voice-step-by-step-row2567");
    let model_bytes = b"onnx";
    let config_bytes = b"{}";
    let runtime_dir = RuntimeSpec::runtime_dir(temp.path());
    std::fs::create_dir_all(&runtime_dir).unwrap();
    std::fs::write(runtime_dir.join("piper"), b"bin").unwrap();
    std::fs::write(RuntimeSpec::installed_marker_path(temp.path()), "test-sha").unwrap();
    std::fs::write(temp.path().join("en.onnx"), model_bytes).unwrap();
    std::fs::write(temp.path().join("en.onnx.json"), config_bytes).unwrap();
    let catalog = VoiceCatalog {
        runtime: Some(RuntimeSpec {
            id: "piper-test".to_owned(),
            kind: RuntimeKind::Piper,
            archive: FileSpec {
                file_name: "piper.tar.gz".to_owned(),
                url: "http://127.0.0.1/piper.tar.gz".to_owned(),
                sha256: "test-sha".to_owned(),
                size_bytes: 3,
            },
            extra_archive: None,
            executable_relpath: "piper".to_owned(),
            library_relpath: ".".to_owned(),
            data_dir_relpath: None,
        }),
        voices: vec![VoiceSpec {
            id: "en-test".to_owned(),
            language: "en".to_owned(),
            sample_rate_hz: 22_050,
            model: FileSpec {
                file_name: "en.onnx".to_owned(),
                url: "http://127.0.0.1/en.onnx".to_owned(),
                sha256: String::new(),
                size_bytes: model_bytes.len() as u64,
            },
            config: FileSpec {
                file_name: "en.onnx.json".to_owned(),
                url: "http://127.0.0.1/en.onnx.json".to_owned(),
                sha256: String::new(),
                size_bytes: config_bytes.len() as u64,
            },
        }],
    };

    let tts_started = Arc::new(Notify::new());
    let tts_release = Arc::new(Notify::new());
    let voice = crate::voice::VoiceService::with_parts(
        temp.path().to_path_buf(),
        catalog,
        Arc::new(SlowTts {
            started: Arc::clone(&tts_started),
            release: Arc::clone(&tts_release),
        }),
        CloudVoiceServices::default(),
    );

    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let parts = StepByStep {
        transcriber: Arc::new(ScriptedTranscriber {
            outputs: Mutex::new(
                [
                    "What is the status?".to_owned(),
                    String::new(), // handling/rubbing noise -> no words
                    "Also check the train.".to_owned(),
                ]
                .into(),
            ),
        }),
        invoker: Arc::new(EchoAgent(Arc::clone(&asked))),
        voice,
        vault: None,
        owner_id: "owner".into(),
        session_id: "room".into(),
        agent_id: "ada".into(),
    };
    let shared = Shared::new(
        "voice-row2567",
        VoiceConversationTarget {
            session_id: "room".into(),
            agent_id: "ada".into(),
        },
        "ada".into(),
        VoiceConversationEngine::StepByStep {
            reason: "Live voice is off.".into(),
        },
    );
    let mut feed = shared.feed.subscribe();
    let (microphone, heard) = mpsc::channel(super::FRAME_BACKLOG);
    let conversation = tokio::spawn(run(parts, heard, Arc::clone(&shared)));

    // 1. First real question.
    for frame in frames(8_000, 600).into_iter().chain(frames(0, 800)) {
        microphone.send(frame).await.unwrap();
    }
    tokio::time::timeout(Duration::from_secs(3), tts_started.notified())
        .await
        .expect("first answer begins speaking");

    // 2. While the first answer is still speaking: rubbing/knocking noise AND a real follow-up sentence.
    for frame in frames(10_000, 140).into_iter().chain(frames(0, 800)) {
        microphone.send(frame).await.unwrap();
    }
    // Also cover noise long enough to reach transcription after short clicks are filtered.
    for frame in frames(10_000, 400).into_iter().chain(frames(0, 800)) {
        microphone.send(frame).await.unwrap();
    }
    for frame in frames(9_000, 600).into_iter().chain(frames(0, 800)) {
        microphone.send(frame).await.unwrap();
    }

    tts_release.notify_one();
    tokio::time::timeout(Duration::from_secs(3), tts_started.notified())
        .await
        .expect("second answer begins after first finishes");
    tts_release.notify_one();

    let mut stop_playback_count = 0usize;
    let mut audio_count = 0usize;
    let mut voice_captions = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && audio_count < 2 {
        match tokio::time::timeout(Duration::from_millis(100), feed.recv()).await {
            Ok(Ok(VoiceConversationFeedEvent::StopPlayback)) => stop_playback_count += 1,
            Ok(Ok(VoiceConversationFeedEvent::Audio { .. })) => audio_count += 1,
            Ok(Ok(VoiceConversationFeedEvent::Caption {
                speaker: VoiceCaptionSpeaker::Voice,
                text,
                ..
            })) => voice_captions.push(text),
            _ => {}
        }
    }

    conversation.abort();
    assert_eq!(
        stop_playback_count, 0,
        "handling noise or voices during StepByStep answer must NEVER emit StopPlayback"
    );
    assert_eq!(
        audio_count, 2,
        "both the first answer and the follow-up spoken during it must finish playing"
    );
    assert_eq!(
        *asked.lock().unwrap(),
        vec![
            "What is the status?".to_owned(),
            "Also check the train.".to_owned()
        ],
        "noise must not invoke the agent; real sentence spoken during the reply must be answered afterwards"
    );
    assert!(
        voice_captions
            .iter()
            .any(|t| t.contains("Answer to: What is the status?")),
        "first answer must complete: {voice_captions:?}"
    );
    assert!(
        voice_captions
            .iter()
            .any(|t| t.contains("Answer to: Also check the train.")),
        "follow-up spoken during reply must be answered afterwards: {voice_captions:?}"
    );
}

struct CountingTranscriber(Arc<AtomicUsize>);

impl CallTranscriber for CountingTranscriber {
    fn transcribe_16khz_pcm<'a>(&'a self, _pcm: &'a [u8]) -> CallFuture<'a, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok("what time is it".to_owned()) })
    }
}

fn mic1_room_frames(
    n_frames: usize,
    dc_hum_db: f64,
    voice_noise_db: f64,
    seed: u64,
) -> Vec<Vec<u8>> {
    let n_samples = n_frames * 320;
    let mut state = seed.max(1);
    let (mut b0, mut b1) = (0.0_f64, 0.0_f64);
    let mut pink = Vec::with_capacity(n_samples);
    for _ in 0..n_samples {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let w = ((state >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0;
        b0 = 0.99 * b0 + w * 0.05;
        b1 = 0.85 * b1 + w * 0.15;
        pink.push(b0 + b1 + w * 0.1);
    }
    let pink_rms = (pink.iter().map(|v| v * v).sum::<f64>() / n_samples.max(1) as f64).sqrt();
    let pink_scale = (10.0_f64.powf(voice_noise_db / 20.0) * 32_768.0) / pink_rms.max(1e-9);
    let hum_amp = 10.0_f64.powf(dc_hum_db / 20.0) * 32_768.0;
    let mut pcm = Vec::with_capacity(n_samples * 2);
    for (i, p) in pink.into_iter().enumerate() {
        let hum =
            hum_amp * (0.7 + 0.7 * (2.0 * std::f64::consts::PI * 50.0 * i as f64 / 16_000.0).sin());
        let s = (hum + p * pink_scale)
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        pcm.extend_from_slice(&s.to_le_bytes());
    }
    pcm.as_chunks::<640>()
        .0
        .iter()
        .map(|f| f.to_vec())
        .collect()
}

fn tone_frame(freq_hz: f64, db: f64) -> Vec<u8> {
    let amp = 10.0_f64.powf(db / 20.0) * 32_768.0 * std::f64::consts::SQRT_2;
    let mut out = Vec::with_capacity(640);
    for k in 0..320 {
        let s = (amp * (2.0 * std::f64::consts::PI * freq_hz * k as f64 / 16_000.0).sin())
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[tokio::test]
async fn hears_1m_quiet_speech_over_mic1_dc_rumble_after_startup_zeros_and_ramp() {
    let temp = crate::test_temp_dir::TestTempDir::new("voice-step-by-step-1m");
    let transcribed = Arc::new(AtomicUsize::new(0));
    let prompts = Arc::new(AtomicUsize::new(0));
    let parts = StepByStep {
        transcriber: Arc::new(CountingTranscriber(Arc::clone(&transcribed))),
        invoker: Arc::new(CountingAgent(Arc::clone(&prompts))),
        voice: crate::voice::VoiceService::new(temp.path().join("voice")),
        vault: None,
        owner_id: "owner".into(),
        session_id: "room".into(),
        agent_id: "ada".into(),
    };
    let shared = Shared::new(
        "voice-test-1m",
        VoiceConversationTarget {
            session_id: "room".into(),
            agent_id: "ada".into(),
        },
        "ada".into(),
        VoiceConversationEngine::StepByStep {
            reason: "Live voice is off.".into(),
        },
    );
    let (microphone, heard) = mpsc::channel(super::FRAME_BACKLOG);
    let conversation = tokio::spawn(run(parts, heard, shared));

    // Startup zeros + ADC ramp + 1 s Mic1 DC/50Hz room + 1.4 s quiet 1 m speech (-50 dBFS) + 1 s room.
    for _ in 0..3 {
        microphone.send(vec![0u8; 640]).await.unwrap();
    }
    for db in [-90.0, -84.0, -78.0, -70.0] {
        microphone.send(tone_frame(1000.0, db)).await.unwrap();
    }
    for frame in mic1_room_frames(50, -62.3, -71.0, 0x2504) {
        microphone.send(frame).await.unwrap();
    }
    for _ in 0..70 {
        microphone.send(tone_frame(900.0, -50.0)).await.unwrap();
    }
    for frame in mic1_room_frames(50, -62.3, -71.0, 0x2505) {
        microphone.send(frame).await.unwrap();
    }
    for _ in 0..200 {
        if prompts.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    conversation.abort();
    assert_eq!(
        transcribed.load(Ordering::SeqCst),
        1,
        "1 m speech at -50 dBFS must trigger step-by-step recognition"
    );
    assert_eq!(
        prompts.load(Ordering::SeqCst),
        1,
        "1 m speech at -50 dBFS must reach the agent"
    );
}

#[tokio::test]
async fn ignores_short_clicks_and_recovers_when_room_noise_jumps_after_speech() {
    let temp = crate::test_temp_dir::TestTempDir::new("voice-step-by-step-c3");
    let transcribed = Arc::new(AtomicUsize::new(0));
    let prompts = Arc::new(AtomicUsize::new(0));
    let parts = StepByStep {
        transcriber: Arc::new(CountingTranscriber(Arc::clone(&transcribed))),
        invoker: Arc::new(CountingAgent(Arc::clone(&prompts))),
        voice: crate::voice::VoiceService::new(temp.path().join("voice")),
        vault: None,
        owner_id: "owner".into(),
        session_id: "room".into(),
        agent_id: "ada".into(),
    };
    let shared = Shared::new(
        "voice-test-c3",
        VoiceConversationTarget {
            session_id: "room".into(),
            agent_id: "ada".into(),
        },
        "ada".into(),
        VoiceConversationEngine::StepByStep {
            reason: "Live voice is off.".into(),
        },
    );
    let (microphone, heard) = mpsc::channel(super::FRAME_BACKLOG);
    let conversation = tokio::spawn(run(parts, heard, shared));

    // Short 100 ms click (-28 dBFS) followed by quiet room: must be ignored (< 12 speech frames).
    for frame in mic1_room_frames(30, -62.3, -71.0, 0x2510) {
        microphone.send(frame).await.unwrap();
    }
    for _ in 0..5 {
        microphone.send(tone_frame(880.0, -28.0)).await.unwrap();
    }
    for frame in mic1_room_frames(50, -62.3, -71.0, 0x2511) {
        microphone.send(frame).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        transcribed.load(Ordering::SeqCst),
        0,
        "short 100 ms click must not start recognition"
    );

    // Real 1 m speech (-46 dBFS) followed by +7 dB straddling room jump (-64 voice / -56 DC).
    for _ in 0..70 {
        microphone.send(tone_frame(900.0, -46.0)).await.unwrap();
    }
    for frame in mic1_room_frames(220, -56.0, -64.0, 0x2512) {
        microphone.send(frame).await.unwrap();
    }
    for _ in 0..200 {
        if prompts.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    conversation.abort();
    assert_eq!(
        transcribed.load(Ordering::SeqCst),
        1,
        "1 m speech followed by rising room floor must recover and transcribe once"
    );
    assert_eq!(prompts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn ignores_steady_mic1_room_noise_and_low_frequency_fridge_hum() {
    let temp = crate::test_temp_dir::TestTempDir::new("voice-step-by-step-noise");
    let transcribed = Arc::new(AtomicUsize::new(0));
    let prompts = Arc::new(AtomicUsize::new(0));
    let parts = StepByStep {
        transcriber: Arc::new(CountingTranscriber(Arc::clone(&transcribed))),
        invoker: Arc::new(CountingAgent(Arc::clone(&prompts))),
        voice: crate::voice::VoiceService::new(temp.path().join("voice")),
        vault: None,
        owner_id: "owner".into(),
        session_id: "room".into(),
        agent_id: "ada".into(),
    };
    let shared = Shared::new(
        "voice-test-noise",
        VoiceConversationTarget {
            session_id: "room".into(),
            agent_id: "ada".into(),
        },
        "ada".into(),
        VoiceConversationEngine::StepByStep {
            reason: "Live voice is off.".into(),
        },
    );
    let (microphone, heard) = mpsc::channel(super::FRAME_BACKLOG);
    let conversation = tokio::spawn(run(parts, heard, shared));

    // Startup zeros + ADC ramp + 4 s Mic1 room + 3 s -57 dBFS 50/100/150 Hz fridge hum + 2 s room.
    for _ in 0..3 {
        microphone.send(vec![0u8; 640]).await.unwrap();
    }
    for db in [-90.0, -84.0, -78.0, -70.0] {
        microphone.send(tone_frame(1000.0, db)).await.unwrap();
    }
    for frame in mic1_room_frames(200, -62.3, -71.0, 0x2520) {
        microphone.send(frame).await.unwrap();
    }
    let hum_amp = 10.0_f64.powf(-57.0 / 20.0) * 32_768.0;
    for (idx, mut frame) in mic1_room_frames(150, -62.3, -71.0, 0x2521)
        .into_iter()
        .enumerate()
    {
        for (k, pair) in frame.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let t = (idx * 320 + k) as f64 / 16_000.0;
            let base = f64::from(i16::from_le_bytes(*pair));
            let hum = hum_amp
                * (0.75 * (2.0 * std::f64::consts::PI * 50.0 * t).sin()
                    + 0.45 * (2.0 * std::f64::consts::PI * 100.0 * t).sin()
                    + 0.25 * (2.0 * std::f64::consts::PI * 150.0 * t).sin());
            let s = (base + hum)
                .round()
                .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
            *pair = s.to_le_bytes();
        }
        microphone.send(frame).await.unwrap();
    }
    for frame in mic1_room_frames(100, -62.3, -71.0, 0x2522) {
        microphone.send(frame).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    conversation.abort();
    assert_eq!(
        transcribed.load(Ordering::SeqCst),
        0,
        "steady Mic1 room noise and low-frequency fridge hum must not trigger recognition"
    );
    assert_eq!(prompts.load(Ordering::SeqCst), 0);
}

struct InstantTranscriber(&'static str);

impl CallTranscriber for InstantTranscriber {
    fn transcribe_16khz_pcm<'a>(&'a self, _pcm: &'a [u8]) -> CallFuture<'a, String> {
        let text = self.0.to_owned();
        Box::pin(async move { Ok(text) })
    }
}

struct ErrorAgent {
    code: &'static str,
    message: &'static str,
}

impl AgentToolInvoker for ErrorAgent {
    fn invoke_agent<'a>(
        &'a self,
        _session_id: &'a str,
        _agent_id: &'a str,
        _prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>> {
        let error = DaemonError::RelayTransport {
            operation: "voice_conversation",
            code: self.code.to_owned(),
            message: self.message.to_owned(),
            retryable: false,
        };
        Box::pin(async move { Err(error) })
    }
}

#[tokio::test]
async fn step_by_step_captions_plain_sentence_without_internal_error_prefix() {
    let temp = crate::test_temp_dir::TestTempDir::new("voice-step-by-step-plain-error");
    let parts = StepByStep {
        transcriber: Arc::new(InstantTranscriber("check status")),
        invoker: Arc::new(ErrorAgent {
            code: "voice_conversation_agent_no_answer",
            message: "The agent stopped without an answer.",
        }),
        voice: crate::voice::VoiceService::new(temp.path().join("voice")),
        vault: None,
        owner_id: "owner".into(),
        session_id: "room".into(),
        agent_id: "ada".into(),
    };
    let shared = Shared::new(
        "voice-test-plain-error",
        VoiceConversationTarget {
            session_id: "room".into(),
            agent_id: "ada".into(),
        },
        "ada".into(),
        VoiceConversationEngine::StepByStep {
            reason: "Live voice is off.".into(),
        },
    );
    let mut feed = shared.feed.subscribe();
    let (microphone, heard) = mpsc::channel(super::FRAME_BACKLOG);
    let conversation = tokio::spawn(run(parts, heard, shared));
    for frame in frames(8_000, 600).into_iter().chain(frames(0, 800)) {
        microphone.send(frame).await.unwrap();
    }

    let voice_caption = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(crate::local::VoiceConversationFeedEvent::Caption {
                speaker: crate::local::VoiceCaptionSpeaker::Voice,
                text,
                ..
            }) = feed.recv().await
            {
                return text;
            }
        }
    })
    .await
    .expect("step-by-step emits voice caption");

    conversation.abort();
    assert_eq!(
        voice_caption, "The agent stopped without an answer.",
        "step-by-step Talk must caption the plain sentence, never DaemonError::to_string()"
    );
}

#[tokio::test]
async fn row2505_step_by_step_ninth_followup_while_answering_is_explicitly_refused_with_bounded_backlog(
) {
    use std::sync::Mutex;
    use tokio::sync::Notify;

    use crate::local::{VoiceCaptionSpeaker, VoiceConversationFeedEvent};
    use crate::voice::catalog::{FileSpec, RuntimeKind, RuntimeSpec, VoiceCatalog, VoiceSpec};
    use crate::voice::engine::{SynthesizedAudio, TtsEngine};
    use crate::voice::remote::CloudVoiceServices;

    struct HoldFirstTts {
        hold_first: AtomicBool,
        started: Arc<Notify>,
        release: Arc<Notify>,
        spoken: Arc<Mutex<Vec<String>>>,
    }

    impl TtsEngine for HoldFirstTts {
        fn synthesize(
            &self,
            _dir: &std::path::Path,
            voice: &VoiceSpec,
            text: &str,
        ) -> Result<SynthesizedAudio, DaemonError> {
            self.spoken.lock().unwrap().push(text.to_owned());
            if self.hold_first.swap(false, Ordering::SeqCst) {
                self.started.notify_one();
                let release = Arc::clone(&self.release);
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                let notified = Arc::new(AtomicBool::new(false));
                let notified_clone = Arc::clone(&notified);
                tokio::runtime::Handle::current().spawn(async move {
                    release.notified().await;
                    notified_clone.store(true, Ordering::SeqCst);
                });
                while !notified.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            Ok(SynthesizedAudio {
                pcm: vec![0x10; 4_410],
                sample_rate_hz: voice.sample_rate_hz,
            })
        }

        fn release(&self) {}
    }

    struct ScriptedTranscriber {
        outputs: Mutex<std::collections::VecDeque<String>>,
    }

    impl CallTranscriber for ScriptedTranscriber {
        fn transcribe_16khz_pcm<'a>(&'a self, _pcm: &'a [u8]) -> CallFuture<'a, String> {
            let next = self.outputs.lock().unwrap().pop_front().unwrap_or_default();
            Box::pin(async move { Ok(next) })
        }
    }

    struct EchoAgent(Arc<Mutex<Vec<String>>>);

    impl AgentToolInvoker for EchoAgent {
        fn invoke_agent<'a>(
            &'a self,
            _session_id: &'a str,
            _agent_id: &'a str,
            prompt: &'a str,
        ) -> BoxFuture<'a, Result<String, DaemonError>> {
            let prompt = prompt.to_owned();
            self.0.lock().unwrap().push(prompt.clone());
            Box::pin(async move { Ok(format!("Answer to: {prompt}")) })
        }
    }

    let temp = crate::test_temp_dir::TestTempDir::new("voice-step-by-step-backlog-overflow");
    let model_bytes = b"onnx";
    let config_bytes = b"{}";
    let runtime_dir = RuntimeSpec::runtime_dir(temp.path());
    std::fs::create_dir_all(&runtime_dir).unwrap();
    std::fs::write(runtime_dir.join("piper"), b"bin").unwrap();
    std::fs::write(RuntimeSpec::installed_marker_path(temp.path()), "test-sha").unwrap();
    std::fs::write(temp.path().join("en.onnx"), model_bytes).unwrap();
    std::fs::write(temp.path().join("en.onnx.json"), config_bytes).unwrap();
    let catalog = VoiceCatalog {
        runtime: Some(RuntimeSpec {
            id: "piper-test".to_owned(),
            kind: RuntimeKind::Piper,
            archive: FileSpec {
                file_name: "piper.tar.gz".to_owned(),
                url: "http://127.0.0.1/piper.tar.gz".to_owned(),
                sha256: "test-sha".to_owned(),
                size_bytes: 3,
            },
            extra_archive: None,
            executable_relpath: "piper".to_owned(),
            library_relpath: ".".to_owned(),
            data_dir_relpath: None,
        }),
        voices: vec![VoiceSpec {
            id: "en-test".to_owned(),
            language: "en".to_owned(),
            sample_rate_hz: 22_050,
            model: FileSpec {
                file_name: "en.onnx".to_owned(),
                url: "http://127.0.0.1/en.onnx".to_owned(),
                sha256: String::new(),
                size_bytes: model_bytes.len() as u64,
            },
            config: FileSpec {
                file_name: "en.onnx.json".to_owned(),
                url: "http://127.0.0.1/en.onnx.json".to_owned(),
                sha256: String::new(),
                size_bytes: config_bytes.len() as u64,
            },
        }],
    };

    let tts_started = Arc::new(Notify::new());
    let tts_release = Arc::new(Notify::new());
    let spoken = Arc::new(Mutex::new(Vec::<String>::new()));
    let voice = crate::voice::VoiceService::with_parts(
        temp.path().to_path_buf(),
        catalog,
        Arc::new(HoldFirstTts {
            hold_first: AtomicBool::new(true),
            started: Arc::clone(&tts_started),
            release: Arc::clone(&tts_release),
            spoken: Arc::clone(&spoken),
        }),
        CloudVoiceServices::default(),
    );

    let mut scripted = std::collections::VecDeque::new();
    scripted.push_back("Initial question.".to_owned());
    for i in 1..=9 {
        scripted.push_back(format!("Follow-up {i}."));
    }
    scripted.push_back("After drain.".to_owned());

    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let parts = StepByStep {
        transcriber: Arc::new(ScriptedTranscriber {
            outputs: Mutex::new(scripted),
        }),
        invoker: Arc::new(EchoAgent(Arc::clone(&asked))),
        voice,
        vault: None,
        owner_id: "owner".into(),
        session_id: "room".into(),
        agent_id: "ada".into(),
    };
    let shared = Shared::new(
        "voice-row2505-backlog",
        VoiceConversationTarget {
            session_id: "room".into(),
            agent_id: "ada".into(),
        },
        "ada".into(),
        VoiceConversationEngine::StepByStep {
            reason: "Live voice is off.".into(),
        },
    );
    let mut feed = shared.feed.subscribe();
    let (microphone, heard) = mpsc::channel(super::FRAME_BACKLOG);
    let conversation = tokio::spawn(run(parts, heard, Arc::clone(&shared)));

    // 1. Feed initial question and hold its answer inside TTS.
    for frame in frames(8_000, 600).into_iter().chain(frames(0, 800)) {
        microphone.send(frame).await.unwrap();
    }
    tokio::time::timeout(Duration::from_secs(3), tts_started.notified())
        .await
        .expect("initial answer begins speaking");

    // 2. While the initial answer is held, feed 9 distinct completed utterances.
    for _ in 0..9 {
        for frame in frames(8_000, 600).into_iter().chain(frames(0, 800)) {
            microphone.send(frame).await.unwrap();
        }
    }
    // Let the microphone loop finish processing all 9 completed utterances before releasing TTS.
    tokio::time::sleep(Duration::from_millis(100)).await;

    // 3. Release the held answer so queued utterances drain.
    tts_release.notify_one();

    let mut stop_playback_count = 0usize;
    let mut audio_count = 0usize;
    let mut voice_captions: Vec<(u64, String)> = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && audio_count < 10 {
        match tokio::time::timeout(Duration::from_millis(150), feed.recv()).await {
            Ok(Ok(VoiceConversationFeedEvent::StopPlayback)) => stop_playback_count += 1,
            Ok(Ok(VoiceConversationFeedEvent::Audio { .. })) => audio_count += 1,
            Ok(Ok(VoiceConversationFeedEvent::Caption {
                line,
                speaker: VoiceCaptionSpeaker::Voice,
                text,
            })) => voice_captions.push((line, text)),
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
            Err(_) if asked.lock().unwrap().len() >= 9 && audio_count >= 9 => break,
            _ => {}
        }
    }

    assert_eq!(
        stop_playback_count, 0,
        "backlog overflow must never interrupt active playback"
    );

    let asked_before_drain = asked.lock().unwrap().clone();
    let expected_answered: Vec<String> = std::iter::once("Initial question.".to_owned())
        .chain((1..=8).map(|i| format!("Follow-up {i}.")))
        .collect();
    assert_eq!(
        asked_before_drain, expected_answered,
        "held answer plus all 8 bounded-backlog follow-ups must be answered in order"
    );

    let refusal_captions: Vec<&(u64, String)> = voice_captions
        .iter()
        .filter(|(_, text)| !text.starts_with("Answer to:"))
        .collect();
    assert_eq!(
        refusal_captions.len(),
        1,
        "the 9th completed follow-up while answering must be explicitly refused, not silently dropped: {voice_captions:?}"
    );
    assert!(
        refusal_captions[0].1.to_lowercase().contains("not queued"),
        "refusal caption must clearly state the request was not queued: {:?}",
        refusal_captions[0]
    );
    assert_eq!(
        asked_before_drain.len() + refusal_captions.len(),
        10,
        "every one of the 10 completed utterances (1 initial + 9 follow-ups) must be answered or explicitly refused"
    );
    let spoken_before_drain = spoken.lock().unwrap().clone();
    assert_eq!(
        spoken_before_drain.len(),
        10,
        "all 9 answers plus one spoken refusal notice after drain must synthesize: {spoken_before_drain:?}"
    );
    assert!(
        spoken_before_drain
            .last()
            .is_some_and(|t| t.to_lowercase().contains("not queued")),
        "spoken refusal notice must play after queued replies drain: {spoken_before_drain:?}"
    );

    // 4. After the queue drains, a subsequent utterance must still be answered normally.
    for frame in frames(8_000, 600).into_iter().chain(frames(0, 800)) {
        microphone.send(frame).await.unwrap();
    }
    let drain_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < drain_deadline && asked.lock().unwrap().len() < 10 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    conversation.abort();
    assert_eq!(
        asked.lock().unwrap().last().map(String::as_str),
        Some("Follow-up 9."),
        "after the backlog drains, the next spoken turn must resume normal answering"
    );
}
