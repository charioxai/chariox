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
        source_check_interval: Duration::from_millis(25),
        source_retry_interval: Duration::from_millis(25),
        extra_voice_bytes: 1_280,
        extra_voice_timeout: Duration::from_millis(500),
    }
}

fn make_heard_frame(pcm: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(8 + pcm.len());
    frame.extend_from_slice(&HEARD_FRAME);
    frame.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    frame.extend_from_slice(pcm);
    frame
}

#[tokio::test]
async fn row_1409_kws_framing_accepts_ready_and_heard_and_rejects_oversized() {
    let (mut writer, mut reader) = tokio::io::duplex(256);
    writer.write_all(&READY_FRAME).await.unwrap();
    read_ready_frame(&mut reader).await.unwrap();

    let payload = vec![0x11, 0x22, 0x33, 0x44];
    writer.write_all(&make_heard_frame(&payload)).await.unwrap();
    assert_eq!(read_heard_frame(&mut reader).await.unwrap(), Some(payload));

    // Reject oversized frame (> MAX_TRIGGER_PCM_BYTES).
    let mut bad = Vec::new();
    bad.extend_from_slice(&HEARD_FRAME);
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
        &mut rx1,
        &voice_ref,
        1_280,
        Duration::from_millis(200),
    )
    .await;
    assert_eq!(outcome, VoiceGateOutcome::Rejected);
    assert_eq!(impostor.seen_lengths(), vec![640]);

    // 2. Short wake word (`NotSure`) gathers follow-up speech strictly in memory, passes on
    // combined `[trigger, follow_up]`, and hands `follow_up` back as pre-roll ahead of live audio!
    let owner = ScriptedVoice::new([VoiceMatch::NotSure, VoiceMatch::Fits]);
    let (mut tx2, mut rx2) = tokio::io::duplex(4096);
    let follow_up_bytes = vec![0x42u8; 1_280];
    let live_tail_bytes = vec![0x99u8; 320];
    tx2.write_all(&follow_up_bytes).await.unwrap();
    tx2.write_all(&live_tail_bytes).await.unwrap();
    drop(tx2);

    let owner_ref: Arc<dyn CallerVoiceCheck> = owner.clone();
    let outcome = verify_wake_owner_voice(
        vec![0x10u8; 640],
        &mut rx2,
        &owner_ref,
        1_280,
        Duration::from_millis(500),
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
    assert_eq!(pre_roll, follow_up_bytes);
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
