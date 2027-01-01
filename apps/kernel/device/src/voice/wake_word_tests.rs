// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1409 tests for the pinned "Hey phone" wake-word loop, KWS framing, and owner-voice gate.

use super::*;
use crate::calls::agent_loop::CallFuture;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

struct ScriptedVoice {
    answers: Mutex<VecDeque<VoiceCheckDetailed>>,
    seen_lengths: Mutex<Vec<usize>>,
}

impl ScriptedVoice {
    fn new(answers: impl IntoIterator<Item = VoiceMatch>) -> Arc<Self> {
        Self::with_detailed(answers.into_iter().map(|verdict| VoiceCheckDetailed {
            verdict,
            metrics: None,
        }))
    }

    fn with_detailed(answers: impl IntoIterator<Item = VoiceCheckDetailed>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.into_iter().collect()),
            seen_lengths: Mutex::new(Vec::new()),
        })
    }

    fn seen_lengths(&self) -> Vec<usize> {
        self.seen_lengths.lock().unwrap().clone()
    }
}

impl CallerVoiceCheck for ScriptedVoice {
    fn compare(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
        let fut = self.compare_detailed(speech);
        Box::pin(async move { Ok(fut.await?.verdict) })
    }

    fn compare_detailed(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceCheckDetailed> {
        self.seen_lengths.lock().unwrap().push(speech.len());
        let answer = self
            .answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(VoiceCheckDetailed {
                verdict: VoiceMatch::AnotherVoice,
                metrics: None,
            });
        Box::pin(async move { Ok(answer) })
    }
}

struct DuplexKwsPipe {
    stdin: Option<DuplexStream>,
    stdout: DuplexStream,
    stdin_closed: Arc<AtomicBool>,
}

impl KwsPipe for DuplexKwsPipe {
    fn stdin_writer(&mut self) -> Option<&mut (dyn AsyncWrite + Send + Unpin)> {
        self.stdin
            .as_mut()
            .map(|writer| writer as &mut (dyn AsyncWrite + Send + Unpin))
    }

    fn stdout_reader(&mut self) -> &mut (dyn AsyncRead + Send + Unpin) {
        &mut self.stdout
    }

    fn split(
        &mut self,
    ) -> (
        Option<&mut (dyn AsyncWrite + Send + Unpin)>,
        &mut (dyn AsyncRead + Send + Unpin),
    ) {
        let stdin = self
            .stdin
            .as_mut()
            .map(|writer| writer as &mut (dyn AsyncWrite + Send + Unpin));
        (stdin, &mut self.stdout)
    }

    fn close_stdin(&mut self) {
        self.stdin = None;
        self.stdin_closed.store(true, Ordering::SeqCst);
    }
}

impl Drop for DuplexKwsPipe {
    fn drop(&mut self) {
        self.close_stdin();
    }
}

struct ScriptedSourceMonitor {
    default_source: Mutex<Option<String>>,
    present_sources: Mutex<std::collections::HashSet<String>>,
    opened_targets: Mutex<Vec<String>>,
    recorders: Mutex<VecDeque<Box<dyn AsyncRead + Send + Unpin>>>,
    default_source_calls: AtomicUsize,
    source_status_calls: AtomicUsize,
}

impl ScriptedSourceMonitor {
    fn new(default: &str, present: &[&str]) -> Self {
        Self {
            default_source: Mutex::new(Some(default.to_owned())),
            present_sources: Mutex::new(present.iter().map(|s| (*s).to_owned()).collect()),
            opened_targets: Mutex::new(Vec::new()),
            recorders: Mutex::new(VecDeque::new()),
            default_source_calls: AtomicUsize::new(0),
            source_status_calls: AtomicUsize::new(0),
        }
    }

    fn push_recorder(&self, stream: impl AsyncRead + Send + Unpin + 'static) {
        self.recorders.lock().unwrap().push_back(Box::new(stream));
    }

    fn opened_targets(&self) -> Vec<String> {
        self.opened_targets.lock().unwrap().clone()
    }

    fn set_sources(&self, default: Option<&str>, present: &[&str]) {
        *self.default_source.lock().unwrap() = default.map(str::to_owned);
        *self.present_sources.lock().unwrap() = present.iter().map(|s| (*s).to_owned()).collect();
    }

    fn default_source_calls(&self) -> usize {
        self.default_source_calls.load(Ordering::SeqCst)
    }

    fn source_status_calls(&self) -> usize {
        self.source_status_calls.load(Ordering::SeqCst)
    }
}

impl WakeSourceMonitor for ScriptedSourceMonitor {
    fn default_source(&self) -> BoxFuture<'_, Option<String>> {
        self.default_source_calls.fetch_add(1, Ordering::SeqCst);
        let value = self.default_source.lock().unwrap().clone();
        Box::pin(async move { value })
    }

    fn source_status<'a>(&'a self, node_name: &'a str) -> BoxFuture<'a, WakeSourceStatus> {
        self.source_status_calls.fetch_add(1, Ordering::SeqCst);
        let present = self.present_sources.lock().unwrap().contains(node_name);
        let is_default =
            present && self.default_source.lock().unwrap().as_deref() == Some(node_name);
        Box::pin(async move {
            WakeSourceStatus {
                present,
                is_default,
            }
        })
    }

    fn open_pinned_recorder(
        &self,
        target_node_name: &str,
    ) -> std::io::Result<Box<dyn AsyncRead + Send + Unpin>> {
        self.opened_targets
            .lock()
            .unwrap()
            .push(target_node_name.to_owned());
        self.recorders
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no test recorder"))
    }
}

struct ScriptedWorkerFactory {
    pipes: Mutex<VecDeque<Box<dyn KwsPipe>>>,
    starts: AtomicUsize,
}

impl ScriptedWorkerFactory {
    fn new() -> Self {
        Self {
            pipes: Mutex::new(VecDeque::new()),
            starts: AtomicUsize::new(0),
        }
    }

    fn push_pipe(&self, pipe: impl KwsPipe + 'static) {
        self.pipes.lock().unwrap().push_back(Box::new(pipe));
    }
}

impl KwsWorkerFactory for ScriptedWorkerFactory {
    fn start(&self) -> BoxFuture<'_, std::io::Result<Box<dyn KwsPipe>>> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        let next = self
            .pipes
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| std::io::Error::other("no test worker pipe"));
        Box::pin(async move { next })
    }
}

fn fast_timings() -> WakeTimings {
    WakeTimings {
        ready_timeout: Duration::from_secs(2),
        source_check_interval: Duration::from_millis(25),
        source_retry_interval: Duration::from_millis(25),
        extra_voice_bytes: 1_280,
        extra_voice_timeout: Duration::from_millis(500),
        ..WakeTimings::default()
    }
}

fn voice_tone_pcm(bytes: usize, freq_hz: f32, amp: f32) -> Vec<u8> {
    let samples = bytes / 2;
    let mut out = Vec::with_capacity(samples * 2);
    for i in 0..samples {
        let phase = 2.0 * std::f32::consts::PI * freq_hz * (i as f32) / (SAMPLE_RATE as f32);
        let sample = (phase.sin() * amp).round().clamp(-32767.0, 32767.0) as i16;
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

fn make_heard_frame_with_meta_at(
    end_offset: u64,
    variant_id: u16,
    token_count: u16,
    word_ms: u32,
    pcm: &[u8],
) -> Vec<u8> {
    let mut frame = Vec::with_capacity(HEARD_HEADER_BYTES + pcm.len());
    frame.extend_from_slice(&HEARD_FRAME);
    frame.extend_from_slice(&end_offset.to_le_bytes());
    frame.extend_from_slice(&variant_id.to_le_bytes());
    frame.extend_from_slice(&token_count.to_le_bytes());
    frame.extend_from_slice(&word_ms.to_le_bytes());
    frame.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    frame.extend_from_slice(pcm);
    frame
}

fn make_heard_frame_with_meta(
    variant_id: u16,
    token_count: u16,
    word_ms: u32,
    pcm: &[u8],
) -> Vec<u8> {
    make_heard_frame_with_meta_at(pcm.len() as u64, variant_id, token_count, word_ms, pcm)
}

fn make_heard_frame(pcm: &[u8]) -> Vec<u8> {
    make_heard_frame_with_meta(1, 5, 420, pcm)
}

#[tokio::test]
async fn row_1409_kws_framing_accepts_ready_and_heard_and_rejects_oversized() {
    let (mut writer, mut reader) = tokio::io::duplex(256);
    writer.write_all(&READY_FRAME).await.unwrap();
    read_ready_frame(&mut reader).await.unwrap();

    let payload = vec![0x11, 0x22, 0x33, 0x44];
    writer
        .write_all(&make_heard_frame_with_meta_at(56_960, 4, 5, 380, &payload))
        .await
        .unwrap();
    assert_eq!(
        read_heard_frame(&mut reader).await.unwrap(),
        Some(HeardTrigger {
            end_offset: 56_960,
            variant_id: 4,
            token_count: 5,
            word_ms: 380,
            pcm: payload,
        })
    );

    // Reject oversized frame (> MAX_TRIGGER_PCM_BYTES).
    let mut bad = Vec::new();
    bad.extend_from_slice(&HEARD_FRAME);
    bad.extend_from_slice(&0u64.to_le_bytes());
    bad.extend_from_slice(&1u16.to_le_bytes());
    bad.extend_from_slice(&5u16.to_le_bytes());
    bad.extend_from_slice(&400u32.to_le_bytes());
    bad.extend_from_slice(&((MAX_TRIGGER_PCM_BYTES as u32) + 2).to_le_bytes());
    writer.write_all(&bad).await.unwrap();
    let err = read_heard_frame(&mut reader).await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

#[tokio::test]
async fn row_1409_pinned_mic_disappearing_never_falls_back_to_builtin_mic() {
    // Regression test for orch21 Decision (3): when the bound virtual mic disappears and the
    // real builtin mic becomes PipeWire's default, the wake loop MUST stop, close the worker,
    // surface the pause reason, NEVER open builtin-mic, and resume ONLY when virtual-mic returns.
    let monitor = Arc::new(ScriptedSourceMonitor::new(
        "virtual-mic",
        &["virtual-mic", "builtin-mic"],
    ));
    let factory = Arc::new(ScriptedWorkerFactory::new());
    let voice = ScriptedVoice::new([VoiceMatch::Fits]);

    // First session on virtual-mic: ends when virtual-mic disappears.
    let (mut rec1_tx, rec1_rx) = tokio::io::duplex(4096);
    monitor.push_recorder(rec1_rx);
    let (w1_in_tx, mut w1_in_rx) = tokio::io::duplex(4096);
    let (mut w1_out_tx, w1_out_rx) = tokio::io::duplex(4096);
    let w1_closed = Arc::new(AtomicBool::new(false));
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w1_in_tx),
        stdout: w1_out_rx,
        stdin_closed: Arc::clone(&w1_closed),
    });

    // Second session once virtual-mic comes back: triggers wake word + owner voice.
    let (mut rec2_tx, rec2_rx) = tokio::io::duplex(4096);
    monitor.push_recorder(rec2_rx);
    let (w2_in_tx, _w2_in_rx) = tokio::io::duplex(4096);
    let (mut w2_out_tx, w2_out_rx) = tokio::io::duplex(4096);
    let w2_closed = Arc::new(AtomicBool::new(false));
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w2_in_tx),
        stdout: w2_out_rx,
        stdin_closed: Arc::clone(&w2_closed),
    });

    let statuses: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let statuses_clone = Arc::clone(&statuses);
    let monitor_task = Arc::clone(&monitor);
    let factory_task = Arc::clone(&factory);
    let voice_task: Arc<dyn CallerVoiceCheck> = voice.clone();

    let wake_task = tokio::spawn(async move {
        let mut pinned = None;
        wait_for_wake(
            &mut pinned,
            monitor_task.as_ref(),
            factory_task.as_ref(),
            voice_task,
            fast_timings(),
            || true,
            move |status| {
                statuses_clone.lock().unwrap().push(status);
            },
        )
        .await
    });

    // Worker 1 becomes ready and receives audio from virtual-mic.
    w1_out_tx.write_all(&READY_FRAME).await.unwrap();
    rec1_tx.write_all(&[1u8; VAD_FRAME_BYTES]).await.unwrap();
    let mut got = [0u8; VAD_FRAME_BYTES];
    w1_in_rx.read_exact(&mut got).await.unwrap();

    // Virtual mic disappears; PipeWire switches default to builtin-mic!
    monitor.set_sources(Some("builtin-mic"), &["builtin-mic"]);
    drop(rec1_tx);

    // Wait until worker 1 stdin closes and pause status is reported.
    tokio::time::timeout(Duration::from_secs(2), async {
        while !w1_closed.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("worker 1 must stop when pinned mic disappears");

    // Let several retry ticks pass while ONLY builtin-mic is available.
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        monitor.opened_targets(),
        vec!["virtual-mic".to_owned()],
        "must NEVER fall back to builtin-mic"
    );
    assert!(
        statuses
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.as_deref() == Some(WakePauseReason::PinnedMicrophoneLost.message())),
        "pause reason must be surfaced when pinned mic is lost"
    );

    // Now virtual-mic returns (even if builtin-mic is still default): resume ONLY on virtual-mic!
    monitor.set_sources(Some("builtin-mic"), &["virtual-mic", "builtin-mic"]);
    w2_out_tx.write_all(&READY_FRAME).await.unwrap();
    let trigger_pcm = vec![7u8; 640];
    w2_out_tx
        .write_all(&make_heard_frame(&trigger_pcm))
        .await
        .unwrap();
    rec2_tx.write_all(&[9u8; 320]).await.unwrap();

    let outcome = tokio::time::timeout(Duration::from_secs(2), wake_task)
        .await
        .expect("wake should complete after virtual-mic returns")
        .unwrap();
    assert!(matches!(
        outcome,
        WakeOutcome::Woke {
            used_follow_up: false,
            ..
        }
    ));
    assert!(w2_closed.load(Ordering::SeqCst), "worker 2 closed on wake");
    assert_eq!(
        monitor.opened_targets(),
        vec!["virtual-mic".to_owned(), "virtual-mic".to_owned()],
        "resumed strictly on pinned virtual-mic, never builtin-mic"
    );
}

#[tokio::test]
async fn row_1409_impostor_rejected_and_not_sure_verifies_follow_up_in_memory_preserving_preroll() {
    // 1. Impostor voice (`AnotherVoice`) is rejected immediately with zero pre-roll.
    let impostor = ScriptedVoice::new([VoiceMatch::AnotherVoice]);
    let (_tx1, mut rx1) = tokio::io::duplex(2048);
    let voice_ref: Arc<dyn CallerVoiceCheck> = impostor.clone();
    let outcome = verify_wake_owner_voice(
        vec![1u8; 640],
        Zeroizing::new(Vec::new()),
        &mut rx1,
        &voice_ref,
        None,
        1_280,
        Duration::from_millis(200),
        Duration::from_secs(2),
    )
    .await;
    assert!(matches!(outcome, VoiceGateOutcome::Rejected { .. }));
    assert_eq!(impostor.seen_lengths(), vec![640]);

    // 2. Short wake word (`NotSure`) gathers active voice-band follow-up speech strictly in memory,
    // passes on combined `[trigger, follow_up]`, and hands `follow_up` back as pre-roll ahead of live audio!
    let owner = ScriptedVoice::new([VoiceMatch::NotSure, VoiceMatch::Fits]);
    let (mut tx2, mut rx2) = tokio::io::duplex(4096);
    let follow_up_bytes = voice_tone_pcm(1_280, 700.0, 6_000.0);
    let live_tail_bytes = voice_tone_pcm(320, 440.0, 5_000.0);
    tx2.write_all(&follow_up_bytes).await.unwrap();
    tx2.write_all(&live_tail_bytes).await.unwrap();
    drop(tx2);

    let owner_ref: Arc<dyn CallerVoiceCheck> = owner.clone();
    let outcome = verify_wake_owner_voice(
        vec![0x10u8; 640],
        Zeroizing::new(Vec::new()),
        &mut rx2,
        &owner_ref,
        None,
        1_280,
        Duration::from_millis(500),
        Duration::from_secs(2),
    )
    .await;
    let VoiceGateOutcome::Accepted {
        trigger_pcm,
        pre_roll,
        used_follow_up,
        ..
    } = outcome
    else {
        panic!("expected Accepted after follow-up check");
    };
    assert!(used_follow_up);
    assert_eq!(trigger_pcm, vec![0x10u8; 640]);
    assert_eq!(pre_roll, follow_up_bytes);
    assert_eq!(owner.seen_lengths(), vec![640, 640 + 1_280]);

    // PreRollAudio delivers follow-up first, then live tail with zero words dropped.
    let mut combined_stream = PreRollAudio::new(pre_roll, rx2);
    let mut read_all = Vec::new();
    combined_stream.read_to_end(&mut read_all).await.unwrap();
    assert_eq!(&read_all[..1_280], &follow_up_bytes[..]);
    assert_eq!(&read_all[1_280..], &live_tail_bytes[..]);
}

#[tokio::test(start_paused = true)]
async fn row_1409_whole_sentence_check_prefixes_wake_audio_and_refuses_visibly() {
    use crate::calls::agent_loop::CallFuture;
    use crate::calls::CallTranscriber;
    use crate::local::LockTalkState;
    use crate::voice::press_to_talk::listen;

    struct RecordingTranscriber(Mutex<Vec<usize>>);
    impl CallTranscriber for RecordingTranscriber {
        fn early_decode(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            self.0.lock().unwrap().push(sound.len());
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(80)).await;
                Ok("what time is it".to_owned())
            })
        }
    }

    struct DelayedVoice {
        result: VoiceMatch,
        delay: Duration,
        seen: Mutex<Vec<Vec<u8>>>,
    }
    impl CallerVoiceCheck for DelayedVoice {
        fn compare(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
            self.seen.lock().unwrap().push(speech);
            let (result, delay) = (self.result, self.delay);
            Box::pin(async move {
                tokio::time::sleep(delay).await;
                Ok(result)
            })
        }
    }

    fn spoken_stream(voice_ms: u64, silence_ms: u64) -> tokio::io::DuplexStream {
        let (mut tx, rx) = tokio::io::duplex(VAD_FRAME_BYTES);
        tokio::spawn(async move {
            for (level, ms) in [(4_000i16, voice_ms), (12i16, silence_ms)] {
                for _ in 0..(ms / 20) {
                    let frame: Vec<u8> = (0..VAD_FRAME_BYTES / 2)
                        .flat_map(|i| (if i % 2 == 0 { level } else { -level }).to_le_bytes())
                        .collect();
                    if tx.write_all(&frame).await.is_err() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
            std::future::pending::<()>().await;
        });
        rx
    }

    let wake_trigger = vec![0x33u8; BYTES_PER_SECOND]; // 1.0 s wake-word PCM

    // 1. Owner passes whole-sentence check: PrefixedVoiceCheck sees trigger + request while STT sees only request.
    let stt = Arc::new(RecordingTranscriber(Mutex::new(Vec::new())));
    let inner_ok = Arc::new(DelayedVoice {
        result: VoiceMatch::Fits,
        delay: Duration::from_millis(50),
        seen: Mutex::new(Vec::new()),
    });
    let prefixed_ok: Arc<dyn CallerVoiceCheck> = Arc::new(PrefixedVoiceCheck::new(
        wake_trigger.clone(),
        inner_ok.clone(),
    ));
    let stream = PreRollAudio::new(Vec::new(), spoken_stream(2_000, 3_000));
    let heard = listen(stream, stt.clone(), Some(prefixed_ok), |_| {}).await;
    assert_eq!(heard.state, LockTalkState::Heard);
    assert_eq!(heard.words, "what time is it");
    let stt_len = *stt.0.lock().unwrap().last().unwrap();
    let voice_seen = inner_ok.seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(&voice_seen[..wake_trigger.len()], &wake_trigger[..]);
    assert!(
        voice_seen.len() >= wake_trigger.len() + 2 * BYTES_PER_SECOND,
        "whole-sentence voice check must include wake trigger + full 2 s spoken request (got {}, stt={stt_len})",
        voice_seen.len()
    );
    assert!(
        stt_len >= 2 * BYTES_PER_SECOND,
        "STT must receive the spoken request without wake trigger (got {stt_len})"
    );

    // 2. Wake gate passed, but whole-sentence MICROPHONE check refuses (AnotherVoice or NotSure):
    // must return LockTalkState::AnotherVoice with empty words (never Heard, never silent NothingHeard).
    for rejected in [VoiceMatch::AnotherVoice, VoiceMatch::NotSure] {
        let inner_bad = Arc::new(DelayedVoice {
            result: rejected,
            delay: Duration::from_millis(50),
            seen: Mutex::new(Vec::new()),
        });
        let prefixed_bad: Arc<dyn CallerVoiceCheck> =
            Arc::new(PrefixedVoiceCheck::new(wake_trigger.clone(), inner_bad));
        let stream = PreRollAudio::new(Vec::new(), spoken_stream(2_000, 3_000));
        let refused = listen(
            stream,
            Arc::new(RecordingTranscriber(Mutex::new(Vec::new()))),
            Some(prefixed_bad),
            |_| {},
        )
        .await;
        assert_eq!(
            refused.state,
            LockTalkState::AnotherVoice,
            "whole-sentence rejection ({rejected:?}) must surface AnotherVoice instead of ending silently"
        );
        assert!(refused.words.is_empty(), "refused words must never be sent");
    }

    assert_eq!(
        refused_voice_spoken_for_language("en"),
        "That did not sound like you. Try again, or unlock."
    );
    assert!(refused_voice_spoken_for_language("es").contains("voz"));
}

#[tokio::test(start_paused = true)]
async fn row_1409_whole_sentence_check_adds_no_noticeable_delay_while_stt_runs() {
    use crate::calls::agent_loop::CallFuture;
    use crate::calls::CallTranscriber;
    use crate::local::LockTalkState;
    use crate::voice::press_to_talk::listen;

    struct SlowStt(Duration);
    impl CallTranscriber for SlowStt {
        fn early_decode(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, _sound: &'a [u8]) -> CallFuture<'a, String> {
            let delay = self.0;
            Box::pin(async move {
                tokio::time::sleep(delay).await;
                Ok("read my latest email".to_owned())
            })
        }
    }

    struct TimedVoice(Duration);
    impl CallerVoiceCheck for TimedVoice {
        fn compare(&self, _speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
            let delay = self.0;
            Box::pin(async move {
                tokio::time::sleep(delay).await;
                Ok(VoiceMatch::Fits)
            })
        }
    }

    fn spoken_stream() -> tokio::io::DuplexStream {
        let (mut tx, rx) = tokio::io::duplex(VAD_FRAME_BYTES);
        tokio::spawn(async move {
            for (level, ms) in [(4_000i16, 2_500u64), (12i16, 3_000u64)] {
                for _ in 0..(ms / 20) {
                    let frame: Vec<u8> = (0..VAD_FRAME_BYTES / 2)
                        .flat_map(|i| (if i % 2 == 0 { level } else { -level }).to_le_bytes())
                        .collect();
                    if tx.write_all(&frame).await.is_err() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
            std::future::pending::<()>().await;
        });
        rx
    }

    // STT takes 300 ms; CAM++ whole-sentence check takes 250 ms and runs in parallel via tokio::join!.
    let t0 = tokio::time::Instant::now();
    let without = listen(
        PreRollAudio::new(Vec::new(), spoken_stream()),
        Arc::new(SlowStt(Duration::from_millis(300))),
        None,
        |_| {},
    )
    .await;
    let elapsed_without = t0.elapsed();
    assert_eq!(without.state, LockTalkState::Heard);

    let t1 = tokio::time::Instant::now();
    let voice: Arc<dyn CallerVoiceCheck> = Arc::new(PrefixedVoiceCheck::new(
        vec![0x11u8; BYTES_PER_SECOND],
        Arc::new(TimedVoice(Duration::from_millis(250))),
    ));
    let with_check = listen(
        PreRollAudio::new(Vec::new(), spoken_stream()),
        Arc::new(SlowStt(Duration::from_millis(300))),
        Some(voice),
        |_| {},
    )
    .await;
    let elapsed_with = t1.elapsed();
    assert_eq!(with_check.state, LockTalkState::Heard);

    let added = elapsed_with.saturating_sub(elapsed_without);
    assert!(
        added <= Duration::from_millis(20),
        "whole-sentence check must run in parallel with STT without adding noticeable delay (without={elapsed_without:?}, with={elapsed_with:?}, added={added:?})"
    );
}

#[test]
fn row_1409_mid_download_cut_leaves_nothing_half_installed_and_recovers_on_retry() {
    use crate::test_support::TestTempDir;
    use crate::voice::catalog::FileSpec;
    use crate::voice::download::download_file;
    use sha2::{Digest, Sha256};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    let payload = vec![0x5Au8; 64 * 1024];
    let sha = format!("{:x}", Sha256::digest(&payload));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_srv = Arc::clone(&attempts);
    let payload_srv = payload.clone();

    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req = [0u8; 1024];
            let _ = stream.read(&mut req);
            let n = attempts_srv.fetch_add(1, Ordering::SeqCst);
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload_srv.len()
            );
            let _ = stream.write_all(header.as_bytes());
            if n == 0 {
                // Simulate network cut halfway through the download.
                let _ = stream.write_all(&payload_srv[..payload_srv.len() / 2]);
            } else {
                let _ = stream.write_all(&payload_srv);
            }
            let _ = stream.flush();
        }
    });

    let dir = TestTempDir::new("chariox-row1409-dl-cut");
    let dest = dir.path().join("model.onnx");
    let spec = FileSpec {
        file_name: "model.onnx".into(),
        url: format!("http://{addr}/model.onnx"),
        sha256: sha,
        size_bytes: payload.len() as u64,
    };

    // 1. Mid-download cut fails cleanly and leaves no destination file half-installed
    //    (keeping only the resumable `.part` file until retry completes and verifies SHA-256).
    let progress1 = AtomicU64::new(0);
    let err = download_file(&spec, &dest, &progress1, 0).unwrap_err();
    assert!(!err.is_empty());
    assert!(
        !dest.exists(),
        "cut download must not leave destination file"
    );

    // 2. Retry downloads full payload, verifies SHA-256, removes `.part`, and reports 100% progress.
    let progress2 = AtomicU64::new(0);
    download_file(&spec, &dest, &progress2, 0).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), payload);
    assert!(
        !spec.partial_path(dir.path()).exists(),
        "completed download must remove .part file"
    );
    assert_eq!(progress2.load(Ordering::Relaxed), payload.len() as u64);

    server.join().unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn row_1409_partial_heard_frame_survives_select_cancellation_by_recorder() {
    // Regression test for P1 review finding #2: `HRD0` + length + PCM arriving in partial chunks
    // while `recorder.read` wins `tokio::select!` in between MUST stay intact in HeardFrameBuffer
    // and never desynchronize into "unexpected wake-word trigger header".
    let monitor = Arc::new(ScriptedSourceMonitor::new("virtual-mic", &["virtual-mic"]));
    let factory = Arc::new(ScriptedWorkerFactory::new());
    let voice = ScriptedVoice::new([VoiceMatch::Fits]);

    let (mut rec_tx, rec_rx) = tokio::io::duplex(8192);
    monitor.push_recorder(rec_rx);
    let (w_in_tx, mut w_in_rx) = tokio::io::duplex(8192);
    let (mut w_out_tx, w_out_rx) = tokio::io::duplex(8192);
    let w_closed = Arc::new(AtomicBool::new(false));
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w_in_tx),
        stdout: w_out_rx,
        stdin_closed: Arc::clone(&w_closed),
    });

    let monitor_task = Arc::clone(&monitor);
    let factory_task = Arc::clone(&factory);
    let voice_task: Arc<dyn CallerVoiceCheck> = voice.clone();

    let wake_task = tokio::spawn(async move {
        let mut pinned = None;
        wait_for_wake(
            &mut pinned,
            monitor_task.as_ref(),
            factory_task.as_ref(),
            voice_task,
            fast_timings(),
            || true,
            |_| {},
        )
        .await
    });

    // Drain worker stdin so audio writes never backpressure while fragmenting stdout.
    let drain_stdin = tokio::spawn(async move {
        let mut sink = [0u8; 2048];
        while matches!(w_in_rx.read(&mut sink).await, Ok(n) if n > 0) {}
    });

    w_out_tx.write_all(&READY_FRAME).await.unwrap();

    // Build a realistic 16 KB trigger frame and split it across many small writes interleaved
    // with continuous recorder audio frames winning `tokio::select!`.
    let trigger_pcm: Vec<u8> = (0..16_000u32).map(|i| (i % 251) as u8).collect();
    let frame = make_heard_frame(&trigger_pcm);
    let splits = [2usize, 2, 3, 1, 17, 513, 4096, 4096, frame.len()];
    let mut offset = 0usize;
    for chunk_size in splits {
        if offset >= frame.len() {
            break;
        }
        let end = (offset + chunk_size).min(frame.len());
        w_out_tx.write_all(&frame[offset..end]).await.unwrap();
        offset = end;
        // Pump several audio frames so `recorder.read` wins `select!` mid-HRD0-frame.
        for _ in 0..3 {
            let _ = rec_tx.write_all(&[0x5Au8; VAD_FRAME_BYTES]).await;
            tokio::task::yield_now().await;
        }
    }

    let outcome = tokio::time::timeout(Duration::from_secs(3), wake_task)
        .await
        .expect("wake_task must complete cleanly despite fragmented HRD0 frame")
        .unwrap();
    drain_stdin.abort();

    assert!(matches!(
        outcome,
        WakeOutcome::Woke {
            used_follow_up: false,
            ..
        }
    ));
    assert_eq!(
        voice.seen_lengths(),
        vec![trigger_pcm.len()],
        "voice verifier must receive the exact full trigger PCM without lost bytes"
    );
    assert_eq!(
        factory.starts.load(Ordering::SeqCst),
        1,
        "worker must NOT restart due to framing desync"
    );
}

#[test]
fn row_1409_cumulative_progress_and_concurrent_download_serialization() {
    use crate::test_support::TestTempDir;
    use crate::voice::catalog::FileSpec;
    use crate::voice::download::download_file;
    use sha2::{Digest, Sha256};
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicU64;

    let f1: Vec<u8> = (0..12_288u32).map(|i| (i % 199) as u8).collect();
    let f2: Vec<u8> = (0..20_480u32).map(|i| ((i * 3) % 211) as u8).collect();
    let shared: Vec<u8> = (0..16_384u32).map(|i| ((i * 7) % 223) as u8).collect();
    let sha = |bytes: &[u8]| -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    let (sha1, sha2, sha_shared) = (sha(&f1), sha(&f2), sha(&shared));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let shared_hits = Arc::new(AtomicUsize::new(0));
    let shared_hits_srv = Arc::clone(&shared_hits);
    let (f1_srv, f2_srv, shared_srv) = (f1.clone(), f2.clone(), shared.clone());

    let server = std::thread::spawn(move || {
        // Expect 1 hit for f1, 1 hit for f2, and 1 hit for shared (4 concurrent callers serialize).
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req = [0u8; 1024];
            let n = stream.read(&mut req).unwrap_or(0);
            let req_str = String::from_utf8_lossy(&req[..n]);
            let body: &[u8] = if req_str.contains("/f1.onnx") {
                &f1_srv
            } else if req_str.contains("/f2.onnx") {
                &f2_srv
            } else {
                shared_hits_srv.fetch_add(1, Ordering::SeqCst);
                &shared_srv
            };
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let mid = body.len() / 2;
            let _ = stream.write_all(&body[..mid]);
            let _ = stream.flush();
            std::thread::sleep(Duration::from_millis(40));
            let _ = stream.write_all(&body[mid..]);
            let _ = stream.flush();
        }
    });

    let dir = TestTempDir::new("chariox-row1409-progress-and-race");
    let spec1 = FileSpec {
        file_name: "f1.onnx".into(),
        url: format!("http://{addr}/f1.onnx"),
        sha256: sha1,
        size_bytes: f1.len() as u64,
    };
    let spec2 = FileSpec {
        file_name: "f2.onnx".into(),
        url: format!("http://{addr}/f2.onnx"),
        sha256: sha2,
        size_bytes: f2.len() as u64,
    };
    let progress = Arc::new(AtomicU64::new(0));
    download_file(&spec1, &dir.path().join("f1.onnx"), &progress, 0).unwrap();
    let after_f1 = progress.load(Ordering::Relaxed);
    assert_eq!(after_f1, f1.len() as u64);

    // Sample progress while f2 downloads: must never reset below after_f1.
    let progress_watch = Arc::clone(&progress);
    let dropped_below = Arc::new(AtomicBool::new(false));
    let dropped_watch = Arc::clone(&dropped_below);
    let stop_watch = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop_watch);
    let watcher = std::thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            if progress_watch.load(Ordering::Relaxed) < after_f1 {
                dropped_watch.store(true, Ordering::SeqCst);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    download_file(&spec2, &dir.path().join("f2.onnx"), &progress, after_f1).unwrap();
    stop_watch.store(true, Ordering::Relaxed);
    watcher.join().unwrap();
    assert!(
        !dropped_below.load(Ordering::SeqCst),
        "cumulative progress must never reset to 0 on subsequent files"
    );
    assert_eq!(
        progress.load(Ordering::Relaxed),
        (f1.len() + f2.len()) as u64,
        "cumulative progress must reach 100% across all files"
    );

    // 4 concurrent callers downloading the exact same destination file serialize on the per-path
    // lock: no `.part` race, all 4 succeed, and the server is hit only once.
    let shared_spec = Arc::new(FileSpec {
        file_name: "shared.onnx".into(),
        url: format!("http://{addr}/shared.onnx"),
        sha256: sha_shared,
        size_bytes: shared.len() as u64,
    });
    let shared_dest = dir.path().join("shared.onnx");
    let barrier = Arc::new(std::sync::Barrier::new(4));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let spec = Arc::clone(&shared_spec);
        let dest = shared_dest.clone();
        let b = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            let local_progress = AtomicU64::new(0);
            b.wait();
            download_file(&spec, &dest, &local_progress, 0)?;
            Ok::<u64, String>(local_progress.load(Ordering::Relaxed))
        }));
    }
    for handle in handles {
        let seen = handle
            .join()
            .unwrap()
            .expect("concurrent download succeeds");
        assert_eq!(seen, shared.len() as u64);
    }
    server.join().unwrap();
    assert_eq!(std::fs::read(&shared_dest).unwrap(), shared);
    assert!(!shared_spec.partial_path(dir.path()).exists());
    assert_eq!(
        shared_hits.load(Ordering::SeqCst),
        1,
        "concurrent callers must serialize and reuse the verified file instead of racing on .part"
    );
}

#[tokio::test]
async fn row_2593_wait_for_wake_logs_numeric_scores_for_rejected_and_accepted_wakes() {
    let capture = crate::logging::capture::start();
    let monitor = Arc::new(ScriptedSourceMonitor::new("virtual-mic", &["virtual-mic"]));
    let factory = Arc::new(ScriptedWorkerFactory::new());
    let voice = ScriptedVoice::with_detailed([
        VoiceCheckDetailed {
            verdict: VoiceMatch::AnotherVoice,
            metrics: Some(VoiceCheckMetrics {
                cosine: Some(0.1123),
                score: Some(-0.43),
                fits_from: 2.8,
                another_below: 1.0,
                spoken_ms: 820,
            }),
        },
        VoiceCheckDetailed {
            verdict: VoiceMatch::Fits,
            metrics: Some(VoiceCheckMetrics {
                cosine: Some(0.6412),
                score: Some(4.03),
                fits_from: 2.8,
                another_below: 1.0,
                spoken_ms: 960,
            }),
        },
    ]);

    let (mut rec_tx, rec_rx) = tokio::io::duplex(8192);
    let (_w_in_tx, w_in_rx) = tokio::io::duplex(4096);
    let (mut w_out_tx, w_out_rx) = tokio::io::duplex(8192);
    let _w_in_rx = w_in_rx;
    let w_closed = Arc::new(AtomicBool::new(false));
    monitor.push_recorder(rec_rx);
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(_w_in_tx),
        stdout: w_out_rx,
        stdin_closed: Arc::clone(&w_closed),
    });

    let mut pinned = None;
    let monitor_for_task = Arc::clone(&monitor);
    let factory_for_task = Arc::clone(&factory);
    let voice_for_task: Arc<dyn CallerVoiceCheck> = voice.clone();
    let wake_task = tokio::spawn(async move {
        wait_for_wake(
            &mut pinned,
            monitor_for_task.as_ref(),
            factory_for_task.as_ref(),
            voice_for_task,
            fast_timings(),
            || true,
            |_| {},
        )
        .await
    });

    w_out_tx.write_all(&READY_FRAME).await.unwrap();
    // 1. Rejected wake trigger (AnotherVoice)
    let rej_pcm: Vec<u8> = (0..640)
        .flat_map(|i| (if i % 2 == 0 { 1200i16 } else { -1200i16 }).to_le_bytes())
        .collect();
    w_out_tx
        .write_all(&make_heard_frame_with_meta(3, 5, 360, &rej_pcm))
        .await
        .unwrap();
    // 2. Accepted wake trigger (Fits)
    let acc_pcm: Vec<u8> = (0..640)
        .flat_map(|i| (if i % 2 == 0 { 2400i16 } else { -2400i16 }).to_le_bytes())
        .collect();
    w_out_tx
        .write_all(&make_heard_frame_with_meta(1, 5, 440, &acc_pcm))
        .await
        .unwrap();
    rec_tx.write_all(&[0u8; 320]).await.unwrap();

    let outcome = tokio::time::timeout(Duration::from_secs(2), wake_task)
        .await
        .expect("wake_task completes")
        .unwrap();
    assert!(matches!(outcome, WakeOutcome::Woke { .. }));

    let records = capture.records();
    let rejected_line = records
        .iter()
        .find(|line| {
            line.contains("voice.wake_word owner voice rejected after wake word")
                && line.contains("\"kws_variant\":3")
        })
        .expect("expected a voice.wake_word log line on rejected wake");
    let accepted_line = records
        .iter()
        .find(|line| {
            line.contains("voice.wake_word owner voice verified after wake word")
                && line.contains("\"kws_variant\":1")
        })
        .expect("expected a voice.wake_word log line on accepted wake");

    for (label, line, expected_outcome, expected_variant, expected_word_ms, expected_score) in [
        (
            "rejected",
            rejected_line,
            "\"outcome\":\"rejected\"",
            "\"kws_variant\":3",
            "\"word_ms\":360",
            "\"voice_score\":-0.43",
        ),
        (
            "accepted",
            accepted_line,
            "\"outcome\":\"accepted\"",
            "\"kws_variant\":1",
            "\"word_ms\":440",
            "\"voice_score\":4.03",
        ),
    ] {
        for needle in [
            expected_outcome,
            expected_variant,
            expected_word_ms,
            expected_score,
            "\"kws_score\":1.5",
            "\"kws_threshold\":0.15",
            "\"voice_fits_from\":2.8",
            "\"voice_another_below\":1.0",
            "\"trigger_dbfs\":",
            "\"trigger_ms\":40",
            "\"locked\":true",
        ] {
            assert!(
                line.contains(needle),
                "{label} wake log missing {needle}: {line}"
            );
        }
    }
}

#[tokio::test]
async fn row_2593_follow_up_and_unlocked_state_logged_accurately() {
    let capture = crate::logging::capture::start();
    let monitor = Arc::new(ScriptedSourceMonitor::new("virtual-mic", &["virtual-mic"]));
    let factory = Arc::new(ScriptedWorkerFactory::new());
    let voice = ScriptedVoice::with_detailed([
        VoiceCheckDetailed {
            verdict: VoiceMatch::NotSure,
            metrics: Some(VoiceCheckMetrics {
                cosine: Some(0.3911),
                score: Some(1.92),
                fits_from: 2.8,
                another_below: 1.0,
                spoken_ms: 520,
            }),
        },
        VoiceCheckDetailed {
            verdict: VoiceMatch::Fits,
            metrics: Some(VoiceCheckMetrics {
                cosine: Some(0.5812),
                score: Some(3.52),
                fits_from: 2.8,
                another_below: 1.0,
                spoken_ms: 1_040,
            }),
        },
    ]);

    let (mut rec_tx, rec_rx) = tokio::io::duplex(8192);
    let (w_in_tx, _w_in_rx) = tokio::io::duplex(4096);
    let (mut w_out_tx, w_out_rx) = tokio::io::duplex(8192);
    let w_closed = Arc::new(AtomicBool::new(false));
    monitor.push_recorder(rec_rx);
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w_in_tx),
        stdout: w_out_rx,
        stdin_closed: Arc::clone(&w_closed),
    });

    let mut pinned = None;
    let monitor_for_task = Arc::clone(&monitor);
    let factory_for_task = Arc::clone(&factory);
    let voice_for_task: Arc<dyn CallerVoiceCheck> = voice.clone();
    let wake_task = tokio::spawn(async move {
        wait_for_wake(
            &mut pinned,
            monitor_for_task.as_ref(),
            factory_for_task.as_ref(),
            voice_for_task,
            fast_timings(),
            || false,
            |_| {},
        )
        .await
    });

    w_out_tx.write_all(&READY_FRAME).await.unwrap();
    let pcm = voice_tone_pcm(640, 600.0, 5_000.0);
    w_out_tx
        .write_all(&make_heard_frame_with_meta(2, 5, 410, &pcm))
        .await
        .unwrap();
    rec_tx
        .write_all(&voice_tone_pcm(1_280, 700.0, 6_000.0))
        .await
        .unwrap();

    let outcome = tokio::time::timeout(Duration::from_secs(2), wake_task)
        .await
        .expect("wake_task completes")
        .unwrap();
    assert!(matches!(
        outcome,
        WakeOutcome::Woke {
            used_follow_up: true,
            ..
        }
    ));

    let records = capture.records();
    let line = records
        .iter()
        .find(|l| l.contains("voice.wake_word") && l.contains("\"kws_variant\":2"))
        .expect("expected pass-2 follow-up wake log line");
    for needle in [
        "\"outcome\":\"accepted\"",
        "\"locked\":false",
        "\"used_follow_up\":true",
        "\"voice_score\":1.92",
        "\"voice_pass2_score\":3.52",
        "\"spoken_ms\":520",
        "\"pass2_spoken_ms\":1040",
        "\"word_ms\":410",
    ] {
        assert!(
            line.contains(needle),
            "follow-up log missing {needle}: {line}"
        );
    }
}

#[test]
fn row_3216_keywords_file_includes_spanish_spellings_with_per_line_thresholds_and_ten_paths() {
    let lines: Vec<&str> = WAKE_WORD_KEYWORDS_TXT
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(
        lines,
        vec![
            "HH EY1 F OW1 N #0.15 @V01",
            "HH EY1 F OW0 N #0.15 @V02",
            "HH EY0 F OW1 N #0.15 @V03",
            "HH EH1 F OW1 N #0.26 @V04",
            "HH EY1 F AO1 N #0.15 @V05",
            "HH EY1 F AA1 N #0.22 @V06",
            "h ēi f ēng #0.28 @V12",
            "h ēi f éng #0.18 @V13",
            "h ēi f èng #0.18 @V15",
        ],
        "wake_word_keywords.txt must keep the 9 calibrated EN/ES spellings with per-line thresholds (row 3216)"
    );
    assert_eq!(KWS_KEYWORDS_SCORE, "1.5");
    assert_eq!(KWS_KEYWORDS_THRESHOLD, "0.15");
    assert_eq!(KWS_MAX_ACTIVE_PATHS, "10");
}

#[tokio::test]
async fn row_3216_process_kws_pipe_passes_ten_max_active_paths_to_worker() {
    use crate::test_support::TestTempDir;
    let tmp = TestTempDir::new("chariox-kws-args");
    let fake_py = tmp.path().join("fake-python.sh");
    let argv_file = tmp.path().join("argv.txt");
    let script = format!(
        "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done > \"{}\"\nprintf 'RDY0'\n",
        argv_file.display()
    );
    std::fs::write(&fake_py, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&fake_py, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let model_dir = tmp.path().join("model");
    let runtime_dir = tmp.path().join("runtime");
    let keywords_file = tmp.path().join("keywords.txt");
    let mut pipe =
        ProcessKwsPipe::spawn(&fake_py, &model_dir, &runtime_dir, &keywords_file).unwrap();
    let mut ready = [0u8; 4];
    pipe.stdout_reader().read_exact(&mut ready).await.unwrap();
    assert_eq!(ready, READY_FRAME);

    let recorded = std::fs::read_to_string(&argv_file).unwrap();
    let args: Vec<&str> = recorded.lines().collect();
    // Args: -I, -S, -B, -c, <worker_py>, model_dir, runtime_dir, keywords_file, score, threshold, max_paths
    let tail = &args[args.len().saturating_sub(6)..];
    assert_eq!(
        tail,
        &[
            model_dir.to_string_lossy().as_ref(),
            runtime_dir.to_string_lossy().as_ref(),
            keywords_file.to_string_lossy().as_ref(),
            KWS_KEYWORDS_SCORE,
            KWS_KEYWORDS_THRESHOLD,
            KWS_MAX_ACTIVE_PATHS,
        ]
    );
}

#[tokio::test]
async fn row_2536_listed_source_stall_recovers_instead_of_going_deaf() {
    let monitor = ScriptedSourceMonitor::new("alsa_input.mic1", &["alsa_input.mic1"]);
    // First recorder delivers one frame then stalls silently forever while source stays listed.
    let (mut rec1_tx, rec1_rx) = tokio::io::duplex(4096);
    rec1_tx
        .write_all(&vec![1u8; VAD_FRAME_BYTES])
        .await
        .unwrap();
    monitor.push_recorder(rec1_rx);

    // Second recorder delivers audio cleanly and allows wake to succeed.
    let (mut rec2_tx, rec2_rx) = tokio::io::duplex(8192);
    rec2_tx
        .write_all(&vec![2u8; VAD_FRAME_BYTES * 2])
        .await
        .unwrap();
    monitor.push_recorder(rec2_rx);

    let factory = ScriptedWorkerFactory::new();
    let (mut w1_stdin_r, w1_stdin_w) = tokio::io::duplex(4096);
    let (w1_stdout_r, mut w1_stdout_w) = tokio::io::duplex(4096);
    w1_stdout_w.write_all(&READY_FRAME).await.unwrap();
    tokio::spawn(async move {
        let mut sink = [0u8; 1024];
        while matches!(w1_stdin_r.read(&mut sink).await, Ok(n) if n > 0) {}
    });
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w1_stdin_w),
        stdout: w1_stdout_r,
        stdin_closed: Arc::new(AtomicBool::new(false)),
    });

    let (mut w2_stdin_r, w2_stdin_w) = tokio::io::duplex(4096);
    let (w2_stdout_r, mut w2_stdout_w) = tokio::io::duplex(4096);
    w2_stdout_w.write_all(&READY_FRAME).await.unwrap();
    let trigger = vec![3u8; 640];
    let frame = make_heard_frame(&trigger);
    tokio::spawn(async move {
        let mut sink = [0u8; 640];
        let _ = w2_stdin_r.read(&mut sink).await;
        let _ = w2_stdout_w.write_all(&frame).await;
        let mut drain = [0u8; 1024];
        while matches!(w2_stdin_r.read(&mut drain).await, Ok(n) if n > 0) {}
    });
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w2_stdin_w),
        stdout: w2_stdout_r,
        stdin_closed: Arc::new(AtomicBool::new(false)),
    });

    let voice = ScriptedVoice::new([VoiceMatch::Fits]);
    let mut pinned = None;
    let timings = WakeTimings {
        ready_timeout: Duration::from_millis(200),
        source_check_interval: Duration::from_millis(15),
        source_retry_interval: Duration::from_millis(15),
        audio_stall_timeout: Duration::from_millis(80),
        worker_write_timeout: Duration::from_millis(80),
        max_worker_retry_interval: Duration::from_millis(200),
        worker_healthy_reset: Duration::from_secs(10),
        extra_voice_bytes: 0,
        extra_voice_timeout: Duration::from_millis(50),
        ..WakeTimings::default()
    };

    let res = tokio::time::timeout(
        Duration::from_millis(700),
        wait_for_wake(
            &mut pinned,
            &monitor,
            &factory,
            voice,
            timings,
            || true,
            |_| {},
        ),
    )
    .await;
    drop(rec1_tx);
    drop(rec2_tx);
    assert!(
        matches!(res, Ok(WakeOutcome::Woke { .. })),
        "stalled recorder on a still-listed source must recover and reopen, got: {:?}",
        res.is_ok()
    );
    assert_eq!(monitor.opened_targets().len(), 2);
}

#[tokio::test]
async fn row_2536_worker_write_stall_recovers_instead_of_deadlocking() {
    let monitor = ScriptedSourceMonitor::new("alsa_input.mic1", &["alsa_input.mic1"]);
    // First recorder keeps feeding audio into a worker whose stdin is never read (tiny 64B pipe).
    let (mut rec1_tx, rec1_rx) = tokio::io::duplex(4096);
    rec1_tx
        .write_all(&vec![4u8; VAD_FRAME_BYTES * 2])
        .await
        .unwrap();
    monitor.push_recorder(rec1_rx);

    let (mut rec2_tx, rec2_rx) = tokio::io::duplex(8192);
    rec2_tx
        .write_all(&vec![5u8; VAD_FRAME_BYTES * 2])
        .await
        .unwrap();
    monitor.push_recorder(rec2_rx);

    let factory = ScriptedWorkerFactory::new();
    // Stalled worker 1: emits RDY0, holds stdin read half open without ever reading.
    let (_w1_stdin_r, w1_stdin_w) = tokio::io::duplex(64);
    let (w1_stdout_r, mut w1_stdout_w) = tokio::io::duplex(4096);
    w1_stdout_w.write_all(&READY_FRAME).await.unwrap();
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w1_stdin_w),
        stdout: w1_stdout_r,
        stdin_closed: Arc::new(AtomicBool::new(false)),
    });

    // Healthy worker 2: emits RDY0, drains stdin, emits HRD0.
    let (mut w2_stdin_r, w2_stdin_w) = tokio::io::duplex(4096);
    let (w2_stdout_r, mut w2_stdout_w) = tokio::io::duplex(4096);
    w2_stdout_w.write_all(&READY_FRAME).await.unwrap();
    let trigger = vec![6u8; 640];
    let frame = make_heard_frame(&trigger);
    tokio::spawn(async move {
        let mut sink = [0u8; 640];
        let _ = w2_stdin_r.read(&mut sink).await;
        let _ = w2_stdout_w.write_all(&frame).await;
        let mut drain = [0u8; 1024];
        while matches!(w2_stdin_r.read(&mut drain).await, Ok(n) if n > 0) {}
    });
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w2_stdin_w),
        stdout: w2_stdout_r,
        stdin_closed: Arc::new(AtomicBool::new(false)),
    });

    let voice = ScriptedVoice::new([VoiceMatch::Fits]);
    let mut pinned = None;
    let timings = WakeTimings {
        ready_timeout: Duration::from_millis(200),
        source_check_interval: Duration::from_millis(15),
        source_retry_interval: Duration::from_millis(15),
        audio_stall_timeout: Duration::from_millis(80),
        worker_write_timeout: Duration::from_millis(80),
        max_worker_retry_interval: Duration::from_millis(200),
        worker_healthy_reset: Duration::from_secs(10),
        extra_voice_bytes: 0,
        extra_voice_timeout: Duration::from_millis(50),
        ..WakeTimings::default()
    };

    let res = tokio::time::timeout(
        Duration::from_millis(700),
        wait_for_wake(
            &mut pinned,
            &monitor,
            &factory,
            voice,
            timings,
            || true,
            |_| {},
        ),
    )
    .await;
    drop(rec1_tx);
    drop(rec2_tx);
    assert!(
        matches!(res, Ok(WakeOutcome::Woke { .. })),
        "stalled KWS worker stdin write must time out and recover on next worker, got: {:?}",
        res.is_ok()
    );
    assert_eq!(factory.starts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn row_2536_repeated_worker_write_stalls_back_off_instead_of_tight_reloading() {
    assert_eq!(
        worker_retry_delay(Duration::from_millis(500), Duration::from_secs(30), 1),
        Duration::from_millis(500)
    );
    assert_eq!(
        worker_retry_delay(Duration::from_millis(500), Duration::from_secs(30), 2),
        Duration::from_secs(1)
    );
    assert_eq!(
        worker_retry_delay(Duration::from_millis(500), Duration::from_secs(30), 3),
        Duration::from_secs(2)
    );
    assert_eq!(
        worker_retry_delay(Duration::from_millis(500), Duration::from_secs(30), 8),
        Duration::from_secs(30)
    );

    let monitor = ScriptedSourceMonitor::new("alsa_input.mic1", &["alsa_input.mic1"]);
    let factory = ScriptedWorkerFactory::new();
    let mut rec_senders = Vec::new();
    let mut stalled_readers = Vec::new();
    let mut stalled_writers = Vec::new();
    for _ in 0..3 {
        let (mut r_tx, r_rx) = tokio::io::duplex(4096);
        r_tx.write_all(&vec![7u8; VAD_FRAME_BYTES * 2])
            .await
            .unwrap();
        monitor.push_recorder(r_rx);
        rec_senders.push(r_tx);

        let (stdin_r, stdin_w) = tokio::io::duplex(64);
        let (stdout_r, mut stdout_w) = tokio::io::duplex(4096);
        stdout_w.write_all(&READY_FRAME).await.unwrap();
        stalled_readers.push(stdin_r);
        stalled_writers.push(stdout_w);
        factory.push_pipe(DuplexKwsPipe {
            stdin: Some(stdin_w),
            stdout: stdout_r,
            stdin_closed: Arc::new(AtomicBool::new(false)),
        });
    }

    // 4th worker is healthy and wakes cleanly after 3 backed-off stall restarts.
    let (mut r4_tx, r4_rx) = tokio::io::duplex(8192);
    r4_tx
        .write_all(&vec![8u8; VAD_FRAME_BYTES * 2])
        .await
        .unwrap();
    monitor.push_recorder(r4_rx);
    let (mut w4_stdin_r, w4_stdin_w) = tokio::io::duplex(4096);
    let (w4_stdout_r, mut w4_stdout_w) = tokio::io::duplex(4096);
    w4_stdout_w.write_all(&READY_FRAME).await.unwrap();
    let trigger = vec![9u8; 640];
    let frame = make_heard_frame(&trigger);
    tokio::spawn(async move {
        let mut sink = [0u8; 640];
        let _ = w4_stdin_r.read(&mut sink).await;
        let _ = w4_stdout_w.write_all(&frame).await;
        let mut drain = [0u8; 1024];
        while matches!(w4_stdin_r.read(&mut drain).await, Ok(n) if n > 0) {}
    });
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w4_stdin_w),
        stdout: w4_stdout_r,
        stdin_closed: Arc::new(AtomicBool::new(false)),
    });

    let voice = ScriptedVoice::new([VoiceMatch::Fits]);
    let mut pinned = None;
    let timings = WakeTimings {
        ready_timeout: Duration::from_millis(200),
        source_check_interval: Duration::from_millis(15),
        source_retry_interval: Duration::from_millis(25),
        audio_stall_timeout: Duration::from_secs(2),
        worker_write_timeout: Duration::from_millis(30),
        max_worker_retry_interval: Duration::from_millis(120),
        worker_healthy_reset: Duration::from_secs(10),
        extra_voice_bytes: 0,
        extra_voice_timeout: Duration::from_millis(50),
        ..WakeTimings::default()
    };

    let started = Instant::now();
    let res = tokio::time::timeout(
        Duration::from_secs(2),
        wait_for_wake(
            &mut pinned,
            &monitor,
            &factory,
            voice,
            timings,
            || true,
            |_| {},
        ),
    )
    .await;
    let elapsed = started.elapsed();
    drop(rec_senders);
    drop(r4_tx);
    drop(stalled_readers);
    drop(stalled_writers);
    assert!(matches!(res, Ok(WakeOutcome::Woke { .. })));
    assert_eq!(factory.starts.load(Ordering::SeqCst), 4);
    // Expected minimum: 3 * 30ms write stalls + backoff (25 + 50 + 100 = 175ms) = 265ms.
    // Without backoff (3 * 25 = 75ms) total would be ~165ms.
    assert!(
        elapsed >= Duration::from_millis(220),
        "repeated worker write stalls must back off exponentially instead of tight reloading (elapsed={elapsed:?})"
    );
}

#[tokio::test]
async fn row_2513_kws_lag_tail_after_end_offset_is_recovered_into_pre_roll() {
    let monitor = Arc::new(ScriptedSourceMonitor::new("virtual-mic", &["virtual-mic"]));
    let factory = Arc::new(ScriptedWorkerFactory::new());
    let voice = ScriptedVoice::new([VoiceMatch::Fits]);

    let (mut rec_tx, rec_rx) = tokio::io::duplex(16_384);
    monitor.push_recorder(rec_rx);
    let (w_in_tx, mut w_in_rx) = tokio::io::duplex(16_384);
    let (mut w_out_tx, w_out_rx) = tokio::io::duplex(16_384);
    let w_closed = Arc::new(AtomicBool::new(false));
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w_in_tx),
        stdout: w_out_rx,
        stdin_closed: Arc::clone(&w_closed),
    });

    let wake_bytes = voice_tone_pcm(1_280, 500.0, 4_000.0);
    let lag_post_wake = voice_tone_pcm(1_920, 750.0, 5_500.0);
    let mut all_sent = Vec::with_capacity(wake_bytes.len() + lag_post_wake.len());
    all_sent.extend_from_slice(&wake_bytes);
    all_sent.extend_from_slice(&lag_post_wake);
    rec_tx.write_all(&all_sent).await.unwrap();

    let monitor_for_task = Arc::clone(&monitor);
    let factory_for_task = Arc::clone(&factory);
    let voice_for_task: Arc<dyn CallerVoiceCheck> = voice.clone();
    let wake_task = tokio::spawn(async move {
        let mut pinned = None;
        wait_for_wake(
            &mut pinned,
            monitor_for_task.as_ref(),
            factory_for_task.as_ref(),
            voice_for_task,
            fast_timings(),
            || true,
            |_| {},
        )
        .await
    });

    w_out_tx.write_all(&READY_FRAME).await.unwrap();
    let mut drained = vec![0u8; all_sent.len()];
    w_in_rx.read_exact(&mut drained).await.unwrap();
    assert_eq!(drained, all_sent);

    // KWS reports end_offset strictly at the end of wake_bytes (1_280), even though lag_post_wake
    // was already read from the mic and fed into worker.stdin.
    w_out_tx
        .write_all(&make_heard_frame_with_meta_at(
            wake_bytes.len() as u64,
            1,
            5,
            400,
            &wake_bytes,
        ))
        .await
        .unwrap();

    let outcome = tokio::time::timeout(Duration::from_secs(2), wake_task)
        .await
        .expect("wake_task completes")
        .unwrap();
    drop(rec_tx);
    let WakeOutcome::Woke {
        trigger_pcm,
        pre_roll,
        ..
    } = outcome
    else {
        panic!("expected WakeOutcome::Woke");
    };
    assert_eq!(trigger_pcm, wake_bytes);
    assert_eq!(
        pre_roll, lag_post_wake,
        "bytes already fed to KWS past exact end_offset must be recovered into pre_roll"
    );
}

#[tokio::test]
async fn row_2513_not_sure_waits_across_pause_and_rejects_pure_silence() {
    // Pure silence after NotSure must be rejected (zero active voice-band frames).
    let voice_silent = ScriptedVoice::new([VoiceMatch::NotSure, VoiceMatch::Fits]);
    let (mut tx_s, mut rx_s) = tokio::io::duplex(8_192);
    tx_s.write_all(&vec![0u8; VAD_FRAME_BYTES * 8])
        .await
        .unwrap();
    drop(tx_s);
    let v_ref: Arc<dyn CallerVoiceCheck> = voice_silent.clone();
    let outcome = verify_wake_owner_voice(
        vec![0x10u8; 640],
        Zeroizing::new(Vec::new()),
        &mut rx_s,
        &v_ref,
        Some(-65.0),
        1_280,
        Duration::from_millis(200),
        Duration::from_secs(2),
    )
    .await;
    assert!(matches!(
        outcome,
        VoiceGateOutcome::Rejected {
            used_follow_up: true,
            ..
        }
    ));
    assert_eq!(voice_silent.seen_lengths(), vec![640]);

    // Pause silence followed by active voice-band speech passes Pass 2 and trims long dead silence.
    let voice_paused = ScriptedVoice::new([VoiceMatch::NotSure, VoiceMatch::Fits]);
    let (mut tx_p, mut rx_p) = tokio::io::duplex(65_536);
    let pause_silence = vec![0u8; BYTES_PER_SECOND]; // 1.0 s pause
    let active_speech = voice_tone_pcm(VAD_FRAME_BYTES * 10, 700.0, 5_000.0);
    tx_p.write_all(&pause_silence).await.unwrap();
    tx_p.write_all(&active_speech).await.unwrap();
    drop(tx_p);
    let vp_ref: Arc<dyn CallerVoiceCheck> = voice_paused.clone();
    let outcome = verify_wake_owner_voice(
        vec![0x10u8; 640],
        Zeroizing::new(Vec::new()),
        &mut rx_p,
        &vp_ref,
        Some(-65.0),
        VAD_FRAME_BYTES * 8,
        Duration::from_millis(500),
        Duration::from_secs(2),
    )
    .await;
    let VoiceGateOutcome::Accepted {
        pre_roll,
        used_follow_up,
        ..
    } = outcome
    else {
        panic!("expected Accepted after pause + active speech");
    };
    assert!(used_follow_up);
    assert!(
        pre_roll.len() <= FOLLOW_UP_PRE_ROLL_LEAD_BYTES + active_speech.len(),
        "long dead pause before speech onset must be trimmed to lead margin"
    );
    let mut full_stream = PreRollAudio::new(pre_roll, rx_p);
    let mut delivered = Vec::new();
    full_stream.read_to_end(&mut delivered).await.unwrap();
    assert!(
        delivered.ends_with(&active_speech),
        "trimmed pre_roll plus live stream must preserve all active speech bytes"
    );
}

#[tokio::test]
async fn r3150_wait_for_wake_with_handoff_keeps_live_recorder_and_trailing_pre_roll() {
    let monitor = Arc::new(ScriptedSourceMonitor::new("virtual-mic", &["virtual-mic"]));
    let factory = Arc::new(ScriptedWorkerFactory::new());
    let voice = ScriptedVoice::new([VoiceMatch::Fits]);

    let (mut rec_tx, rec_rx) = tokio::io::duplex(65_536);
    monitor.push_recorder(rec_rx);
    let (w_in_tx, mut w_in_rx) = tokio::io::duplex(65_536);
    let (mut w_out_tx, w_out_rx) = tokio::io::duplex(1024);
    let w_closed = Arc::new(AtomicBool::new(false));
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w_in_tx),
        stdout: w_out_rx,
        stdin_closed: Arc::clone(&w_closed),
    });

    let (handoff_tx, handoff_rx) = tokio::sync::oneshot::channel::<()>();
    let monitor_task = Arc::clone(&monitor);
    let factory_task = Arc::clone(&factory);
    let voice_task: Arc<dyn CallerVoiceCheck> = voice.clone();

    let wake_task = tokio::spawn(async move {
        let mut pinned = None;
        wait_for_wake_with_handoff(
            &mut pinned,
            monitor_task.as_ref(),
            factory_task.as_ref(),
            voice_task,
            fast_timings(),
            || true,
            |_| {},
            async move {
                let _ = handoff_rx.await;
            },
        )
        .await
    });

    let (seen_bytes_tx, mut seen_bytes_rx) = tokio::sync::watch::channel(0usize);
    let drain_stdin = tokio::spawn(async move {
        let mut sink = [0u8; 2048];
        let mut total = 0usize;
        while let Ok(n) = w_in_rx.read(&mut sink).await {
            if n == 0 {
                break;
            }
            total += n;
            let _ = seen_bytes_tx.send_replace(total);
        }
        total
    });

    w_out_tx.write_all(&READY_FRAME).await.unwrap();

    // Feed 200 ms of older audio (0x11) followed by 200 ms of recent audio (0x22).
    let older_room = vec![0x11u8; PRESS_HANDOFF_PRE_ROLL_BYTES];
    let recent_tail = vec![0x22u8; PRESS_HANDOFF_PRE_ROLL_BYTES];
    rec_tx.write_all(&older_room).await.unwrap();
    rec_tx.write_all(&recent_tail).await.unwrap();

    let expected_read = older_room.len() + recent_tail.len();
    tokio::time::timeout(Duration::from_secs(3), async {
        let _ = seen_bytes_rx.wait_for(|&n| n >= expected_read).await;
    })
    .await
    .expect("KWS worker must receive the 400 ms prelude before double-press");

    // Double-press fires: wake loop must hand off the live recorder without closing it, close KWS
    // stdin immediately, and keep only the trailing 200 ms (0x22) in pre_roll.
    handoff_tx.send(()).unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(3), wake_task)
        .await
        .expect("wait_for_wake_with_handoff must yield immediately on handoff")
        .unwrap();
    let WakeOutcome::HandedOff { recorder, pre_roll } = outcome else {
        panic!("expected WakeOutcome::HandedOff on locked double-press");
    };
    assert!(
        w_closed.load(Ordering::SeqCst),
        "KWS worker stdin must be closed on handoff"
    );
    let _ = tokio::time::timeout(Duration::from_secs(2), drain_stdin)
        .await
        .expect("KWS worker stdin EOF must end drain promptly");
    assert_eq!(
        pre_roll, recent_tail,
        "pre_roll must preserve exactly the trailing 200 ms without pulling older audio"
    );

    // Live audio ("Hi", 220 ms) continues arriving on the SAME open recorder with zero drop.
    let first_word = vec![0x33u8; (BYTES_PER_SECOND * 22) / 100];
    rec_tx.write_all(&first_word).await.unwrap();
    drop(rec_tx);

    let mut combined = PreRollAudio::new(pre_roll, recorder);
    let mut delivered = Vec::new();
    combined.read_to_end(&mut delivered).await.unwrap();
    let mut expected = recent_tail;
    expected.extend_from_slice(&first_word);
    assert_eq!(
        delivered, expected,
        "handed-off live recorder + pre_roll must deliver every byte of the first word with zero gap"
    );
}

#[tokio::test]
async fn r3150_wait_for_wake_with_handoff_during_voice_verification_preserves_trailing_pcm() {
    use crate::calls::CallFuture;

    struct PendingVoice {
        started: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }

    impl CallerVoiceCheck for PendingVoice {
        fn compare(&self, _speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
            let started = Arc::clone(&self.started);
            let release = Arc::clone(&self.release);
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                Ok(VoiceMatch::Fits)
            })
        }
    }

    struct ObservedReader<R> {
        inner: R,
        bytes_read: Arc<tokio::sync::watch::Sender<usize>>,
        total: usize,
    }

    impl<R: AsyncRead + Unpin> AsyncRead for ObservedReader<R> {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            let before = buf.filled().len();
            let res = Pin::new(&mut self.inner).poll_read(cx, buf);
            if matches!(res, std::task::Poll::Ready(Ok(()))) {
                let got = buf.filled().len() - before;
                if got > 0 {
                    self.total += got;
                    let _ = self.bytes_read.send_replace(self.total);
                }
            }
            res
        }
    }

    let monitor = Arc::new(ScriptedSourceMonitor::new("virtual-mic", &["virtual-mic"]));
    let factory = Arc::new(ScriptedWorkerFactory::new());
    let verify_started = Arc::new(tokio::sync::Notify::new());
    let verify_release = Arc::new(tokio::sync::Notify::new());
    let voice: Arc<dyn CallerVoiceCheck> = Arc::new(PendingVoice {
        started: Arc::clone(&verify_started),
        release: Arc::clone(&verify_release),
    });

    let (mut rec_tx, rec_rx) = tokio::io::duplex(65_536);
    let (read_tx, mut read_rx) = tokio::sync::watch::channel(0usize);
    monitor.push_recorder(ObservedReader {
        inner: rec_rx,
        bytes_read: Arc::new(read_tx),
        total: 0,
    });
    let (w_in_tx, mut w_in_rx) = tokio::io::duplex(65_536);
    let (mut w_out_tx, w_out_rx) = tokio::io::duplex(65_536);
    let w_closed = Arc::new(AtomicBool::new(false));
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w_in_tx),
        stdout: w_out_rx,
        stdin_closed: Arc::clone(&w_closed),
    });

    let (handoff_tx, handoff_rx) = tokio::sync::oneshot::channel::<()>();
    let monitor_task = Arc::clone(&monitor);
    let factory_task = Arc::clone(&factory);

    let wake_task = tokio::spawn(async move {
        let mut pinned = None;
        wait_for_wake_with_handoff(
            &mut pinned,
            monitor_task.as_ref(),
            factory_task.as_ref(),
            voice,
            fast_timings(),
            || true,
            |_| {},
            async move {
                let _ = handoff_rx.await;
            },
        )
        .await
    });

    let drain_stdin = tokio::spawn(async move {
        let mut sink = [0u8; 2048];
        while matches!(w_in_rx.read(&mut sink).await, Ok(n) if n > 0) {}
    });

    // Ready + wake trigger enters `verify_wake_owner_voice` and holds `compare` pending.
    w_out_tx.write_all(&READY_FRAME).await.unwrap();
    let trigger_pcm = vec![0x10u8; 1_280];
    w_out_tx
        .write_all(&make_heard_frame(&trigger_pcm))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), verify_started.notified())
        .await
        .expect("voice comparison must start");

    // While voice comparison is pending, `verify_wake_owner_voice` actively drains the recorder.
    // Feed 200 ms of older speech (0x44) then 200 ms of recent speech (0x55) before double-press.
    let older_during_verify = vec![0x44u8; PRESS_HANDOFF_PRE_ROLL_BYTES];
    let recent_during_verify = vec![0x55u8; PRESS_HANDOFF_PRE_ROLL_BYTES];
    rec_tx.write_all(&older_during_verify).await.unwrap();
    rec_tx.write_all(&recent_during_verify).await.unwrap();
    let target_drained = older_during_verify.len() + recent_during_verify.len();
    tokio::time::timeout(Duration::from_secs(3), async {
        let _ = read_rx.wait_for(|&n| n >= target_drained).await;
    })
    .await
    .expect("verification loop must drain both chunks from the live recorder");

    // Double-press fires mid-verification: must cancel verification immediately and still hand off
    // the trailing 200 ms (0x55) plus the live recorder.
    handoff_tx.send(()).unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(3), wake_task)
        .await
        .expect("wait_for_wake_with_handoff must hand off immediately during pending verification")
        .unwrap();
    let WakeOutcome::HandedOff { recorder, pre_roll } = outcome else {
        panic!("expected WakeOutcome::HandedOff during pending verification");
    };
    assert!(
        w_closed.load(Ordering::SeqCst),
        "KWS worker stdin must close on mid-verification handoff"
    );
    let _ = tokio::time::timeout(Duration::from_secs(2), drain_stdin)
        .await
        .expect("KWS worker stdin EOF must end drain promptly");
    assert_eq!(
        pre_roll, recent_during_verify,
        "mid-verification handoff must preserve trailing 200 ms drained during pending comparison"
    );

    // Subsequent live speech (0x66) continues seamlessly on the same recorder in exact order.
    let live_follow_up = vec![0x66u8; (BYTES_PER_SECOND * 22) / 100];
    rec_tx.write_all(&live_follow_up).await.unwrap();
    drop(rec_tx);

    let mut combined = PreRollAudio::new(pre_roll, recorder);
    let mut delivered = Vec::new();
    combined.read_to_end(&mut delivered).await.unwrap();
    let mut expected = recent_during_verify;
    expected.extend_from_slice(&live_follow_up);
    assert_eq!(
        delivered, expected,
        "mid-verification pre_roll plus live audio must arrive intact and in order"
    );
}

#[tokio::test]
async fn row_3150_rejected_wake_verify_drain_does_not_skew_worker_offset_for_next_wake() {
    // Regression: audio drained from `recorder` during a rejected wake's owner-voice
    // verification is NOT sent to `worker.stdin`. `stream_bytes_sent` must stay strictly
    // worker-relative so a subsequent accepted wake's `trigger.end_offset` slices only post-wake-2
    // audio from `sent_tail`, never stale pre-wake audio.
    let monitor = Arc::new(ScriptedSourceMonitor::new("mic-offset", &["mic-offset"]));
    let (mut rec_tx, rec_rx) = tokio::io::duplex(65_536);
    monitor.push_recorder(rec_rx);

    let factory = Arc::new(ScriptedWorkerFactory::new());
    let (w_in_tx, mut w_in_rx) = tokio::io::duplex(65_536);
    let (mut w_out_tx, w_out_rx) = tokio::io::duplex(16_384);
    let w_closed = Arc::new(AtomicBool::new(false));
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w_in_tx),
        stdout: w_out_rx,
        stdin_closed: Arc::clone(&w_closed),
    });

    // Wake 1: NotSure (drains follow-up audio from recorder) -> AnotherVoice (rejected).
    // Wake 2: Fits immediately (accepted).
    let voice: Arc<dyn CallerVoiceCheck> = ScriptedVoice::new([
        VoiceMatch::NotSure,
        VoiceMatch::AnotherVoice,
        VoiceMatch::Fits,
    ]);

    let monitor_task = Arc::clone(&monitor);
    let factory_task = Arc::clone(&factory);
    let wake_task = tokio::spawn(async move {
        let mut pinned = None;
        wait_for_wake_with_handoff(
            &mut pinned,
            monitor_task.as_ref(),
            factory_task.as_ref(),
            voice,
            fast_timings(),
            || true,
            |_| {},
            std::future::pending::<()>(),
        )
        .await
    });

    // Track exact byte count received by worker stdin.
    let (worker_bytes_tx, mut worker_bytes_rx) = tokio::sync::watch::channel(0usize);
    let drain_stdin = tokio::spawn(async move {
        let mut sink = [0u8; 4096];
        let mut total = 0usize;
        while let Ok(n) = w_in_rx.read(&mut sink).await {
            if n == 0 {
                break;
            }
            total += n;
            let _ = worker_bytes_tx.send(total);
        }
        total
    });

    w_out_tx.write_all(&READY_FRAME).await.unwrap();

    // 1. Send 1,280 B of wake-1 audio (0x11) into worker stdin.
    let wake1_audio = vec![0x11u8; 1_280];
    rec_tx.write_all(&wake1_audio).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        let _ = worker_bytes_rx.wait_for(|&n| n >= 1_280).await;
    })
    .await
    .expect("worker must receive wake-1 audio");

    // 2. Emit wake-1 trigger (end_offset = 1_280), then feed identifiable verify-drain bytes (0x22)
    // that verify_wake_owner_voice drains from recorder during NotSure follow-up (never sent to KWS).
    let trigger1 = vec![0x11u8; 1_280];
    w_out_tx
        .write_all(&make_heard_frame_with_meta_at(1_280, 1, 5, 420, &trigger1))
        .await
        .unwrap();
    // Loud non-zero PCM matching fast_timings().extra_voice_bytes (1_280 B) so
    // verify_wake_owner_voice drains exactly this chunk during NotSure follow-up (never sent to KWS).
    let verify_drain = voice_tone_pcm(1_280, 440.0, 4_000.0);
    rec_tx.write_all(&verify_drain).await.unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;

    // 3. After wake-1 rejection, send wake-2 audio (0x33, 1_280 B) + post-wake-2 audio (0x77, 640 B).
    // Worker stdin receives wake1 (1_280) + wake2 (1_280) + post_wake2 (640) = 3_200 B.
    let wake2_audio = vec![0x33u8; 1_280];
    let post_wake2_audio = vec![0x77u8; 640];
    rec_tx.write_all(&wake2_audio).await.unwrap();
    rec_tx.write_all(&post_wake2_audio).await.unwrap();
    let expected_worker_total = wake1_audio.len() + wake2_audio.len() + post_wake2_audio.len();
    tokio::time::timeout(Duration::from_secs(3), async {
        let _ = worker_bytes_rx
            .wait_for(|&n| n >= expected_worker_total)
            .await;
    })
    .await
    .expect("worker must receive wake-2 and post-wake-2 bytes");

    // 4. Emit wake-2 trigger with worker-relative end_offset = 2_560 (right before post_wake2_audio).
    let trigger2 = vec![0x33u8; 1_280];
    w_out_tx
        .write_all(&make_heard_frame_with_meta_at(2_560, 1, 5, 420, &trigger2))
        .await
        .unwrap();

    let outcome = tokio::time::timeout(Duration::from_secs(3), wake_task)
        .await
        .expect("second wake must complete")
        .unwrap();
    let WakeOutcome::Woke { pre_roll, .. } = outcome else {
        panic!("expected WakeOutcome::Woke for second trigger");
    };
    let _ = drain_stdin.await;
    assert_eq!(
        pre_roll, post_wake2_audio,
        "post-wake-2 pre_roll must contain strictly post-wake-2 audio (0x77), not stale pre-wake bytes"
    );
}

#[tokio::test]
async fn default_microphone_change_after_pin_drops_press_handoff_recorder() {
    let monitor = Arc::new(ScriptedSourceMonitor::new(
        "builtin-mic",
        &["builtin-mic", "usb-headset"],
    ));
    let (mut rec_tx, rec_rx) = tokio::io::duplex(64 * 1024);
    monitor.push_recorder(rec_rx);

    let factory = Arc::new(ScriptedWorkerFactory::new());
    let (w_in_tx, mut w_in_rx) = tokio::io::duplex(64 * 1024);
    let (mut w_out_tx, w_out_rx) = tokio::io::duplex(4 * 1024);
    let w_closed = Arc::new(AtomicBool::new(false));
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w_in_tx),
        stdout: w_out_rx,
        stdin_closed: Arc::clone(&w_closed),
    });

    let (handoff_tx, handoff_rx) = tokio::sync::oneshot::channel::<()>();
    let monitor_task = Arc::clone(&monitor);
    let factory_task = Arc::clone(&factory);
    let voice_task: Arc<dyn CallerVoiceCheck> = ScriptedVoice::new([VoiceMatch::Fits]);
    let timings = fast_timings();
    let check_interval = timings.source_check_interval;

    let wake_task = tokio::spawn(async move {
        let mut pinned = None;
        wait_for_wake_with_handoff(
            &mut pinned,
            monitor_task.as_ref(),
            factory_task.as_ref(),
            voice_task,
            timings,
            || true,
            |_| {},
            async move {
                let _ = handoff_rx.await;
            },
        )
        .await
    });

    let (seen_bytes_tx, mut seen_bytes_rx) = tokio::sync::watch::channel(0usize);
    let drain_stdin = tokio::spawn(async move {
        let mut sink = [0u8; 2048];
        let mut total = 0usize;
        while let Ok(n) = w_in_rx.read(&mut sink).await {
            if n == 0 {
                break;
            }
            total += n;
            let _ = seen_bytes_tx.send_replace(total);
        }
        total
    });

    w_out_tx.write_all(&READY_FRAME).await.unwrap();
    let prelude = vec![0x11u8; PRESS_HANDOFF_PRE_ROLL_BYTES];
    rec_tx.write_all(&prelude).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        let _ = seen_bytes_rx.wait_for(|&n| n >= prelude.len()).await;
    })
    .await
    .expect("KWS worker must receive prelude audio on pinned builtin-mic");

    // User switches the default microphone to usb-headset while builtin-mic stays present.
    monitor.set_sources(Some("usb-headset"), &["builtin-mic", "usb-headset"]);
    tokio::time::sleep(check_interval * 4).await;

    // Locked double-press fires: the stale builtin-mic recorder must NOT be handed over so
    // the press opens a fresh recorder targeting the newly selected default microphone.
    handoff_tx.send(()).unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(3), wake_task)
        .await
        .expect("wait_for_wake_with_handoff must yield immediately on handoff")
        .unwrap();
    assert!(
        matches!(outcome, WakeOutcome::Stopped),
        "expected WakeOutcome::Stopped when default mic changed away from pinned source"
    );
    assert!(
        w_closed.load(Ordering::SeqCst),
        "KWS worker stdin must be closed when dropping stale handoff"
    );
    let _ = tokio::time::timeout(Duration::from_secs(2), drain_stdin)
        .await
        .expect("KWS worker stdin EOF must end drain promptly");
    assert!(
        rec_tx.write_all(&[0x44u8; 32]).await.is_err(),
        "stale pinned recorder must be dropped rather than held open"
    );
}

#[tokio::test]
async fn default_microphone_unchanged_after_source_checks_still_hands_off_without_gap() {
    let monitor = Arc::new(ScriptedSourceMonitor::new(
        "builtin-mic",
        &["builtin-mic", "usb-headset"],
    ));
    let (mut rec_tx, rec_rx) = tokio::io::duplex(64 * 1024);
    monitor.push_recorder(rec_rx);

    let factory = Arc::new(ScriptedWorkerFactory::new());
    let (w_in_tx, mut w_in_rx) = tokio::io::duplex(64 * 1024);
    let (mut w_out_tx, w_out_rx) = tokio::io::duplex(4 * 1024);
    let w_closed = Arc::new(AtomicBool::new(false));
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w_in_tx),
        stdout: w_out_rx,
        stdin_closed: Arc::clone(&w_closed),
    });

    let (handoff_tx, handoff_rx) = tokio::sync::oneshot::channel::<()>();
    let monitor_task = Arc::clone(&monitor);
    let factory_task = Arc::clone(&factory);
    let voice_task: Arc<dyn CallerVoiceCheck> = ScriptedVoice::new([VoiceMatch::Fits]);
    let timings = fast_timings();
    let check_interval = timings.source_check_interval;

    let wake_task = tokio::spawn(async move {
        let mut pinned = None;
        wait_for_wake_with_handoff(
            &mut pinned,
            monitor_task.as_ref(),
            factory_task.as_ref(),
            voice_task,
            timings,
            || true,
            |_| {},
            async move {
                let _ = handoff_rx.await;
            },
        )
        .await
    });

    let (seen_bytes_tx, mut seen_bytes_rx) = tokio::sync::watch::channel(0usize);
    let drain_stdin = tokio::spawn(async move {
        let mut sink = [0u8; 2048];
        let mut total = 0usize;
        while let Ok(n) = w_in_rx.read(&mut sink).await {
            if n == 0 {
                break;
            }
            total += n;
            let _ = seen_bytes_tx.send_replace(total);
        }
        total
    });

    w_out_tx.write_all(&READY_FRAME).await.unwrap();
    let recent_tail = vec![0x22u8; PRESS_HANDOFF_PRE_ROLL_BYTES];
    rec_tx.write_all(&recent_tail).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        let _ = seen_bytes_rx.wait_for(|&n| n >= recent_tail.len()).await;
    })
    .await
    .expect("KWS worker must receive prelude audio");

    // Several periodic source checks pass while builtin-mic remains the default.
    // Each periodic check must query `source_status` once without extra `default_source` calls.
    tokio::time::sleep(check_interval * 4).await;
    assert_eq!(
        monitor.default_source_calls(),
        1,
        "periodic source checks must not issue extra default_source dumps"
    );
    assert!(
        monitor.source_status_calls() >= 3,
        "expected multiple periodic single-dump source_status checks, got {}",
        monitor.source_status_calls()
    );

    handoff_tx.send(()).unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(3), wake_task)
        .await
        .expect("wait_for_wake_with_handoff must yield immediately on handoff")
        .unwrap();
    let WakeOutcome::HandedOff { recorder, pre_roll } = outcome else {
        panic!("expected WakeOutcome::HandedOff when default microphone is unchanged");
    };
    assert!(w_closed.load(Ordering::SeqCst));
    let _ = tokio::time::timeout(Duration::from_secs(2), drain_stdin).await;
    assert_eq!(pre_roll, recent_tail);

    let after_press = vec![0x55u8; 640];
    rec_tx.write_all(&after_press).await.unwrap();
    drop(rec_tx);
    let mut combined = PreRollAudio::new(pre_roll, recorder);
    let mut delivered = Vec::new();
    combined.read_to_end(&mut delivered).await.unwrap();
    let mut expected = recent_tail;
    expected.extend_from_slice(&after_press);
    assert_eq!(
        delivered, expected,
        "gapless handover must preserve pre_roll + post-press bytes when default is unchanged"
    );
}
