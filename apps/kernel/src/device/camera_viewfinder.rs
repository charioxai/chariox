//! One capture pipeline per viewing session, streaming JPEGs in memory over stdout (`fdsink fd=1`).
//! Every start of a `libcamerasrc` stream makes auto exposure begin from dark (the first pictures are black), so a
//! viewfinder that started a pipeline for each picture showed a slide show of 2-3 s pictures. Keeping one pipeline
//! running and parsing its stdout JPEG stream into a 1-slot latest-frame `Condvar` buffer eliminates disk I/O, temp
//! folders, and 50 ms polling sleeps while preserving serialized teardown, idle reaping, mid-stream stall detection,
//! and Linux `PR_SET_PDEATHSIG(SIGINT)` orphan protection.
use super::camera_isp::{
    process_raw_rgb_photo_jpeg, process_raw_rgb_preview_jpeg, IspPipelineConfig, IspTemporalState,
};
use super::camera_linux::{stop_gracefully, LIBCAMERA_SETTLE_FRAMES};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Upper bound on a single viewfinder JPEG frame (2 MiB) so malformed stdout cannot grow memory unboundedly.
const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
/// Maximum age of an already-settled viewfinder frame eligible for immediate Zero-Shutter-Lag capture.
const ZSL_FRESHNESS_WINDOW: Duration = Duration::from_millis(500);

#[derive(Default)]
struct FrameSlot {
    /// Total frames parsed since stream start; frames 1..=LIBCAMERA_SETTLE_FRAMES are skipped.
    total_frames: u64,
    /// Monotonic sequence number of the latest settled frame (`>= 1` once settled).
    settled_seq: u64,
    /// Timestamp when the current `settled_seq` frame arrived.
    settled_at: Option<Instant>,
    /// Latest settled preview JPEG bytes (fast <=360x640 on OnePlus 6 RawRgbIsp).
    bytes: Option<Arc<Vec<u8>>>,
    /// Latest settled raw RGB buffer + ISP config/EMA state for on-demand full-resolution ZSL shutter.
    latest_raw: Option<(Arc<Vec<u8>>, IspPipelineConfig, IspTemporalState)>,
    /// True once stdout reaches EOF or the session shuts down.
    closed: bool,
}

type SharedFrameBuffer = Arc<(Mutex<FrameSlot>, Condvar)>;

struct Session {
    id: u64,
    key: String,
    frames: SharedFrameBuffer,
    last_asked: Arc<Mutex<Instant>>,
    exited: Arc<AtomicBool>,
    last_delivered_seq: u64,
    last_zsl_seq: u64,
    stop_tx: mpsc::SyncSender<()>,
    owner: Option<JoinHandle<()>>,
}

impl Session {
    /// Signal the session owner thread to stop the pipeline (interrupt first, kill after grace) and wait until
    /// teardown completes so the sensor is free before any caller proceeds.
    fn shut_down(mut self) {
        let _ = self.stop_tx.try_send(());
        if let Some(owner) = self.owner.take() {
            let _ = owner.join();
        }
    }
}

/// How the viewfinder child's stdout stream is framed and converted into JPEG bytes.
#[derive(Debug, Clone)]
pub(crate) enum StreamMode {
    /// Standard camera: `gst-launch-1.0` emits complete JPEGs over stdout (`jpegenc ! fdsink fd=1`).
    Jpeg,
    /// Uncalibrated OnePlus 6 sensor: `gst-launch-1.0` streams native raw `RGB24` frames over stdout
    /// (`video/x-raw,format=RGB,width=W,height=H ! fdsink fd=1`), processed in memory by `camera_isp`.
    RawRgbIsp(IspPipelineConfig),
}

#[derive(Debug)]
pub(crate) enum StreamFailure {
    /// No fresh settled picture arrived in time (either at startup or after a mid-stream stall).
    Stalled,
    /// The pipeline ended or could not start; what it said, for the log.
    Failed(String),
}

pub(crate) struct ViewfinderStream {
    slot: Mutex<Option<Session>>,
    next_id: AtomicU64,
    idle: Duration,
}

impl ViewfinderStream {
    pub(crate) fn new(idle: Duration) -> Self {
        Self {
            slot: Mutex::new(None),
            next_id: AtomicU64::new(1),
            idle,
        }
    }

    /// True when a viewfinder pipeline is currently running and has not exited.
    pub(crate) fn is_running(&self) -> bool {
        self.slot.lock().ok().is_some_and(|slot| {
            slot.as_ref()
                .is_some_and(|s| !s.exited.load(Ordering::Acquire))
        })
    }

    /// Non-blocking fast path: if a session for `key` is already running and has a settled frame newer than the
    /// last delivered frame, return it immediately with zero blocking thread dispatch or buffer copy.
    pub(crate) fn try_take_ready(&self, key: &str) -> Option<Arc<Vec<u8>>> {
        let mut slot = self.slot.lock().ok()?;
        let session = slot
            .as_mut()
            .filter(|s| s.key == key && !s.exited.load(Ordering::Acquire))?;
        touch_asked(&session.last_asked);
        let (lock, _) = &*session.frames;
        let guard = lock.lock().ok()?;
        if guard.settled_seq > session.last_delivered_seq {
            if let Some(bytes) = guard.bytes.as_ref().map(Arc::clone) {
                let seq = guard.settled_seq;
                drop(guard);
                session.last_delivered_seq = seq;
                return Some(bytes);
            }
        }
        None
    }

    /// Start the viewfinder pipeline for `key` in the background without waiting for `LIBCAMERA_SETTLE_FRAMES`,
    /// so sensor startup and auto-exposure settle overlap with UI/RPC work after Camera open or shutter capture.
    pub(crate) fn warm(&self, key: &str, build_command: impl FnOnce() -> (Command, StreamMode)) {
        let Ok(mut slot) = self.slot.lock() else {
            return;
        };
        let _ = self.ensure_session_locked(&mut slot, key, build_command);
    }

    fn ensure_session_locked(
        &self,
        slot: &mut Option<Session>,
        key: &str,
        build_command: impl FnOnce() -> (Command, StreamMode),
    ) -> Result<(), StreamFailure> {
        let running = slot
            .as_ref()
            .is_some_and(|s| s.key == key && !s.exited.load(Ordering::Acquire));
        if !running {
            if let Some(old) = slot.take() {
                old.shut_down();
            }
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let (mut cmd, mode) = build_command();
            cmd.stdout(Stdio::piped()).stderr(Stdio::null());
            configure_pdeathsig(&mut cmd);
            let frames: SharedFrameBuffer =
                Arc::new((Mutex::new(FrameSlot::default()), Condvar::new()));
            let last_asked = Arc::new(Mutex::new(Instant::now()));
            let exited = Arc::new(AtomicBool::new(false));
            let (stop_tx, stop_rx) = mpsc::sync_channel(1);
            let (ready_tx, ready_rx) = mpsc::sync_channel(1);
            let owner = spawn_session_owner(
                (cmd, mode),
                Arc::clone(&frames),
                Arc::clone(&last_asked),
                Arc::clone(&exited),
                self.idle,
                stop_rx,
                ready_tx,
            )?;
            match ready_rx.recv() {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    let _ = owner.join();
                    return Err(StreamFailure::Failed(error.to_string()));
                }
                Err(_) => {
                    let _ = owner.join();
                    return Err(StreamFailure::Failed(
                        "viewfinder owner thread exited before spawn".into(),
                    ));
                }
            }
            *slot = Some(Session {
                id,
                key: key.to_owned(),
                frames,
                last_asked,
                exited,
                last_delivered_seq: 0,
                last_zsl_seq: 0,
                stop_tx,
                owner: Some(owner),
            });
        }
        Ok(())
    }

    /// The newest settled JPEG frame newer than the last one delivered by this session, starting a session
    /// (`build_command` returns the `gst-launch-1.0` command and stdout stream mode) when none runs for `key`.
    pub(crate) fn latest_picture(
        &self,
        key: &str,
        build_command: impl FnOnce() -> (Command, StreamMode),
        timeout: Duration,
    ) -> Result<Arc<Vec<u8>>, StreamFailure> {
        let (session_id, frames, last_asked, prev_seq) = {
            let mut slot = self
                .slot
                .lock()
                .map_err(|_| StreamFailure::Failed("viewfinder lock poisoned".into()))?;
            self.ensure_session_locked(&mut slot, key, build_command)?;
            let session = slot.as_mut().expect("the session was just started");
            touch_asked(&session.last_asked);
            (
                session.id,
                Arc::clone(&session.frames),
                Arc::clone(&session.last_asked),
                session.last_delivered_seq,
            )
        };

        let deadline = Instant::now() + timeout;
        let (lock, condvar) = &*frames;
        let mut guard = lock
            .lock()
            .map_err(|_| StreamFailure::Failed("viewfinder frame lock poisoned".into()))?;
        loop {
            touch_asked(&last_asked);
            if guard.settled_seq > prev_seq {
                if let Some(bytes) = guard.bytes.as_ref().map(Arc::clone) {
                    let seq = guard.settled_seq;
                    drop(guard);
                    if let Ok(mut slot) = self.slot.lock() {
                        if let Some(session) = slot.as_mut().filter(|s| s.id == session_id) {
                            session.last_delivered_seq = seq;
                        }
                    }
                    return Ok(bytes);
                }
            }
            if guard.closed {
                drop(guard);
                self.stop_session(session_id);
                return Err(StreamFailure::Failed(
                    "the capture pipeline ended without a picture".into(),
                ));
            }
            let now = Instant::now();
            if now >= deadline {
                drop(guard);
                self.stop_session(session_id);
                return Err(StreamFailure::Stalled);
            }
            // Wake periodically (up to 250 ms) to refresh `last_asked` so a long startup/stall wait is never
            // preempted by the 5 s idle reaper before `deadline`.
            let wait = (deadline - now).min(Duration::from_millis(250));
            let (next_guard, _) = condvar
                .wait_timeout(guard, wait)
                .map_err(|_| StreamFailure::Failed("viewfinder frame lock poisoned".into()))?;
            guard = next_guard;
        }
    }

    /// Zero-Shutter-Lag photo grab from an already-running viewfinder session matching `key`.
    /// Returns `None` when no live session matches `key` so the caller can fall back to a dedicated capture pipeline.
    /// When a fresh settled frame (`< ZSL_FRESHNESS_WINDOW`) newer than the previous ZSL capture is already present,
    /// it returns immediately without stopping or restarting the pipeline; otherwise it waits for the next settled frame.
    pub(crate) fn capture_zsl(
        &self,
        key: &str,
        timeout: Duration,
    ) -> Option<Result<Arc<Vec<u8>>, StreamFailure>> {
        let (session_id, frames, last_asked, prev_zsl_seq) = {
            let slot = self.slot.lock().ok()?;
            let session = slot
                .as_ref()
                .filter(|s| s.key == key && !s.exited.load(Ordering::Acquire))?;
            touch_asked(&session.last_asked);
            (
                session.id,
                Arc::clone(&session.frames),
                Arc::clone(&session.last_asked),
                session.last_zsl_seq,
            )
        };

        let deadline = Instant::now() + timeout;
        let (lock, condvar) = &*frames;
        let mut guard = match lock.lock() {
            Ok(guard) => guard,
            Err(_) => {
                return Some(Err(StreamFailure::Failed(
                    "viewfinder frame lock poisoned".into(),
                )));
            }
        };
        // If a cached settled frame is older than `ZSL_FRESHNESS_WINDOW`, wait for a newer frame so shutter
        // never saves a stale image from before the user aimed the camera.
        let stale_floor = if guard.settled_seq > 0
            && guard
                .settled_at
                .is_none_or(|at| at.elapsed() >= ZSL_FRESHNESS_WINDOW)
        {
            guard.settled_seq
        } else {
            0
        };
        let min_seq = prev_zsl_seq.max(stale_floor);

        loop {
            touch_asked(&last_asked);
            if guard.settled_seq > min_seq {
                let raw_snapshot = guard.latest_raw.clone();
                let preview_bytes = guard.bytes.as_ref().map(Arc::clone);
                if raw_snapshot.is_some() || preview_bytes.is_some() {
                    let seq = guard.settled_seq;
                    drop(guard);
                    if let Ok(mut slot) = self.slot.lock() {
                        if let Some(session) = slot.as_mut().filter(|s| s.id == session_id) {
                            session.last_zsl_seq = seq;
                        }
                    }
                    // On RawRgbIsp sessions, run full-resolution ISP + JPEG strictly on shutter tap,
                    // never on every viewfinder frame, while reusing the live stream with zero teardown.
                    if let Some((raw, cfg, mut isp_state)) = raw_snapshot {
                        if let Some(full_jpeg) =
                            process_raw_rgb_photo_jpeg(raw.as_ref(), &cfg, &mut isp_state)
                        {
                            return Some(Ok(Arc::new(full_jpeg)));
                        }
                    }
                    if let Some(bytes) = preview_bytes {
                        return Some(Ok(bytes));
                    }
                    return Some(Err(StreamFailure::Failed(
                        "failed to encode captured camera frame".into(),
                    )));
                }
            }
            if guard.closed {
                drop(guard);
                self.stop_session(session_id);
                return Some(Err(StreamFailure::Failed(
                    "the viewfinder pipeline ended before a ZSL frame arrived".into(),
                )));
            }
            let now = Instant::now();
            if now >= deadline {
                drop(guard);
                self.stop_session(session_id);
                return Some(Err(StreamFailure::Stalled));
            }
            let wait = (deadline - now).min(Duration::from_millis(250));
            let Ok((next_guard, _)) = condvar.wait_timeout(guard, wait) else {
                return Some(Err(StreamFailure::Failed(
                    "viewfinder frame lock poisoned".into(),
                )));
            };
            guard = next_guard;
        }
    }

    /// Close only the session matching `id`, keeping `self.slot` held across teardown so no replacement pipeline
    /// can open the camera until the prior child has exited and been reaped.
    fn stop_session(&self, id: u64) {
        let Ok(mut slot) = self.slot.lock() else {
            return;
        };
        if slot.as_ref().is_some_and(|session| session.id == id) {
            if let Some(session) = slot.take() {
                session.shut_down();
            }
        }
    }

    /// Close the active pipeline, if one runs: before a photo or a video takes the camera, when switching to a
    /// non-stream camera, when the viewfinder closes, or on kernel shutdown. Holds `self.slot` across teardown so
    /// callers never race a still-closing `libcamerasrc` process.
    pub(crate) fn stop(&self) {
        let Ok(mut slot) = self.slot.lock() else {
            return;
        };
        if let Some(session) = slot.take() {
            session.shut_down();
        }
    }
}

impl Drop for ViewfinderStream {
    fn drop(&mut self) {
        self.stop();
    }
}

fn touch_asked(last_asked: &Mutex<Instant>) {
    if let Ok(mut ts) = last_asked.lock() {
        *ts = Instant::now();
    }
}

fn mark_frames_closed(frames: &SharedFrameBuffer) {
    let (lock, condvar) = &**frames;
    if let Ok(mut guard) = lock.lock() {
        guard.closed = true;
    }
    condvar.notify_all();
}

/// Bind `PR_SET_PDEATHSIG(SIGINT)` on Linux so a kernel crash (`SIGKILL`/OOM/panic) or unexpected exec ends the
/// persistent `gst-launch-1.0` child cleanly instead of leaving it holding libcamera. Must be spawned from the
/// dedicated session-lived thread (never a transient Tokio `spawn_blocking` worker).
fn configure_pdeathsig(cmd: &mut Command) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        let parent_pid = unsafe { libc::getpid() };
        // SAFETY: async-signal-safe `prctl` and `getppid` only before exec.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGINT) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent_pid {
                    libc::_exit(1);
                }
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cmd;
}

/// Spawn a session-lived owner thread that spawns `cmd`, feeds its stdout JPEG stream into `frames`, monitors it
/// for stop requests, idle timeout, or early exit, and owns `stop_gracefully`. Only this thread ever touches `Child`.
fn spawn_session_owner(
    (mut cmd, mode): (Command, StreamMode),
    frames: SharedFrameBuffer,
    last_asked: Arc<Mutex<Instant>>,
    exited: Arc<AtomicBool>,
    idle: Duration,
    stop_rx: mpsc::Receiver<()>,
    ready_tx: mpsc::SyncSender<std::io::Result<()>>,
) -> Result<JoinHandle<()>, StreamFailure> {
    std::thread::Builder::new()
        .name("camera-viewfinder".into())
        .spawn(move || {
            let mut child = match cmd.spawn() {
                Ok(child) => {
                    let _ = ready_tx.send(Ok(()));
                    child
                }
                Err(error) => {
                    mark_frames_closed(&frames);
                    exited.store(true, Ordering::Release);
                    let _ = ready_tx.send(Err(error));
                    return;
                }
            };
            let reader = child.stdout.take().map(|stdout| {
                let reader_frames = Arc::clone(&frames);
                std::thread::Builder::new()
                    .name("camera-viewfinder-reader".into())
                    .spawn(move || match mode {
                        StreamMode::Jpeg => pump_jpeg_stdout(stdout, reader_frames),
                        StreamMode::RawRgbIsp(cfg) => {
                            pump_raw_rgb_stdout(stdout, reader_frames, cfg)
                        }
                    })
                    .ok()
            });
            let mut already_exited = false;
            loop {
                match stop_rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if matches!(child.try_wait(), Ok(Some(_))) {
                            already_exited = true;
                            break;
                        }
                        let is_idle = last_asked
                            .lock()
                            .map(|ts| ts.elapsed() >= idle)
                            .unwrap_or(true);
                        if is_idle {
                            break;
                        }
                    }
                }
            }
            if !already_exited {
                stop_gracefully(&mut child);
            }
            if let Some(Some(handle)) = reader {
                let _ = handle.join();
            }
            // Fallback in case the reader thread failed to spawn; normal EOF already marks frames closed.
            mark_frames_closed(&frames);
            exited.store(true, Ordering::Release);
        })
        .map_err(|error| StreamFailure::Failed(error.to_string()))
}

fn publish_settled_jpeg(frames: &SharedFrameBuffer, jpeg: Vec<u8>) {
    let (lock, condvar) = &**frames;
    if let Ok(mut guard) = lock.lock() {
        guard.total_frames = guard.total_frames.saturating_add(1);
        if guard.total_frames >= u64::from(LIBCAMERA_SETTLE_FRAMES) {
            guard.settled_seq = guard.settled_seq.saturating_add(1);
            guard.settled_at = Some(Instant::now());
            guard.bytes = Some(Arc::new(jpeg));
            condvar.notify_all();
        }
    }
}

fn pump_jpeg_stdout(mut stdout: impl Read, frames: SharedFrameBuffer) {
    let mut extractor = JpegFrameExtractor::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        match stdout.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                extractor.push(&chunk[..n], |jpeg| publish_settled_jpeg(&frames, jpeg));
            }
        }
    }
    mark_frames_closed(&frames);
}

/// Accumulating-deadline preview frame pacer preserving fractional phase across sensor arrivals so
/// 22 fps (`45 ms`) input encodes at ~16 fps and 15–16 fps input never drops frames due to encode time.
struct PreviewPacer {
    interval: Duration,
    next_due: Option<Instant>,
}

impl PreviewPacer {
    fn new(interval: Duration) -> Self {
        Self {
            interval,
            next_due: None,
        }
    }

    fn should_encode(&mut self, arrived_at: Instant) -> bool {
        match self.next_due {
            None => {
                self.next_due = Some(arrived_at + self.interval);
                true
            }
            Some(due) if arrived_at < due => false,
            Some(due) => {
                let advanced = due + self.interval;
                // Preserve bounded 1-interval credit under V4L2/pipe jitter so 15 fps +-5 ms never
                // phase-locks to half rate; only snap forward after a real (>2-interval) stall.
                self.next_due = Some(if arrived_at > advanced + self.interval {
                    arrived_at + self.interval
                } else {
                    advanced.max(arrived_at)
                });
                true
            }
        }
    }
}

fn pump_raw_rgb_stdout(mut stdout: impl Read, frames: SharedFrameBuffer, cfg: IspPipelineConfig) {
    let frame_bytes = cfg.raw_frame_bytes();
    if frame_bytes == 0 {
        mark_frames_closed(&frames);
        return;
    }
    let mut spare_raw = Arc::new(vec![0u8; frame_bytes]);
    let mut preview_rgb_scratch = Vec::new();
    let mut isp_state = IspTemporalState::default();
    let mut seen_frames = 0u64;
    // Cap preview ISP/JPEG rate at ~16 fps using an accumulating deadline anchored to frame arrival
    // so 22 fps sensors hold ~16 fps (not 11 fps) while still refreshing `latest_raw` for ZSL shutter taps.
    const MIN_PREVIEW_INTERVAL: Duration = Duration::from_millis(62);
    let mut pacer = PreviewPacer::new(MIN_PREVIEW_INTERVAL);
    loop {
        let buf = Arc::make_mut(&mut spare_raw);
        if stdout.read_exact(buf).is_err() {
            break;
        }
        let arrived_at = Instant::now();
        seen_frames = seen_frames.saturating_add(1);
        if seen_frames < u64::from(LIBCAMERA_SETTLE_FRAMES) {
            let (lock, _) = &*frames;
            if let Ok(mut guard) = lock.lock() {
                guard.total_frames = seen_frames;
            }
            continue;
        }
        if !pacer.should_encode(arrived_at) {
            let (lock, _) = &*frames;
            if let Ok(mut guard) = lock.lock() {
                guard.total_frames = seen_frames;
                let prev =
                    guard
                        .latest_raw
                        .replace((Arc::clone(&spare_raw), cfg, isp_state.clone()));
                drop(guard);
                if let Some((old_arc, _, _)) = prev {
                    spare_raw = old_arc;
                }
            }
            continue;
        }
        if let Some(jpeg) = process_raw_rgb_preview_jpeg(
            spare_raw.as_ref(),
            &cfg,
            &mut isp_state,
            &mut preview_rgb_scratch,
        ) {
            let (lock, condvar) = &*frames;
            if let Ok(mut guard) = lock.lock() {
                guard.total_frames = seen_frames;
                guard.settled_seq = guard.settled_seq.saturating_add(1);
                guard.settled_at = Some(Instant::now());
                guard.bytes = Some(Arc::new(jpeg));
                let prev =
                    guard
                        .latest_raw
                        .replace((Arc::clone(&spare_raw), cfg, isp_state.clone()));
                drop(guard);
                // Recycle the previous raw buffer when no ZSL shutter holds it (zero steady-state alloc).
                if let Some((old_arc, _, _)) = prev {
                    spare_raw = old_arc;
                }
                condvar.notify_all();
            }
        }
    }
    mark_frames_closed(&frames);
}

/// Incremental ITU-T T.81 JPEG frame extractor over an unframed byte stream (`jpegenc ! fdsink fd=1`).
/// Walks marker segment lengths before `SOS` (`0xFF 0xDA`) so `0xFF 0xD9` inside APP/EXIF segments never splits a
/// frame prematurely, and respects `0xFF 0x00` byte-stuffing inside entropy-coded scan data until real `EOI`.
pub(crate) struct JpegFrameExtractor {
    buf: Vec<u8>,
    cursor: usize,
    in_scan: bool,
}

impl JpegFrameExtractor {
    pub(crate) fn new() -> Self {
        Self {
            buf: Vec::new(),
            cursor: 0,
            in_scan: false,
        }
    }

    pub(crate) fn push(&mut self, data: &[u8], mut on_frame: impl FnMut(Vec<u8>)) {
        self.buf.extend_from_slice(data);
        loop {
            if self.buf.len() > MAX_FRAME_BYTES {
                // Drop corrupt/oversized stream data and resync on the next SOI.
                self.buf.clear();
                self.cursor = 0;
                self.in_scan = false;
                return;
            }
            // Locate SOI (0xFF 0xD8) when starting a frame.
            if self.cursor == 0 {
                let Some(soi) = self.buf.windows(2).position(|w| w == [0xFF, 0xD8]) else {
                    if self.buf.last() == Some(&0xFF) {
                        self.buf.drain(..self.buf.len().saturating_sub(1));
                    } else {
                        self.buf.clear();
                    }
                    return;
                };
                if soi > 0 {
                    self.buf.drain(..soi);
                }
                self.cursor = 2;
                self.in_scan = false;
            }

            if !self.in_scan {
                // Skip any fill 0xFF bytes and parse the next marker.
                while self.cursor < self.buf.len() && self.buf[self.cursor] != 0xFF {
                    self.cursor += 1;
                }
                while self.cursor + 1 < self.buf.len()
                    && self.buf[self.cursor] == 0xFF
                    && self.buf[self.cursor + 1] == 0xFF
                {
                    self.cursor += 1;
                }
                if self.cursor + 1 >= self.buf.len() {
                    return;
                }
                let marker = self.buf[self.cursor + 1];
                match marker {
                    // EOI: emit complete JPEG frame.
                    0xD9 => {
                        let end = self.cursor + 2;
                        let frame: Vec<u8> = self.buf.drain(..end).collect();
                        self.cursor = 0;
                        self.in_scan = false;
                        on_frame(frame);
                    }
                    // Standalone markers without length field (TEM, RST0..7, SOI, stuffed 0x00).
                    0x00 | 0x01 | 0xD0..=0xD8 => {
                        self.cursor += 2;
                    }
                    // Start of Scan: skip header, then enter entropy-coded scan mode.
                    0xDA => {
                        if self.cursor + 3 >= self.buf.len() {
                            return;
                        }
                        let len = u16::from_be_bytes([
                            self.buf[self.cursor + 2],
                            self.buf[self.cursor + 3],
                        ]) as usize;
                        if len < 2 {
                            self.buf.drain(..2);
                            self.cursor = 0;
                            continue;
                        }
                        if self.cursor + 2 + len > self.buf.len() {
                            return;
                        }
                        self.cursor += 2 + len;
                        self.in_scan = true;
                    }
                    // All other markers carry a 2-byte big-endian length (including the length bytes).
                    _ => {
                        if self.cursor + 3 >= self.buf.len() {
                            return;
                        }
                        let len = u16::from_be_bytes([
                            self.buf[self.cursor + 2],
                            self.buf[self.cursor + 3],
                        ]) as usize;
                        if len < 2 {
                            self.buf.drain(..2);
                            self.cursor = 0;
                            continue;
                        }
                        if self.cursor + 2 + len > self.buf.len() {
                            return;
                        }
                        self.cursor += 2 + len;
                    }
                }
            } else {
                // Inside entropy-coded scan data: scan for 0xFF followed by a non-zero, non-RST marker.
                let mut found_marker = false;
                while self.cursor + 1 < self.buf.len() {
                    if self.buf[self.cursor] != 0xFF {
                        self.cursor += 1;
                        continue;
                    }
                    let next = self.buf[self.cursor + 1];
                    match next {
                        // Stuffed 0xFF byte or restart marker: stays inside scan data.
                        0x00 | 0xD0..=0xD7 => {
                            self.cursor += 2;
                        }
                        // Fill 0xFF byte: advance by 1 and re-check.
                        0xFF => {
                            self.cursor += 1;
                        }
                        // Real marker (EOI or another scan/header): exit scan mode and let marker parser handle it.
                        _ => {
                            self.in_scan = false;
                            found_marker = true;
                            break;
                        }
                    }
                }
                if !found_marker {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_jpeg_with_app_and_scan(app_payload: &[u8], scan_payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8]; // SOI
                                        // APP1 segment
        out.extend_from_slice(&[0xFF, 0xE1]);
        let app_len = (app_payload.len() + 2) as u16;
        out.extend_from_slice(&app_len.to_be_bytes());
        out.extend_from_slice(app_payload);
        // SOS segment (minimal 2-byte length)
        out.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02]);
        out.extend_from_slice(scan_payload);
        out.extend_from_slice(&[0xFF, 0xD9]); // EOI
        out
    }

    #[test]
    fn extractor_handles_chunked_jpegs_embedded_eoi_in_exif_and_byte_stuffing() {
        // Embed literal 0xFF 0xD9 inside APP1 (EXIF) and stuffed 0xFF 0x00 inside scan data.
        let frame1 =
            make_jpeg_with_app_and_scan(&[0x11, 0xFF, 0xD9, 0x22], &[0xAA, 0xFF, 0x00, 0xBB]);
        let frame2 = make_jpeg_with_app_and_scan(&[0x33], &[0xCC, 0xFF, 0xD0, 0xDD]);
        let mut stream = vec![0x00, 0x99, 0xFF]; // leading garbage
        stream.extend_from_slice(&frame1);
        stream.extend_from_slice(&frame2);

        // Feed 3 bytes at a time to exercise every boundary condition.
        let mut extractor = JpegFrameExtractor::new();
        let mut got = Vec::new();
        for chunk in stream.chunks(3) {
            extractor.push(chunk, |f| got.push(f));
        }
        assert_eq!(got, vec![frame1, frame2]);
    }

    #[test]
    fn preview_pacer_preserves_at_least_15_fps_on_22_fps_and_15_fps_cadences() {
        let base = Instant::now();
        let interval = Duration::from_millis(62);

        // 22 fps input (45.455 ms period over 10 s = 220 frames) must hold >= 15 fps (~16.1 fps),
        // never halving to ~11 fps from encode-completion reset aliasing.
        let mut pacer_22 = PreviewPacer::new(interval);
        let encoded_22 = (0..220u64)
            .filter(|&i| pacer_22.should_encode(base + Duration::from_micros(i * 45_455)))
            .count();
        assert!(
            (150..=170).contains(&encoded_22),
            "expected ~16 fps (150..=170 over 10 s) on 22 fps input, got {encoded_22}"
        );

        // 15.5 fps input (64.516 ms period over 10 s = 155 frames) must pass every frame through.
        let mut pacer_15 = PreviewPacer::new(interval);
        let encoded_15 = (0..155u64)
            .filter(|&i| pacer_15.should_encode(base + Duration::from_micros(i * 64_516)))
            .count();
        assert_eq!(encoded_15, 155, "15.5 fps sensor should drop zero frames");

        // 15 fps input (66.667 ms period) with alternating +-5 ms V4L2/pipe jitter must keep all 150 frames
        // instead of phase-locking to ~8 fps across a discontinuous deadline snap.
        let mut pacer_15_jitter = PreviewPacer::new(interval);
        let encoded_15_jitter = (0..150u64)
            .filter(|&i| {
                let nom_us = i * 66_667;
                let t_us = if i == 0 {
                    0
                } else if i % 2 == 1 {
                    nom_us + 5_000
                } else {
                    nom_us - 5_000
                };
                pacer_15_jitter.should_encode(base + Duration::from_micros(t_us))
            })
            .count();
        assert_eq!(
            encoded_15_jitter, 150,
            "15 fps +-5 ms jitter should keep all 150 frames, got {encoded_15_jitter}"
        );

        // 22 fps input with alternating +-15 ms jitter must still hold >= 15 fps over 10 s.
        let mut pacer_22_jitter = PreviewPacer::new(interval);
        let encoded_22_jitter = (0..220u64)
            .filter(|&i| {
                let nom_us = i * 45_455;
                let t_us = if i == 0 {
                    0
                } else if i % 2 == 1 {
                    nom_us + 15_000
                } else {
                    nom_us - 15_000
                };
                pacer_22_jitter.should_encode(base + Duration::from_micros(t_us))
            })
            .count();
        assert!(
            (150..=170).contains(&encoded_22_jitter),
            "22 fps +-15 ms jitter should hold >= 15 fps (150..=170 over 10 s), got {encoded_22_jitter}"
        );

        // 30 fps input (33.333 ms period over 10 s = 300 frames) caps smoothly near ~16 fps.
        let mut pacer_30 = PreviewPacer::new(interval);
        let encoded_30 = (0..300u64)
            .filter(|&i| pacer_30.should_encode(base + Duration::from_micros(i * 33_333)))
            .count();
        assert!(
            (150..=170).contains(&encoded_30),
            "expected ~16 fps on 30 fps input, got {encoded_30}"
        );

        // After a long stall (500 ms), resume cleanly without encoding a back-to-back burst.
        let mut pacer_stall = PreviewPacer::new(interval);
        assert!(pacer_stall.should_encode(base));
        assert!(pacer_stall.should_encode(base + Duration::from_millis(500)));
        assert!(!pacer_stall.should_encode(base + Duration::from_millis(520)));
    }
}
