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
    answers: Mutex<VecDeque<VoiceMatch>>,
    seen_lengths: Mutex<Vec<usize>>,
}

impl ScriptedVoice {
    fn new(answers: impl IntoIterator<Item = VoiceMatch>) -> Arc<Self> {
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
        self.seen_lengths.lock().unwrap().push(speech.len());
        let answer = self
            .answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(VoiceMatch::AnotherVoice);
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

    fn io_split(
        &mut self,
    ) -> (
        Option<&mut (dyn AsyncWrite + Send + Unpin)>,
        &mut (dyn AsyncRead + Send + Unpin),
    ) {
        (
            self.stdin
                .as_mut()
                .map(|writer| writer as &mut (dyn AsyncWrite + Send + Unpin)),
            &mut self.stdout,
        )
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
}

impl ScriptedSourceMonitor {
    fn new(default: &str, present: &[&str]) -> Self {
        Self {
            default_source: Mutex::new(Some(default.to_owned())),
            present_sources: Mutex::new(present.iter().map(|s| (*s).to_owned()).collect()),
            opened_targets: Mutex::new(Vec::new()),
            recorders: Mutex::new(VecDeque::new()),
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
}

impl WakeSourceMonitor for ScriptedSourceMonitor {
    fn default_source(&self) -> BoxFuture<'_, Option<String>> {
        let value = self.default_source.lock().unwrap().clone();
        Box::pin(async move { value })
    }

    fn source_present<'a>(&'a self, node_name: &'a str) -> BoxFuture<'a, bool> {
        let present = self.present_sources.lock().unwrap().contains(node_name);
        Box::pin(async move { present })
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
        write_timeout: Duration::from_millis(120),
        source_check_interval: Duration::from_millis(25),
        source_retry_interval: Duration::from_millis(25),
        extra_voice_bytes: 1_280,
        extra_voice_timeout: Duration::from_millis(500),
        owner_verify_timeout: Duration::from_secs(2),
    }
}

fn make_heard_frame_at(end_offset: u64, pcm: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(16 + pcm.len());
    frame.extend_from_slice(&HEARD_FRAME);
    frame.extend_from_slice(&end_offset.to_le_bytes());
    frame.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    frame.extend_from_slice(pcm);
    frame
}

fn make_heard_frame(pcm: &[u8]) -> Vec<u8> {
    make_heard_frame_at(0, pcm)
}

#[tokio::test]
async fn row_1409_kws_framing_accepts_ready_and_heard_and_rejects_oversized() {
    let (mut writer, mut reader) = tokio::io::duplex(256);
    writer.write_all(&READY_FRAME).await.unwrap();
    read_ready_frame(&mut reader).await.unwrap();

    let payload = vec![0x11, 0x22, 0x33, 0x44];
    writer
        .write_all(&make_heard_frame_at(6_400, &payload))
        .await
        .unwrap();
    assert_eq!(
        read_heard_frame(&mut reader).await.unwrap(),
        Some(HeardTrigger {
            end_offset: 6_400,
            trigger_pcm: payload,
        })
    );

    // Reject oversized frame (> MAX_TRIGGER_PCM_BYTES).
    let mut bad = Vec::new();
    bad.extend_from_slice(&HEARD_FRAME);
    bad.extend_from_slice(&0u64.to_le_bytes());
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
    assert_eq!(outcome, VoiceGateOutcome::Rejected);
    assert_eq!(impostor.seen_lengths(), vec![640]);

    // 2. Short wake word (`NotSure`) gathers active follow-up speech strictly in memory, passes on
    // combined `[trigger, follow_up]`, and hands `follow_up` back as pre-roll ahead of live audio!
    let owner = ScriptedVoice::new([VoiceMatch::NotSure, VoiceMatch::Fits]);
    let (mut tx2, mut rx2) = tokio::io::duplex(4096);
    let follow_up_bytes = pcm_tone_bytes(440.0, 2_000.0, 1_280);
    let live_tail_bytes = pcm_tone_bytes(880.0, 1_500.0, 320);
    tx2.write_all(&follow_up_bytes).await.unwrap();
    tx2.write_all(&live_tail_bytes).await.unwrap();
    drop(tx2);

    let owner_ref: Arc<dyn CallerVoiceCheck> = owner.clone();
    let outcome = verify_wake_owner_voice(
        vec![0x10u8; 640],
        Zeroizing::new(Vec::new()),
        &mut rx2,
        &owner_ref,
        Some(-70.0),
        1_280,
        Duration::from_millis(500),
        Duration::from_secs(2),
    )
    .await;
    let VoiceGateOutcome::Accepted {
        pre_roll,
        used_follow_up,
    } = outcome
    else {
        panic!("expected Accepted after follow-up check");
    };
    assert!(used_follow_up);
    assert!(pre_roll.starts_with(&follow_up_bytes));
    assert_eq!(owner.seen_lengths(), vec![640, 640 + 1_280]);

    // PreRollAudio delivers follow-up first, then live tail with zero words dropped.
    let mut combined_stream = PreRollAudio::new(pre_roll, rx2);
    let mut read_all = Vec::new();
    combined_stream.read_to_end(&mut read_all).await.unwrap();
    assert_eq!(&read_all[..1_280], &follow_up_bytes[..]);
    assert_eq!(&read_all[1_280..], &live_tail_bytes[..]);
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

struct DelayedVoice {
    answers: Mutex<VecDeque<(Duration, VoiceMatch)>>,
}

impl DelayedVoice {
    fn new(answers: impl IntoIterator<Item = (Duration, VoiceMatch)>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.into_iter().collect()),
        })
    }
}

impl CallerVoiceCheck for DelayedVoice {
    fn compare(&self, _speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
        let (delay, answer) = self
            .answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or((Duration::ZERO, VoiceMatch::AnotherVoice));
        Box::pin(async move {
            tokio::time::sleep(delay).await;
            Ok(answer)
        })
    }
}

#[tokio::test]
async fn row_2513_recovers_post_wake_words_from_kws_lag_and_slow_owner_verify() {
    let monitor = Arc::new(ScriptedSourceMonitor::new("mic", &["mic"]));
    let factory = Arc::new(ScriptedWorkerFactory::new());
    let voice = DelayedVoice::new([(Duration::from_millis(120), VoiceMatch::Fits)]);

    let (mut rec_tx, rec_rx) = tokio::io::duplex(32_768);
    monitor.push_recorder(rec_rx);
    let (w_in_tx, mut w_in_rx) = tokio::io::duplex(32_768);
    let (mut w_out_tx, w_out_rx) = tokio::io::duplex(32_768);
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w_in_tx),
        stdout: w_out_rx,
        stdin_closed: Arc::new(AtomicBool::new(false)),
    });

    let monitor_task = Arc::clone(&monitor);
    let factory_task = Arc::clone(&factory);
    let voice_task: Arc<dyn CallerVoiceCheck> = voice;
    let wake_task = tokio::spawn(async move {
        let mut pinned = None;
        wait_for_wake(
            &mut pinned,
            monitor_task.as_ref(),
            factory_task.as_ref(),
            voice_task,
            fast_timings(),
            |_| {},
        )
        .await
    });

    let wake_bytes = vec![0x11u8; 3_200];
    let lag_request_bytes = vec![0x22u8; 6_400];
    let during_verify_bytes = vec![0x33u8; 4_480];
    let live_tail_bytes = vec![0x44u8; 1_920];

    w_out_tx.write_all(&READY_FRAME).await.unwrap();
    rec_tx.write_all(&wake_bytes).await.unwrap();
    rec_tx.write_all(&lag_request_bytes).await.unwrap();

    let mut forwarded = vec![0u8; wake_bytes.len() + lag_request_bytes.len()];
    w_in_rx.read_exact(&mut forwarded).await.unwrap();

    w_out_tx
        .write_all(&make_heard_frame_at(wake_bytes.len() as u64, &wake_bytes))
        .await
        .unwrap();

    tokio::time::sleep(Duration::from_millis(25)).await;
    rec_tx.write_all(&during_verify_bytes).await.unwrap();

    let outcome = tokio::time::timeout(Duration::from_secs(3), wake_task)
        .await
        .expect("wake should complete")
        .unwrap();
    let WakeOutcome::Woke {
        recorder,
        pre_roll,
        used_follow_up,
        ..
    } = outcome
    else {
        panic!("expected WakeOutcome::Woke");
    };
    assert!(!used_follow_up);
    assert!(
        pre_roll.starts_with(&lag_request_bytes),
        "post-wake bytes already sent to worker.stdin must be recovered from the lag tail"
    );

    rec_tx.write_all(&live_tail_bytes).await.unwrap();
    drop(rec_tx);

    let mut stitched = Vec::new();
    PreRollAudio::new(pre_roll, recorder)
        .read_to_end(&mut stitched)
        .await
        .unwrap();
    let mut expected = Vec::new();
    expected.extend_from_slice(&lag_request_bytes);
    expected.extend_from_slice(&during_verify_bytes);
    expected.extend_from_slice(&live_tail_bytes);
    assert_eq!(
        stitched, expected,
        "one-breath post-wake audio must stitch seamlessly across KWS lag, owner verify, and live stream"
    );
}

#[tokio::test]
async fn row_2513_rejected_voice_or_verify_timeout_zeroes_and_discards_post_wake_audio() {
    let stalled = DelayedVoice::new([(Duration::from_secs(10), VoiceMatch::Fits)]);
    let (mut tx, mut rx) = tokio::io::duplex(8_192);
    tx.write_all(&vec![0x77u8; 2_560]).await.unwrap();
    let stalled_ref: Arc<dyn CallerVoiceCheck> = stalled;
    let outcome = verify_wake_owner_voice(
        vec![0x10u8; 640],
        Zeroizing::new(vec![0x55u8; 1_280]),
        &mut rx,
        &stalled_ref,
        None,
        1_280,
        Duration::from_millis(100),
        Duration::from_millis(60),
    )
    .await;
    assert_eq!(outcome, VoiceGateOutcome::Rejected);

    let monitor = Arc::new(ScriptedSourceMonitor::new("mic", &["mic"]));
    let factory = Arc::new(ScriptedWorkerFactory::new());
    let voice = DelayedVoice::new([
        (Duration::from_millis(30), VoiceMatch::AnotherVoice),
        (Duration::from_millis(10), VoiceMatch::Fits),
    ]);
    let (mut rec_tx, rec_rx) = tokio::io::duplex(32_768);
    monitor.push_recorder(rec_rx);
    let (w_in_tx, mut w_in_rx) = tokio::io::duplex(32_768);
    let (mut w_out_tx, w_out_rx) = tokio::io::duplex(32_768);
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w_in_tx),
        stdout: w_out_rx,
        stdin_closed: Arc::new(AtomicBool::new(false)),
    });

    let monitor_task = Arc::clone(&monitor);
    let factory_task = Arc::clone(&factory);
    let voice_task: Arc<dyn CallerVoiceCheck> = voice;
    let wake_task = tokio::spawn(async move {
        let mut pinned = None;
        wait_for_wake(
            &mut pinned,
            monitor_task.as_ref(),
            factory_task.as_ref(),
            voice_task,
            fast_timings(),
            |_| {},
        )
        .await
    });

    w_out_tx.write_all(&READY_FRAME).await.unwrap();
    let stranger_wake = vec![0xA1u8; 1_280];
    let stranger_req = vec![0xA2u8; 1_280];
    rec_tx.write_all(&stranger_wake).await.unwrap();
    rec_tx.write_all(&stranger_req).await.unwrap();
    let mut drain = vec![0u8; 2_560];
    w_in_rx.read_exact(&mut drain).await.unwrap();
    w_out_tx
        .write_all(&make_heard_frame_at(1_280, &stranger_wake))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;

    let owner_wake = vec![0xB1u8; 1_280];
    let owner_req = vec![0xB2u8; 1_280];
    rec_tx.write_all(&owner_wake).await.unwrap();
    rec_tx.write_all(&owner_req).await.unwrap();
    let mut drain2 = vec![0u8; 2_560];
    w_in_rx.read_exact(&mut drain2).await.unwrap();
    w_out_tx
        .write_all(&make_heard_frame_at(2_560 + 1_280, &owner_wake))
        .await
        .unwrap();

    let WakeOutcome::Woke { pre_roll, .. } =
        tokio::time::timeout(Duration::from_secs(3), wake_task)
            .await
            .expect("second wake should succeed")
            .unwrap()
    else {
        panic!("expected Woke on owner trigger");
    };
    assert_eq!(pre_roll, owner_req);
    assert!(
        !pre_roll.contains(&0xA2),
        "rejected speaker audio must be discarded and never leak into a later wake"
    );
}

#[tokio::test]
async fn row_2513_post_wake_buffer_is_strictly_bounded_in_memory() {
    let voice = DelayedVoice::new([(Duration::from_millis(120), VoiceMatch::Fits)]);
    let (mut tx, mut rx) = tokio::io::duplex(MAX_POST_WAKE_BUFFER_BYTES + 32_768);
    let voice_ref: Arc<dyn CallerVoiceCheck> = voice;
    let writer = tokio::spawn(async move {
        let block = vec![0x3Cu8; 8_192];
        let mut sent = 0usize;
        while sent < MAX_POST_WAKE_BUFFER_BYTES + 24_576 {
            if tx.write_all(&block).await.is_err() {
                break;
            }
            sent += block.len();
        }
    });
    let outcome = verify_wake_owner_voice(
        vec![0x10u8; 640],
        Zeroizing::new(Vec::new()),
        &mut rx,
        &voice_ref,
        None,
        1_280,
        Duration::from_millis(100),
        Duration::from_secs(2),
    )
    .await;
    let _ = writer.await;
    let VoiceGateOutcome::Accepted { pre_roll, .. } = outcome else {
        panic!("expected Accepted");
    };
    assert!(
        pre_roll.len() <= MAX_POST_WAKE_BUFFER_BYTES,
        "post-wake buffer must never exceed MAX_POST_WAKE_BUFFER_BYTES, got {}",
        pre_roll.len()
    );
    assert_eq!(pre_roll.len() % 2, 0, "PCM sample alignment must hold");
}

#[tokio::test]
async fn row_2513_mic_lock_during_owner_verify_aborts_and_discards_buffered_audio() {
    let monitor = Arc::new(ScriptedSourceMonitor::new("mic", &["mic"]));
    let factory = Arc::new(ScriptedWorkerFactory::new());
    let voice = DelayedVoice::new([(Duration::from_secs(5), VoiceMatch::Fits)]);

    let (mut rec_tx, rec_rx) = tokio::io::duplex(8_192);
    monitor.push_recorder(rec_rx);
    let (w_in_tx, mut w_in_rx) = tokio::io::duplex(8_192);
    let (mut w_out_tx, w_out_rx) = tokio::io::duplex(8_192);
    let w_closed = Arc::new(AtomicBool::new(false));
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w_in_tx),
        stdout: w_out_rx,
        stdin_closed: Arc::clone(&w_closed),
    });

    let statuses: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let statuses_cb = Arc::clone(&statuses);
    let monitor_task = Arc::clone(&monitor);
    let factory_task = Arc::clone(&factory);
    let voice_task: Arc<dyn CallerVoiceCheck> = voice;
    let wake_task = tokio::spawn(async move {
        let mut pinned = None;
        wait_for_wake(
            &mut pinned,
            monitor_task.as_ref(),
            factory_task.as_ref(),
            voice_task,
            fast_timings(),
            move |status| statuses_cb.lock().unwrap().push(status),
        )
        .await
    });

    w_out_tx.write_all(&READY_FRAME).await.unwrap();
    rec_tx.write_all(&vec![0x11u8; 1_280]).await.unwrap();
    let mut drain = vec![0u8; 1_280];
    w_in_rx.read_exact(&mut drain).await.unwrap();
    w_out_tx
        .write_all(&make_heard_frame_at(640, &vec![0x11u8; 640]))
        .await
        .unwrap();

    tokio::time::sleep(Duration::from_millis(30)).await;
    monitor.set_sources(None, &[]);

    let lost_seen =
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if w_closed.load(Ordering::SeqCst)
                    && statuses.lock().unwrap().iter().any(|s| {
                        s.as_deref() == Some(WakePauseReason::PinnedMicrophoneLost.message())
                    })
                {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap_or(false);
    wake_task.abort();
    assert!(
        lost_seen,
        "microphone lock during owner verification must abort verify, close worker, and report PinnedMicrophoneLost"
    );
}

fn pcm_tone_bytes(freq_hz: f32, amp: f32, byte_len: usize) -> Vec<u8> {
    let samples = byte_len / 2;
    let mut out = Vec::with_capacity(samples * 2);
    for i in 0..samples {
        let phase = 2.0 * std::f32::consts::PI * freq_hz * (i as f32) / (SAMPLE_RATE as f32);
        let sample = (phase.sin() * amp).round().clamp(-32768.0, 32767.0) as i16;
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// Synthetic -65 dBFS Mic1 room noise (DC offset + 50 Hz mains hum) matching the phone's idle mic.
fn pcm_mic1_room_bytes(byte_len: usize) -> Vec<u8> {
    let samples = byte_len / 2;
    let mut out = Vec::with_capacity(samples * 2);
    for i in 0..samples {
        let dc = 13.0_f32;
        let hum = 18.0_f32
            * (2.0 * std::f32::consts::PI * 50.0 * (i as f32) / (SAMPLE_RATE as f32)).sin();
        let sample = (dc + hum).round().clamp(-32768.0, 32767.0) as i16;
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

struct RecordingScriptedVoice {
    answers: Mutex<VecDeque<(Duration, VoiceMatch)>>,
    seen: Mutex<Vec<Vec<u8>>>,
}

impl RecordingScriptedVoice {
    fn new(answers: impl IntoIterator<Item = (Duration, VoiceMatch)>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.into_iter().collect()),
            seen: Mutex::new(Vec::new()),
        })
    }

    fn seen(&self) -> Vec<Vec<u8>> {
        self.seen.lock().unwrap().clone()
    }
}

impl CallerVoiceCheck for RecordingScriptedVoice {
    fn compare(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
        self.seen.lock().unwrap().push(speech);
        let (delay, answer) = self
            .answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or((Duration::ZERO, VoiceMatch::AnotherVoice));
        Box::pin(async move {
            tokio::time::sleep(delay).await;
            Ok(answer)
        })
    }
}

#[tokio::test(start_paused = true)]
async fn row_2513_not_sure_waits_past_2500ms_pause_for_quiet_phone_speech() {
    let voice = RecordingScriptedVoice::new([
        (Duration::from_millis(600), VoiceMatch::NotSure),
        (Duration::from_millis(500), VoiceMatch::Fits),
    ]);
    let (mut tx, mut rx) = tokio::io::duplex(MAX_POST_WAKE_BUFFER_BYTES);

    let pause_room = pcm_mic1_room_bytes(BYTES_PER_SECOND * 5 / 2);
    let quiet_speech = pcm_tone_bytes(440.0, 260.0, BYTES_PER_SECOND);
    let speech_clone = quiet_speech.clone();
    let streamer = tokio::spawn(async move {
        for chunk in pause_room.chunks(VAD_FRAME_BYTES) {
            if tx.write_all(chunk).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for chunk in speech_clone.chunks(VAD_FRAME_BYTES) {
            if tx.write_all(chunk).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        std::future::pending::<()>().await;
    });

    let trigger = vec![0x2Au8; BYTES_PER_SECOND];
    let voice_ref: Arc<dyn CallerVoiceCheck> = voice.clone();
    let outcome = verify_wake_owner_voice(
        trigger.clone(),
        Zeroizing::new(Vec::new()),
        &mut rx,
        &voice_ref,
        Some(-70.0),
        EXTRA_VOICE_CHECK_BYTES,
        EXTRA_VOICE_CHECK_TIMEOUT,
        OWNER_VERIFY_TIMEOUT,
    )
    .await;
    streamer.abort();

    let VoiceGateOutcome::Accepted {
        pre_roll,
        used_follow_up,
    } = outcome
    else {
        panic!("expected Accepted after 2.5 s pause + quiet -45 dBFS speech");
    };
    assert!(used_follow_up);

    let seen = voice.seen();
    assert_eq!(seen.len(), 2, "Pass 1 + Pass 2 must both run");
    assert_eq!(seen[0].len(), trigger.len());
    assert_eq!(
        seen[1].len(),
        trigger.len() + EXTRA_VOICE_CHECK_BYTES,
        "Pass 2 must receive trigger + 0.5 s of active speech"
    );
    assert_eq!(
        &seen[1][trigger.len()..],
        &quiet_speech[..EXTRA_VOICE_CHECK_BYTES],
        "Pass 2 follow-up bytes must be the active speech after the pause, never pause silence"
    );
    assert!(
        pre_roll.len() <= FOLLOW_UP_PRE_ROLL_LEAD_BYTES + quiet_speech.len() + VAD_FRAME_BYTES * 2,
        "leading dead pause silence must be trimmed while keeping 0.4 s lead-in (got {} B)",
        pre_roll.len()
    );
    assert!(
        pre_roll
            .windows(EXTRA_VOICE_CHECK_BYTES)
            .any(|w| w == &quiet_speech[..EXTRA_VOICE_CHECK_BYTES]),
        "pre_roll must preserve the full spoken request after the pause"
    );
}

#[tokio::test(start_paused = true)]
async fn row_2513_not_sure_rejects_silence_and_stranger_after_pause() {
    let silence_voice = RecordingScriptedVoice::new([
        (Duration::from_millis(200), VoiceMatch::NotSure),
        (Duration::from_millis(200), VoiceMatch::Fits),
    ]);
    let (mut tx1, mut rx1) = tokio::io::duplex(MAX_POST_WAKE_BUFFER_BYTES);
    let room_5s = pcm_mic1_room_bytes(BYTES_PER_SECOND * 5);
    let s1 = tokio::spawn(async move {
        for chunk in room_5s.chunks(VAD_FRAME_BYTES) {
            if tx1.write_all(chunk).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let silence_ref: Arc<dyn CallerVoiceCheck> = silence_voice.clone();
    let outcome1 = verify_wake_owner_voice(
        vec![0x11u8; BYTES_PER_SECOND],
        Zeroizing::new(Vec::new()),
        &mut rx1,
        &silence_ref,
        Some(-70.0),
        EXTRA_VOICE_CHECK_BYTES,
        EXTRA_VOICE_CHECK_TIMEOUT,
        OWNER_VERIFY_TIMEOUT,
    )
    .await;
    s1.abort();
    assert_eq!(outcome1, VoiceGateOutcome::Rejected);
    assert_eq!(
        silence_voice.seen().len(),
        1,
        "pure room silence must never trigger Pass 2"
    );

    let stranger_voice = RecordingScriptedVoice::new([
        (Duration::from_millis(200), VoiceMatch::NotSure),
        (Duration::from_millis(200), VoiceMatch::AnotherVoice),
    ]);
    let (mut tx2, mut rx2) = tokio::io::duplex(MAX_POST_WAKE_BUFFER_BYTES);
    let pause_2s = pcm_mic1_room_bytes(BYTES_PER_SECOND * 2);
    let stranger_speech = pcm_tone_bytes(350.0, 260.0, BYTES_PER_SECOND);
    let s2 = tokio::spawn(async move {
        for chunk in pause_2s.chunks(VAD_FRAME_BYTES) {
            if tx2.write_all(chunk).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for chunk in stranger_speech.chunks(VAD_FRAME_BYTES) {
            if tx2.write_all(chunk).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let stranger_ref: Arc<dyn CallerVoiceCheck> = stranger_voice.clone();
    let outcome2 = verify_wake_owner_voice(
        vec![0x22u8; BYTES_PER_SECOND],
        Zeroizing::new(Vec::new()),
        &mut rx2,
        &stranger_ref,
        Some(-70.0),
        EXTRA_VOICE_CHECK_BYTES,
        EXTRA_VOICE_CHECK_TIMEOUT,
        OWNER_VERIFY_TIMEOUT,
    )
    .await;
    s2.abort();
    assert_eq!(outcome2, VoiceGateOutcome::Rejected);
    assert_eq!(stranger_voice.seen().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn row_2513_follow_up_tracker_buffers_odd_pipewire_reads_and_recovers_rising_room_noise() {
    let mut tracker = FollowUpSpeechTracker::new(None);
    let quiet_room = pcm_mic1_room_bytes(BYTES_PER_SECOND);
    for chunk in quiet_room.chunks(342) {
        tracker.observe_idle_pcm(chunk);
    }
    let quiet_floor = tracker
        .floor_dbfs()
        .expect("odd 342 B PipeWire reads must still observe room noise floor");
    assert!(
        quiet_floor < -68.0,
        "quiet Mic1 room HPF floor should be below -68 dBFS, got {quiet_floor:.1}"
    );

    let steady_fan = pcm_tone_bytes(440.0, 145.0, BYTES_PER_SECOND * 2);
    for chunk in steady_fan.chunks(342) {
        tracker.observe_idle_pcm(chunk);
    }
    let recovered_floor = tracker
        .floor_dbfs()
        .expect("recovered floor must stay observed");
    assert!(
        recovered_floor > -54.0 && recovered_floor < -46.0,
        "steady -50 dBFS ambient jump must recover floor near -50 dBFS (got {recovered_floor:.1})"
    );

    let voice = RecordingScriptedVoice::new([
        (Duration::from_millis(200), VoiceMatch::NotSure),
        (Duration::from_millis(200), VoiceMatch::Fits),
    ]);
    let (mut tx, mut rx) = tokio::io::duplex(MAX_POST_WAKE_BUFFER_BYTES);
    let fan_pause = pcm_tone_bytes(440.0, 145.0, BYTES_PER_SECOND * 2);
    let owner_speech = pcm_tone_bytes(660.0, 730.0, BYTES_PER_SECOND);
    let speech_copy = owner_speech.clone();
    let streamer = tokio::spawn(async move {
        for chunk in fan_pause.chunks(VAD_FRAME_BYTES) {
            if tx.write_all(chunk).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for chunk in speech_copy.chunks(VAD_FRAME_BYTES) {
            if tx.write_all(chunk).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        std::future::pending::<()>().await;
    });

    let trigger = vec![0x33u8; BYTES_PER_SECOND];
    let voice_ref: Arc<dyn CallerVoiceCheck> = voice.clone();
    let outcome = verify_wake_owner_voice(
        trigger.clone(),
        Zeroizing::new(Vec::new()),
        &mut rx,
        &voice_ref,
        Some(recovered_floor),
        EXTRA_VOICE_CHECK_BYTES,
        EXTRA_VOICE_CHECK_TIMEOUT,
        OWNER_VERIFY_TIMEOUT,
    )
    .await;
    streamer.abort();
    assert!(matches!(
        outcome,
        VoiceGateOutcome::Accepted {
            used_follow_up: true,
            ..
        }
    ));
    let seen = voice.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        &seen[1][trigger.len()..],
        &owner_speech[..EXTRA_VOICE_CHECK_BYTES],
        "Pass 2 must receive real speech after the -50 dBFS fan pause, not the fan noise"
    );
}

/// KWS pipe whose stdin returns `Poll::Pending` forever (simulating a stalled worker or full pipe).
struct StalledStdinKwsPipe {
    stdout: DuplexStream,
    stdin_closed: Arc<AtomicBool>,
    stdin_writer_impl: Option<PendingWriter>,
}

struct PendingWriter;

impl tokio::io::AsyncWrite for PendingWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        _buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::task::Poll::Pending
    }

    fn poll_flush(
        self: Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Pending
    }

    fn poll_shutdown(
        self: Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

impl KwsPipe for StalledStdinKwsPipe {
    fn stdin_writer(&mut self) -> Option<&mut (dyn AsyncWrite + Send + Unpin)> {
        self.stdin_writer_impl
            .as_mut()
            .map(|w| w as &mut (dyn AsyncWrite + Send + Unpin))
    }

    fn stdout_reader(&mut self) -> &mut (dyn AsyncRead + Send + Unpin) {
        &mut self.stdout
    }

    fn io_split(
        &mut self,
    ) -> (
        Option<&mut (dyn AsyncWrite + Send + Unpin)>,
        &mut (dyn AsyncRead + Send + Unpin),
    ) {
        (
            self.stdin_writer_impl
                .as_mut()
                .map(|w| w as &mut (dyn AsyncWrite + Send + Unpin)),
            &mut self.stdout,
        )
    }

    fn close_stdin(&mut self) {
        self.stdin_writer_impl = None;
        self.stdin_closed.store(true, Ordering::SeqCst);
    }
}

impl Drop for StalledStdinKwsPipe {
    fn drop(&mut self) {
        self.close_stdin();
    }
}

#[tokio::test]
async fn row_2513_stalled_kws_stdin_times_out_restarts_and_wakes_on_next_worker() {
    let monitor = Arc::new(ScriptedSourceMonitor::new("mic", &["mic"]));
    let factory = Arc::new(ScriptedWorkerFactory::new());
    let voice = ScriptedVoice::new([VoiceMatch::Fits]);

    let (mut rec1_tx, rec1_rx) = tokio::io::duplex(8_192);
    monitor.push_recorder(rec1_rx);
    let (mut w1_out_tx, w1_out_rx) = tokio::io::duplex(4_096);
    let w1_closed = Arc::new(AtomicBool::new(false));
    factory.push_pipe(StalledStdinKwsPipe {
        stdout: w1_out_rx,
        stdin_closed: Arc::clone(&w1_closed),
        stdin_writer_impl: Some(PendingWriter),
    });

    let (mut rec2_tx, rec2_rx) = tokio::io::duplex(8_192);
    monitor.push_recorder(rec2_rx);
    let (w2_in_tx, mut w2_in_rx) = tokio::io::duplex(8_192);
    let (mut w2_out_tx, w2_out_rx) = tokio::io::duplex(8_192);
    factory.push_pipe(DuplexKwsPipe {
        stdin: Some(w2_in_tx),
        stdout: w2_out_rx,
        stdin_closed: Arc::new(AtomicBool::new(false)),
    });

    let monitor_task = Arc::clone(&monitor);
    let factory_task = Arc::clone(&factory);
    let voice_task: Arc<dyn CallerVoiceCheck> = voice;
    let wake_task = tokio::spawn(async move {
        let mut pinned = None;
        wait_for_wake(
            &mut pinned,
            monitor_task.as_ref(),
            factory_task.as_ref(),
            voice_task,
            fast_timings(),
            |_| {},
        )
        .await
    });

    w1_out_tx.write_all(&READY_FRAME).await.unwrap();
    rec1_tx
        .write_all(&vec![0x11u8; VAD_FRAME_BYTES])
        .await
        .unwrap();

    let restarted = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if factory.starts.load(Ordering::SeqCst) >= 2 && w1_closed.load(Ordering::SeqCst) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or(false);
    assert!(
        restarted,
        "stalled KWS worker stdin write must time out, close worker 1, and start worker 2 (starts={})",
        factory.starts.load(Ordering::SeqCst)
    );

    w2_out_tx.write_all(&READY_FRAME).await.unwrap();
    let wake = vec![0x22u8; 640];
    let req = vec![0x33u8; 640];
    rec2_tx.write_all(&wake).await.unwrap();
    rec2_tx.write_all(&req).await.unwrap();
    let mut drain = vec![0u8; 1_280];
    w2_in_rx.read_exact(&mut drain).await.unwrap();
    w2_out_tx
        .write_all(&make_heard_frame_at(640, &wake))
        .await
        .unwrap();

    let WakeOutcome::Woke { pre_roll, .. } =
        tokio::time::timeout(Duration::from_secs(2), wake_task)
            .await
            .expect("worker 2 must wake after worker 1 stall recovery")
            .unwrap()
    else {
        panic!("expected Woke from worker 2");
    };
    assert_eq!(pre_roll, req);
}

#[tokio::test]
async fn row_2513_kws_pipe_drains_stdout_while_stdin_blocks_avoiding_deadlock() {
    let monitor = Arc::new(ScriptedSourceMonitor::new("mic", &["mic"]));
    let factory = Arc::new(ScriptedWorkerFactory::new());
    let voice = ScriptedVoice::new([VoiceMatch::Fits]);

    let (mut rec_tx, rec_rx) = tokio::io::duplex(8_192);
    monitor.push_recorder(rec_rx);
    let (mut w_out_tx, w_out_rx) = tokio::io::duplex(8_192);
    factory.push_pipe(StalledStdinKwsPipe {
        stdout: w_out_rx,
        stdin_closed: Arc::new(AtomicBool::new(false)),
        stdin_writer_impl: Some(PendingWriter),
    });

    let monitor_task = Arc::clone(&monitor);
    let factory_task = Arc::clone(&factory);
    let voice_task: Arc<dyn CallerVoiceCheck> = voice;
    let wake_task = tokio::spawn(async move {
        let mut pinned = None;
        wait_for_wake(
            &mut pinned,
            monitor_task.as_ref(),
            factory_task.as_ref(),
            voice_task,
            fast_timings(),
            |_| {},
        )
        .await
    });

    w_out_tx.write_all(&READY_FRAME).await.unwrap();
    let unread_req = vec![0x44u8; VAD_FRAME_BYTES];
    rec_tx.write_all(&unread_req).await.unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    let trigger = vec![0x10u8; 640];
    w_out_tx
        .write_all(&make_heard_frame_at(0, &trigger))
        .await
        .unwrap();

    let WakeOutcome::Woke { pre_roll, .. } =
        tokio::time::timeout(Duration::from_secs(2), wake_task)
            .await
            .expect("HRD0 on stdout must unblock a backpressured stdin write without deadlocking")
            .unwrap()
    else {
        panic!("expected Woke when HRD0 arrives during stdin backpressure");
    };
    assert_eq!(
        pre_roll, unread_req,
        "bytes not yet written to stdin when HRD0 arrived must be preserved in pre_roll"
    );
}
