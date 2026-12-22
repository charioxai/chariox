//! One capture pipeline per viewing session, streaming JPEGs in memory over stdout (`fdsink fd=1`).
//! Every start of a `libcamerasrc` stream makes auto exposure begin from dark (the first pictures are black), so a
//! viewfinder that started a pipeline for each picture showed a slide show of 2-3 s pictures. Keeping one pipeline
//! running and parsing its stdout JPEG stream into a 1-slot latest-frame `Condvar` buffer eliminates disk I/O, temp
//! folders, and 50 ms polling sleeps while preserving serialized teardown, idle reaping, mid-stream stall detection,
//! and Linux `PR_SET_PDEATHSIG(SIGINT)` orphan protection.
use super::camera_linux::{stop_gracefully, LIBCAMERA_SETTLE_FRAMES};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Upper bound on a single viewfinder JPEG frame (2 MiB) so malformed stdout cannot grow memory unboundedly.
const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
/// Maximum age of an already-settled viewfinder ZSL frame eligible for immediate Zero-Shutter-Lag capture.
const ZSL_FRESHNESS_WINDOW: Duration = Duration::from_millis(750);

#[derive(Default)]
struct FrameSlot {
    /// Total preview JPEGs parsed since stream start; frames 1..=LIBCAMERA_SETTLE_FRAMES are skipped.
    total_preview_frames: u64,
    /// Monotonic sequence number of the latest settled preview JPEG (`>= 1` once settled).
    preview_seq: u64,
    /// Latest settled preview JPEG bytes.
    preview_bytes: Option<Arc<Vec<u8>>>,
    /// Monotonic sequence number of the latest settled ZSL photo JPEG (`>= 1` once settled).
    zsl_seq: u64,
    /// Timestamp when the current `zsl_seq` frame arrived.
    zsl_settled_at: Option<Instant>,
    /// Latest settled ZSL photo JPEG bytes.
    zsl_bytes: Option<Arc<Vec<u8>>>,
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
        if guard.preview_seq > session.last_delivered_seq {
            if let Some(bytes) = guard.preview_bytes.as_ref().map(Arc::clone) {
                let seq = guard.preview_seq;
                drop(guard);
                session.last_delivered_seq = seq;
                return Some(bytes);
            }
        }
        None
    }

    /// Start the viewfinder pipeline for `key` in the background without waiting for `LIBCAMERA_SETTLE_FRAMES`,
    /// so sensor startup and auto-exposure settle overlap with UI/RPC work after Camera open or shutter capture.
    pub(crate) fn warm(&self, key: &str, build_command: impl FnOnce() -> Command) {
        let Ok(mut slot) = self.slot.lock() else {
            return;
        };
        let _ = self.ensure_session_locked(&mut slot, key, build_command);
    }

    fn ensure_session_locked(
        &self,
        slot: &mut Option<Session>,
        key: &str,
        build_command: impl FnOnce() -> Command,
    ) -> Result<(), StreamFailure> {
        let running = slot
            .as_ref()
            .is_some_and(|s| s.key == key && !s.exited.load(Ordering::Acquire));
        if !running {
            if let Some(old) = slot.take() {
                old.shut_down();
            }
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let mut cmd = build_command();
            cmd.stdout(Stdio::piped()).stderr(Stdio::null());
            configure_viewfinder_child(&mut cmd);
            let frames: SharedFrameBuffer =
                Arc::new((Mutex::new(FrameSlot::default()), Condvar::new()));
            let last_asked = Arc::new(Mutex::new(Instant::now()));
            let exited = Arc::new(AtomicBool::new(false));
            let (stop_tx, stop_rx) = mpsc::sync_channel(1);
            let (ready_tx, ready_rx) = mpsc::sync_channel(1);
            let owner = spawn_session_owner(
                cmd,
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

    /// The newest settled preview JPEG frame newer than the last one delivered by this session, starting a session
    /// (`build_command` returns the `gst-launch-1.0` command writing JPEGs to stdout) when none runs for `key`.
    pub(crate) fn latest_picture(
        &self,
        key: &str,
        build_command: impl FnOnce() -> Command,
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
            if guard.preview_seq > prev_seq {
                if let Some(bytes) = guard.preview_bytes.as_ref().map(Arc::clone) {
                    let seq = guard.preview_seq;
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
        // If a cached settled ZSL frame is older than `ZSL_FRESHNESS_WINDOW`, wait for a newer frame so shutter
        // never saves a stale image from before the user aimed the camera.
        let stale_floor = if guard.zsl_seq > 0
            && guard
                .zsl_settled_at
                .is_none_or(|at| at.elapsed() >= ZSL_FRESHNESS_WINDOW)
        {
            guard.zsl_seq
        } else {
            0
        };
        let min_seq = prev_zsl_seq.max(stale_floor);

        loop {
            touch_asked(&last_asked);
            if guard.zsl_seq > min_seq {
                if let Some(bytes) = guard.zsl_bytes.as_ref().map(Arc::clone) {
                    let seq = guard.zsl_seq;
                    drop(guard);
                    if let Ok(mut slot) = self.slot.lock() {
                        if let Some(session) = slot.as_mut().filter(|s| s.id == session_id) {
                            session.last_zsl_seq = seq;
                        }
                    }
                    return Some(Ok(bytes));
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

/// Process nice value applied to the live viewfinder `gst-launch-1.0` child so interactive UI, audio, and
/// kernel work stay responsive while the camera streams.
#[cfg(target_os = "linux")]
pub(crate) const VIEWFINDER_CHILD_NICE: libc::c_int = 10;

/// Detect efficiency ("little") CPU indices on asymmetric big.LITTLE Linux SoCs (e.g. Snapdragon 845
/// `cpu0..cpu3` capacity 407 / 1.77 GHz vs `cpu4..cpu7` capacity 1024 / 2.65 GHz) from sysfs.
/// Returns `None` on symmetric machines so desktop/server CPUs are never artificially restricted.
pub(crate) fn detect_efficiency_cpus_from_sysfs(cpu_root: &std::path::Path) -> Option<Vec<usize>> {
    let entries = std::fs::read_dir(cpu_root).ok()?;
    let mut scored: Vec<(usize, u64)> = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some(rest) = name.to_str().and_then(|s| s.strip_prefix("cpu")) else {
            continue;
        };
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(cpu_idx) = rest.parse::<usize>() else {
            continue;
        };
        let path = entry.path();
        if read_sysfs_u64(&path.join("online")) == Some(0) {
            continue;
        }
        let score = read_sysfs_u64(&path.join("cpu_capacity"))
            .or_else(|| read_sysfs_u64(&path.join("cpufreq/cpuinfo_max_freq")));
        if let Some(score) = score.filter(|&v| v > 0) {
            scored.push((cpu_idx, score));
        }
    }
    if scored.len() < 2 {
        return None;
    }
    let min_score = scored.iter().map(|&(_, s)| s).min()?;
    let max_score = scored.iter().map(|&(_, s)| s).max()?;
    if min_score >= max_score {
        return None;
    }
    let mut little: Vec<usize> = scored
        .into_iter()
        .filter_map(|(idx, score)| (score == min_score).then_some(idx))
        .collect();
    little.sort_unstable();
    (!little.is_empty()).then_some(little)
}

fn read_sysfs_u64(path: &std::path::Path) -> Option<u64> {
    std::fs::read_to_string(path)
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
}

/// Configure the persistent `gst-launch-1.0` viewfinder child on Linux before `exec`:
/// 1. Bind `PR_SET_PDEATHSIG(SIGINT)` so a kernel crash never leaves `libcamerasrc` holding the sensor.
/// 2. Lower scheduling priority (`nice +10`).
/// 3. On asymmetric big.LITTLE SoCs, pin the viewfinder child (and its `libcamera` SoftISP threads) to the
///    efficiency/little cores so continuous debayering never spikes high-wattage big cores.
///
/// Must be spawned from the dedicated session-lived thread (never a transient Tokio `spawn_blocking` worker).
fn configure_viewfinder_child(cmd: &mut Command) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        let parent_pid = unsafe { libc::getpid() };
        let efficiency_cpus =
            detect_efficiency_cpus_from_sysfs(std::path::Path::new("/sys/devices/system/cpu"));
        // SAFETY: only async-signal-safe syscalls (`prctl`, `getppid`, `setpriority`, `sched_setaffinity`)
        // and stack `cpu_set_t` manipulation run between `fork` and `exec`.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGINT) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent_pid {
                    libc::_exit(1);
                }
                let _ = libc::setpriority(libc::PRIO_PROCESS, 0, VIEWFINDER_CHILD_NICE);
                if let Some(ref cpus) = efficiency_cpus {
                    let mut set: libc::cpu_set_t = std::mem::zeroed();
                    libc::CPU_ZERO(&mut set);
                    let mut added = false;
                    for &cpu in cpus {
                        if cpu < libc::CPU_SETSIZE as usize {
                            libc::CPU_SET(cpu, &mut set);
                            added = true;
                        }
                    }
                    if added {
                        let _ = libc::sched_setaffinity(
                            0,
                            std::mem::size_of::<libc::cpu_set_t>(),
                            &set,
                        );
                    }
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
#[allow(clippy::too_many_arguments)]
fn spawn_session_owner(
    mut cmd: Command,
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
                    .spawn(move || pump_jpeg_stdout(stdout, reader_frames))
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

fn pump_jpeg_stdout(mut stdout: impl Read, frames: SharedFrameBuffer) {
    let mut extractor = JpegFrameExtractor::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        match stdout.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                extractor.push(&chunk[..n], |jpeg| {
                    let (lock, condvar) = &*frames;
                    if let Ok(mut guard) = lock.lock() {
                        guard.total_preview_frames = guard.total_preview_frames.saturating_add(1);
                        if guard.total_preview_frames >= u64::from(LIBCAMERA_SETTLE_FRAMES) {
                            let arc = Arc::new(jpeg);
                            guard.preview_seq = guard.preview_seq.saturating_add(1);
                            guard.preview_bytes = Some(Arc::clone(&arc));
                            guard.zsl_seq = guard.zsl_seq.saturating_add(1);
                            guard.zsl_settled_at = Some(Instant::now());
                            guard.zsl_bytes = Some(arc);
                            condvar.notify_all();
                        }
                    }
                });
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
}
