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
    use crate::voice::catalog::{FileSpec, RuntimeSpec, VoiceCatalog, VoiceSpec};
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
            archive: FileSpec {
                file_name: "piper.tar.gz".to_owned(),
                url: "http://127.0.0.1/piper.tar.gz".to_owned(),
                sha256: "test-sha".to_owned(),
                size_bytes: 3,
            },
            executable_relpath: "piper".to_owned(),
            library_relpath: ".".to_owned(),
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
    for frame in frames(8_000, 200).into_iter().chain(frames(0, 400)) {
        microphone.send(frame).await.unwrap();
    }
    tokio::time::timeout(Duration::from_secs(3), tts_started.notified())
        .await
        .expect("first answer begins speaking");

    // 2. While the first answer is still speaking: rubbing/knocking noise AND a real follow-up sentence.
    for frame in frames(10_000, 140).into_iter().chain(frames(0, 400)) {
        microphone.send(frame).await.unwrap();
    }
    for frame in frames(9_000, 200).into_iter().chain(frames(0, 400)) {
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

#[tokio::test]
async fn row2505_step_by_step_ninth_followup_while_answering_is_explicitly_refused_with_bounded_backlog(
) {
    use std::sync::Mutex;
    use tokio::sync::Notify;

    use crate::local::{VoiceCaptionSpeaker, VoiceConversationFeedEvent};
    use crate::voice::catalog::{FileSpec, RuntimeSpec, VoiceCatalog, VoiceSpec};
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
            archive: FileSpec {
                file_name: "piper.tar.gz".to_owned(),
                url: "http://127.0.0.1/piper.tar.gz".to_owned(),
                sha256: "test-sha".to_owned(),
                size_bytes: 3,
            },
            executable_relpath: "piper".to_owned(),
            library_relpath: ".".to_owned(),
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
            Err(_) => {
                if asked.lock().unwrap().len() >= 9 && audio_count >= 9 {
                    break;
                }
            }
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
