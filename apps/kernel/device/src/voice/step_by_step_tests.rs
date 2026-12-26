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
