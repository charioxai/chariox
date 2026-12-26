// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use tokio::sync::broadcast;

use super::{pump_actions, read_aloud, Captions, Shared};
use crate::error::DaemonError;
use crate::local::{
    VoiceCaptionSpeaker, VoiceConversationEngine, VoiceConversationFeedEvent,
    VoiceConversationState, VoiceConversationTarget,
};
use crate::test_temp_dir::TestTempDir;
use crate::voice::catalog::{FileSpec, RuntimeSpec, VoiceCatalog, VoiceSpec};
use crate::voice::engine::{SynthesizedAudio, TtsEngine};
use crate::voice::remote::CloudVoiceServices;
use crate::voice::VoiceService;
use crate::voice_capabilities::duplex::DuplexAction;
use crate::voice_capabilities::DuplexMark;

fn caption(event: Option<VoiceConversationFeedEvent>) -> (u64, VoiceCaptionSpeaker, String) {
    match event {
        Some(VoiceConversationFeedEvent::Caption {
            line,
            speaker,
            text,
        }) => (line, speaker, text),
        other => panic!("expected a caption, got {other:?}"),
    }
}

#[test]
fn the_voice_line_grows_in_place_and_each_person_utterance_is_its_own_line() {
    let mut captions = Captions::default();
    use VoiceCaptionSpeaker::{Person, Voice};

    assert_eq!(
        caption(captions.add(Person, " Move the deploy to Thursday. ")),
        (0, Person, "Move the deploy to Thursday.".into())
    );
    assert_eq!(
        caption(captions.add(Voice, "On it")),
        (1, Voice, "On it".into())
    );
    assert_eq!(
        caption(captions.add(Voice, ", checking now.")),
        (1, Voice, "On it, checking now.".into())
    );
    assert_eq!(
        caption(captions.add(Person, "Thanks.")),
        (2, Person, "Thanks.".into())
    );
    assert_eq!(
        caption(captions.add(Person, "And the notes?")),
        (3, Person, "And the notes?".into())
    );
    assert_eq!(
        caption(captions.add(Voice, "Done")),
        (4, Voice, "Done".into())
    );
    captions.close_line();
    assert_eq!(
        caption(captions.add(Voice, "Anything else?")),
        (5, Voice, "Anything else?".into())
    );
}

#[tokio::test]
async fn response_finished_closes_caption_line_and_returns_speaking_to_listening() {
    let shared = Shared::new(
        "conv-response-finished",
        VoiceConversationTarget {
            session_id: "sess-1".to_owned(),
            agent_id: "agent-1".to_owned(),
        },
        "Home".to_owned(),
        VoiceConversationEngine::Live {
            provider_id: "openai".to_owned(),
            stand_in: true,
        },
    );
    let mut feed = shared.feed.subscribe();
    let (actions_tx, actions_rx) = broadcast::channel(16);
    let pump = tokio::spawn(pump_actions(
        Weak::new(),
        "conv-response-finished".to_owned(),
        actions_rx,
        shared.clone(),
    ));

    let _ = actions_tx.send(DuplexAction::PlayAudio {
        pcm: vec![0u8; 320],
        sample_rate_hz: 24_000,
    });
    let _ = actions_tx.send(DuplexAction::Transcript {
        role: "assistant".to_owned(),
        text: "First reply.".to_owned(),
    });
    let _ = actions_tx.send(DuplexAction::Mark(DuplexMark::ResponseFinished));
    let _ = actions_tx.send(DuplexAction::Transcript {
        role: "assistant".to_owned(),
        text: "Second reply.".to_owned(),
    });
    drop(actions_tx);
    pump.await.expect("pump finishes when channel closes");

    let mut events = Vec::new();
    while let Ok(event) = feed.try_recv() {
        events.push(event);
    }

    let speaking_idx = events
        .iter()
        .position(|e| {
            matches!(
                e,
                VoiceConversationFeedEvent::State {
                    state: VoiceConversationState::Speaking
                }
            )
        })
        .expect("Speaking state emitted");
    let listening_idx = events
        .iter()
        .position(|e| {
            matches!(
                e,
                VoiceConversationFeedEvent::State {
                    state: VoiceConversationState::Listening
                }
            )
        })
        .expect("Listening state emitted after ResponseFinished");
    assert!(
        listening_idx > speaking_idx,
        "Listening must follow Speaking on ResponseFinished: {events:?}"
    );

    let voice_captions: Vec<(u64, String)> = events
        .iter()
        .filter_map(|e| match e {
            VoiceConversationFeedEvent::Caption {
                line,
                speaker: VoiceCaptionSpeaker::Voice,
                text,
            } => Some((*line, text.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        voice_captions,
        vec![
            (0, "First reply.".to_owned()),
            (1, "Second reply.".to_owned()),
        ],
        "ResponseFinished must close caption line so consecutive replies do not concatenate"
    );
}

struct RecordingEngine {
    spoken: Mutex<Vec<String>>,
    delay: Duration,
}

impl TtsEngine for RecordingEngine {
    fn synthesize(
        &self,
        _dir: &Path,
        voice: &VoiceSpec,
        text: &str,
    ) -> Result<SynthesizedAudio, DaemonError> {
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        self.spoken.lock().unwrap().push(text.to_owned());
        Ok(SynthesizedAudio {
            pcm: vec![0x22u8; 320],
            sample_rate_hz: voice.sample_rate_hz,
        })
    }

    fn release(&self) {}
}

fn test_voice_service(delay: Duration) -> (TestTempDir, Arc<VoiceService>, Arc<RecordingEngine>) {
    let tmp = TestTempDir::new("read-aloud-fast-end");
    let model_bytes = b"onnx";
    let config_bytes = b"{}";
    let runtime_dir = RuntimeSpec::runtime_dir(tmp.path());
    std::fs::create_dir_all(&runtime_dir).unwrap();
    std::fs::write(runtime_dir.join("piper"), b"bin").unwrap();
    std::fs::write(RuntimeSpec::installed_marker_path(tmp.path()), "test-sha").unwrap();
    std::fs::write(tmp.path().join("en.onnx"), model_bytes).unwrap();
    std::fs::write(tmp.path().join("en.onnx.json"), config_bytes).unwrap();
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
    let engine = Arc::new(RecordingEngine {
        spoken: Mutex::new(Vec::new()),
        delay,
    });
    let service = VoiceService::with_parts(
        tmp.path().to_path_buf(),
        catalog,
        engine.clone(),
        CloudVoiceServices::default(),
    );
    (tmp, service, engine)
}

#[tokio::test]
async fn read_aloud_speaks_one_sentence_immediately_on_turn_complete_without_quiet_wait() {
    let (_tmp, voice, engine) = test_voice_service(Duration::ZERO);
    let replies = voice.replies().listen("sess-1", "agent-1");
    let shared = Shared::new(
        "read-aloud-1",
        VoiceConversationTarget {
            session_id: "sess-1".to_owned(),
            agent_id: "agent-1".to_owned(),
        },
        "Agent".to_owned(),
        VoiceConversationEngine::ReadAloud {
            service: "local".to_owned(),
        },
    );
    let mut feed = shared.feed.subscribe();
    let task = tokio::spawn(read_aloud(
        Weak::new(),
        "read-aloud-1".to_owned(),
        "owner-1".to_owned(),
        voice.clone(),
        None,
        replies,
        shared.clone(),
    ));

    let started = Instant::now();
    voice
        .replies()
        .publish("sess-1", "agent-1", Some("m1"), b"The sky is blue.", false);
    voice.replies().publish_turn_complete("sess-1", "agent-1");

    let first_audio = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            if matches!(feed.recv().await, Ok(VoiceConversationFeedEvent::Audio { .. })) {
                break started.elapsed();
            }
        }
    })
    .await
    .expect("one-sentence answer must start speaking immediately at turn complete without waiting 1.2 s");
    assert!(
        first_audio < Duration::from_millis(500),
        "expected immediate flush under 500 ms, got {first_audio:?}"
    );

    // Waiting past READ_ALOUD_QUIET must not speak the sentence a second time.
    tokio::time::sleep(Duration::from_millis(1300)).await;
    task.abort();
    assert_eq!(*engine.spoken.lock().unwrap(), vec!["The sky is blue."]);
}

#[tokio::test]
async fn read_aloud_multi_sentence_speaks_each_once_with_no_loss_or_duplicate() {
    let (_tmp, voice, engine) = test_voice_service(Duration::ZERO);
    let replies = voice.replies().listen("sess-1", "agent-1");
    let shared = Shared::new(
        "read-aloud-2",
        VoiceConversationTarget {
            session_id: "sess-1".to_owned(),
            agent_id: "agent-1".to_owned(),
        },
        "Agent".to_owned(),
        VoiceConversationEngine::ReadAloud {
            service: "local".to_owned(),
        },
    );
    let task = tokio::spawn(read_aloud(
        Weak::new(),
        "read-aloud-2".to_owned(),
        "owner-1".to_owned(),
        voice.clone(),
        None,
        replies,
        shared.clone(),
    ));

    voice.replies().publish(
        "sess-1",
        "agent-1",
        Some("m1"),
        b"First sentence. Second",
        false,
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    voice
        .replies()
        .publish("sess-1", "agent-1", Some("m1"), b" finishes now.", false);
    voice.replies().publish_turn_complete("sess-1", "agent-1");

    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        *engine.spoken.lock().unwrap(),
        vec!["First sentence.", "Second finishes now."]
    );

    // Second TurnComplete or quiet timeout must never duplicate any sentence.
    voice.replies().publish_turn_complete("sess-1", "agent-1");
    tokio::time::sleep(Duration::from_millis(1300)).await;
    task.abort();
    assert_eq!(
        *engine.spoken.lock().unwrap(),
        vec!["First sentence.", "Second finishes now."]
    );
}

#[tokio::test]
async fn read_aloud_interrupted_turn_is_not_read_to_the_end() {
    let (_tmp, voice, engine) = test_voice_service(Duration::from_millis(120));
    let replies = voice.replies().listen("sess-1", "agent-1");
    let shared = Shared::new(
        "read-aloud-3",
        VoiceConversationTarget {
            session_id: "sess-1".to_owned(),
            agent_id: "agent-1".to_owned(),
        },
        "Agent".to_owned(),
        VoiceConversationEngine::ReadAloud {
            service: "local".to_owned(),
        },
    );
    let mut feed = shared.feed.subscribe();
    let task = tokio::spawn(read_aloud(
        Weak::new(),
        "read-aloud-3".to_owned(),
        "owner-1".to_owned(),
        voice.clone(),
        None,
        replies,
        shared.clone(),
    ));

    // Three sentences burst, then person interrupts during sentence 1.
    voice.replies().publish(
        "sess-1",
        "agent-1",
        Some("m1"),
        b"First sentence. Second sentence. Third tail",
        false,
    );
    tokio::time::sleep(Duration::from_millis(30)).await;
    voice.replies().publish_turn_cancelled("sess-1", "agent-1");

    let saw_stop = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            if matches!(
                feed.recv().await,
                Ok(VoiceConversationFeedEvent::StopPlayback)
            ) {
                break true;
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(saw_stop, "interrupted turn must emit StopPlayback");

    // Even after READ_ALOUD_QUIET passes, unsaid sentences must not be read.
    tokio::time::sleep(Duration::from_millis(1350)).await;
    task.abort();
    let spoken = engine.spoken.lock().unwrap().clone();
    assert!(
        !spoken
            .iter()
            .any(|s| s.contains("Third") || s.contains("Second")),
        "interrupted answer must not read remaining sentences to the end, got {spoken:?}"
    );
}

#[tokio::test]
async fn read_aloud_tool_pause_mid_answer_continues_reading() {
    let (_tmp, voice, engine) = test_voice_service(Duration::ZERO);
    let replies = voice.replies().listen("sess-1", "agent-1");
    let shared = Shared::new(
        "read-aloud-4",
        VoiceConversationTarget {
            session_id: "sess-1".to_owned(),
            agent_id: "agent-1".to_owned(),
        },
        "Agent".to_owned(),
        VoiceConversationEngine::ReadAloud {
            service: "local".to_owned(),
        },
    );
    let task = tokio::spawn(read_aloud(
        Weak::new(),
        "read-aloud-4".to_owned(),
        "owner-1".to_owned(),
        voice.clone(),
        None,
        replies,
        shared.clone(),
    ));

    // Agent speaks before running a tool, then pauses longer than READ_ALOUD_QUIET.
    voice.replies().publish(
        "sess-1",
        "agent-1",
        Some("m1"),
        b"Checking the workspace.",
        true,
    );
    tokio::time::sleep(Duration::from_millis(1350)).await;
    assert_eq!(
        *engine.spoken.lock().unwrap(),
        vec!["Checking the workspace."]
    );

    // Tool finishes and agent appends the result to the same merge key, then completes turn.
    voice.replies().publish(
        "sess-1",
        "agent-1",
        Some("m1"),
        b"Checking the workspace. All tests passed.",
        true,
    );
    voice.replies().publish_turn_complete("sess-1", "agent-1");

    tokio::time::sleep(Duration::from_millis(250)).await;
    task.abort();
    assert_eq!(
        *engine.spoken.lock().unwrap(),
        vec!["Checking the workspace.", "All tests passed."]
    );
}

#[tokio::test]
async fn read_aloud_cloud_streams_chunks_and_prefetches_next_sentence() {
    use base64::Engine as _;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::config::{CredentialVaultBackend, UserCredentialVaultConfig};
    use crate::voice::{vault_key, VoiceProvider};

    let tmp = TestTempDir::new("read-aloud-cloud-stream");
    let vault = UserCredentialVaultConfig {
        backend: CredentialVaultBackend::CharioxEncrypted,
        service: "voice-test-read-aloud-stream".to_owned(),
        path: tmp.path().join("vault.json").display().to_string(),
        ..Default::default()
    };
    crate::secret::create_chariox_encrypted_vault_for_test(
        Path::new(&vault.path),
        "synthetic-passphrase",
    )
    .unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault.path,
        "synthetic-passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), &vault)
        .unwrap()
        .set_vault_secret(
            &vault_key("owner-1", VoiceProvider::Openai).unwrap(),
            "synthetic-cloud-tts-key",
        )
        .unwrap();

    // Local chunked HTTP/1.1 TTS server: 120 ms TTFB, then 8 x 4800 B (100 ms @ 24 kHz)
    // chunks spaced 70 ms apart (~610 ms total download per sentence), with odd-byte framing
    // on the first two writes to prove 2-byte s16le sample alignment across TCP reads.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/audio/speech", listener.local_addr().unwrap());
    let server_requests = Arc::new(AtomicUsize::new(0));
    let req_counter = server_requests.clone();
    let max_in_flight = Arc::new(AtomicUsize::new(0));
    let cur_in_flight = Arc::new(AtomicUsize::new(0));
    let max_in_flight_srv = max_in_flight.clone();
    let cur_in_flight_srv = cur_in_flight.clone();

    let _server = std::thread::spawn(move || {
        for incoming in listener.incoming().take(3) {
            let Ok(mut stream) = incoming else { break };
            let req_counter = req_counter.clone();
            let max_if = max_in_flight_srv.clone();
            let cur_if = cur_in_flight_srv.clone();
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if stream.read_exact(&mut byte).is_err() {
                        return;
                    }
                    head.push(byte[0]);
                }
                let content_len = String::from_utf8_lossy(&head)
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let mut body = vec![0u8; content_len];
                if content_len > 0 && stream.read_exact(&mut body).is_err() {
                    return;
                }
                let body_str = String::from_utf8_lossy(&body);
                let marker: u8 = if body_str.contains("First") {
                    0x11
                } else if body_str.contains("Second") {
                    0x22
                } else {
                    0x33
                };
                req_counter.fetch_add(1, Ordering::SeqCst);
                let active = cur_if.fetch_add(1, Ordering::SeqCst) + 1;
                max_if.fetch_max(active, Ordering::SeqCst);

                std::thread::sleep(Duration::from_millis(120));
                let headers = b"HTTP/1.1 200 OK\r\nContent-Type: audio/pcm\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                if stream.write_all(headers).is_err() {
                    cur_if.fetch_sub(1, Ordering::SeqCst);
                    return;
                }
                let _ = stream.flush();
                // 8 chunks totaling 38_400 B (800 ms @ 24 kHz): first two use odd byte sizes (4801 + 4799)
                let sizes = [4801usize, 4799, 4800, 4800, 4800, 4800, 4800, 4800];
                for (idx, sz) in sizes.into_iter().enumerate() {
                    let payload = vec![marker; sz];
                    let chunk_hdr = format!("{:x}\r\n", payload.len());
                    if stream.write_all(chunk_hdr.as_bytes()).is_err()
                        || stream.write_all(&payload).is_err()
                        || stream.write_all(b"\r\n").is_err()
                        || stream.flush().is_err()
                    {
                        cur_if.fetch_sub(1, Ordering::SeqCst);
                        return;
                    }
                    if idx + 1 < sizes.len() {
                        std::thread::sleep(Duration::from_millis(70));
                    }
                }
                let _ = stream.write_all(b"0\r\n\r\n");
                let _ = stream.flush();
                cur_if.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });

    let voice = VoiceService::with_parts(
        tmp.path().to_path_buf(),
        VoiceCatalog::pinned(),
        Arc::new(RecordingEngine {
            spoken: Mutex::new(Vec::new()),
            delay: Duration::ZERO,
        }),
        CloudVoiceServices::for_test(url),
    );
    voice
        .set_service("owner-1", VoiceProvider::Openai, Some(&vault))
        .unwrap();

    let replies = voice.replies().listen("sess-cloud", "agent-cloud");
    let shared = Shared::new(
        "read-aloud-cloud-1",
        VoiceConversationTarget {
            session_id: "sess-cloud".to_owned(),
            agent_id: "agent-cloud".to_owned(),
        },
        "Agent".to_owned(),
        VoiceConversationEngine::ReadAloud {
            service: "openai".to_owned(),
        },
    );
    let mut feed = shared.feed.subscribe();
    let task = tokio::spawn(read_aloud(
        Weak::new(),
        "read-aloud-cloud-1".to_owned(),
        "owner-1".to_owned(),
        voice.clone(),
        Some(vault.clone()),
        replies,
        shared.clone(),
    ));

    let started = Instant::now();
    voice.replies().publish(
        "sess-cloud",
        "agent-cloud",
        Some("m1"),
        b"First cloud sentence. Second cloud sentence. Third cloud sentence.",
        false,
    );
    voice
        .replies()
        .publish_turn_complete("sess-cloud", "agent-cloud");

    let mut first_at: [Option<Duration>; 3] = [None, None, None];
    let mut last_at: [Option<Duration>; 3] = [None, None, None];
    let mut counts = [0usize; 3];
    let mut ordered_markers = Vec::new();
    let expected_per_sentence = 38_400usize;

    let collect = tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            match feed.recv().await {
                Ok(VoiceConversationFeedEvent::Audio {
                    sample_rate_hz,
                    pcm_base64,
                    ..
                }) => {
                    assert_eq!(sample_rate_hz, 24_000);
                    let pcm = base64::engine::general_purpose::STANDARD
                        .decode(&pcm_base64)
                        .unwrap();
                    assert!(
                        pcm.len().is_multiple_of(2),
                        "emitted PCM chunk must stay 2-byte aligned, got {}",
                        pcm.len()
                    );
                    let now = started.elapsed();
                    let m = pcm[0];
                    assert!(pcm.iter().all(|&b| b == m), "chunk mixed sentence bytes");
                    let idx = match m {
                        0x11 => 0,
                        0x22 => 1,
                        0x33 => 2,
                        other => panic!("unexpected marker {other:#x}"),
                    };
                    if ordered_markers.last().copied() != Some(idx) {
                        ordered_markers.push(idx);
                    }
                    first_at[idx].get_or_insert(now);
                    last_at[idx] = Some(now);
                    counts[idx] += pcm.len();
                    if counts.iter().all(|&c| c >= expected_per_sentence) {
                        break;
                    }
                }
                Ok(VoiceConversationFeedEvent::Ended { reason }) => {
                    panic!("read_aloud ended early: {reason}");
                }
                Ok(_) => {}
                Err(e) => panic!("feed error: {e}"),
            }
        }
    })
    .await;
    task.abort();
    collect.expect("timed out waiting for all 3 cloud sentences");

    let ttfa_ms = first_at[0].unwrap().as_millis();
    let s1_done_ms = last_at[0].unwrap().as_millis();
    let gap_1_2_ms = first_at[1]
        .unwrap()
        .saturating_sub(last_at[0].unwrap())
        .as_millis();
    let gap_2_3_ms = first_at[2]
        .unwrap()
        .saturating_sub(last_at[1].unwrap())
        .as_millis();
    eprintln!(
        "ROW2479_METRICS ttfa_ms={ttfa_ms} s1_done_ms={s1_done_ms} gap_1_2_ms={gap_1_2_ms} gap_2_3_ms={gap_2_3_ms} max_in_flight={}",
        max_in_flight.load(Ordering::SeqCst)
    );

    assert_eq!(
        ordered_markers,
        vec![0, 1, 2],
        "sentences must stay strictly in order"
    );
    assert_eq!(
        counts, [expected_per_sentence; 3],
        "no bytes lost or duplicated"
    );
    // Streaming: chunk 0 must reach the feed well before the 610 ms full-sentence download finishes.
    assert!(
        ttfa_ms < 380 && ttfa_ms + 200 < s1_done_ms,
        "expected streaming TTFA before sentence completion: ttfa={ttfa_ms}ms s1_done={s1_done_ms}ms"
    );
    // N+1 prefetch: inter-sentence gap must be tiny instead of another 610 ms round-trip.
    assert!(
        gap_1_2_ms < 150 && gap_2_3_ms < 150,
        "expected prefetched inter-sentence gap < 150 ms, got gap_1_2={gap_1_2_ms}ms gap_2_3={gap_2_3_ms}ms"
    );
    assert!(
        max_in_flight.load(Ordering::SeqCst) >= 2,
        "expected sentence N+1 HTTP prefetch to overlap with sentence N"
    );
}

#[tokio::test]
async fn read_aloud_cloud_cancel_drops_active_and_prefetched_sentence_without_leak() {
    use base64::Engine as _;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::Path;

    use crate::config::{CredentialVaultBackend, UserCredentialVaultConfig};
    use crate::voice::{vault_key, VoiceProvider};

    let tmp = TestTempDir::new("read-aloud-cloud-cancel");
    let vault = UserCredentialVaultConfig {
        backend: CredentialVaultBackend::CharioxEncrypted,
        service: "voice-test-read-aloud-cancel".to_owned(),
        path: tmp.path().join("vault.json").display().to_string(),
        ..Default::default()
    };
    crate::secret::create_chariox_encrypted_vault_for_test(
        Path::new(&vault.path),
        "synthetic-passphrase",
    )
    .unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault.path,
        "synthetic-passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), &vault)
        .unwrap()
        .set_vault_secret(
            &vault_key("owner-1", VoiceProvider::Openai).unwrap(),
            "synthetic-cloud-tts-key",
        )
        .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/audio/speech", listener.local_addr().unwrap());
    let _server = std::thread::spawn(move || {
        for incoming in listener.incoming().take(3) {
            let Ok(mut stream) = incoming else { break };
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if stream.read_exact(&mut byte).is_err() {
                        return;
                    }
                    head.push(byte[0]);
                }
                let content_len = String::from_utf8_lossy(&head)
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let mut body = vec![0u8; content_len];
                if content_len > 0 && stream.read_exact(&mut body).is_err() {
                    return;
                }
                let marker: u8 = if String::from_utf8_lossy(&body).contains("First") {
                    0x11
                } else {
                    0x22
                };
                let headers = b"HTTP/1.1 200 OK\r\nContent-Type: audio/pcm\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                if stream.write_all(headers).is_err() {
                    return;
                }
                for _ in 0..10 {
                    let payload = vec![marker; 4800];
                    let hdr = format!("{:x}\r\n", payload.len());
                    if stream.write_all(hdr.as_bytes()).is_err()
                        || stream.write_all(&payload).is_err()
                        || stream.write_all(b"\r\n").is_err()
                        || stream.flush().is_err()
                    {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(80));
                }
                let _ = stream.write_all(b"0\r\n\r\n");
            });
        }
    });

    let voice = VoiceService::with_parts(
        tmp.path().to_path_buf(),
        VoiceCatalog::pinned(),
        Arc::new(RecordingEngine {
            spoken: Mutex::new(Vec::new()),
            delay: Duration::ZERO,
        }),
        CloudVoiceServices::for_test(url),
    );
    voice
        .set_service("owner-1", VoiceProvider::Openai, Some(&vault))
        .unwrap();

    let replies = voice.replies().listen("sess-cancel", "agent-cancel");
    let shared = Shared::new(
        "read-aloud-cloud-cancel",
        VoiceConversationTarget {
            session_id: "sess-cancel".to_owned(),
            agent_id: "agent-cancel".to_owned(),
        },
        "Agent".to_owned(),
        VoiceConversationEngine::ReadAloud {
            service: "openai".to_owned(),
        },
    );
    let mut feed = shared.feed.subscribe();
    let task = tokio::spawn(read_aloud(
        Weak::new(),
        "read-aloud-cloud-cancel".to_owned(),
        "owner-1".to_owned(),
        voice.clone(),
        Some(vault.clone()),
        replies,
        shared.clone(),
    ));

    voice.replies().publish(
        "sess-cancel",
        "agent-cancel",
        Some("m1"),
        b"First cloud sentence. Second cloud sentence. Third cloud sentence.",
        false,
    );

    // Wait for first audio chunk of sentence 1, then cancel immediately while sentence 2 is prefetched.
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if matches!(
                feed.recv().await,
                Ok(VoiceConversationFeedEvent::Audio { .. })
            ) {
                break;
            }
        }
    })
    .await
    .expect("first audio chunk should arrive promptly");

    voice
        .replies()
        .publish_turn_cancelled("sess-cancel", "agent-cancel");

    let mut saw_stop = false;
    let mut leaked_second = false;
    let drain_until = Instant::now() + Duration::from_millis(450);
    while Instant::now() < drain_until {
        match tokio::time::timeout(Duration::from_millis(50), feed.recv()).await {
            Ok(Ok(VoiceConversationFeedEvent::StopPlayback)) => saw_stop = true,
            Ok(Ok(VoiceConversationFeedEvent::Audio { pcm_base64, .. })) => {
                let pcm = base64::engine::general_purpose::STANDARD
                    .decode(&pcm_base64)
                    .unwrap();
                if pcm.contains(&0x22) || saw_stop {
                    leaked_second = true;
                }
            }
            Ok(Ok(VoiceConversationFeedEvent::Caption { text, .. }))
                if text.contains("Second") || text.contains("Third") =>
            {
                leaked_second = true;
            }
            _ => {}
        }
    }
    task.abort();
    assert!(saw_stop, "TurnCancelled must emit StopPlayback");
    assert!(
        !leaked_second,
        "prefetched sentence 2/3 or post-stop audio must never leak after TurnCancelled"
    );
}

#[test]
fn loopback_tts_endpoint_rejects_non_loopback_hosts() {
    use crate::voice::remote::loopback_tts_endpoint;

    assert_eq!(
        loopback_tts_endpoint(" http://127.0.0.1:18765/v1/audio/speech "),
        Some("http://127.0.0.1:18765/v1/audio/speech".to_owned())
    );
    assert_eq!(
        loopback_tts_endpoint("http://[::1]:18765/speech"),
        Some("http://[::1]:18765/speech".to_owned())
    );
    assert_eq!(
        loopback_tts_endpoint("http://localhost:18765/speech"),
        Some("http://localhost:18765/speech".to_owned())
    );
    assert_eq!(
        loopback_tts_endpoint("https://api.openai.com/v1/audio/speech"),
        None
    );
    assert_eq!(
        loopback_tts_endpoint("http://127.0.0.1@evil.example/speech"),
        None
    );
    assert_eq!(
        loopback_tts_endpoint("http://192.168.1.5:8080/speech"),
        None
    );
    assert_eq!(
        loopback_tts_endpoint("http://127.0.0.1.evil.example/speech"),
        None
    );
    assert_eq!(loopback_tts_endpoint(""), None);
}
