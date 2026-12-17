//! One capture pipeline per viewing session. Every start of a `libcamerasrc` stream makes auto exposure begin from
//! dark (the first pictures are black), so a viewfinder that started a pipeline for each picture showed a slide show
//! of 2-3 s pictures. The pipeline runs while pictures are asked for and writes its pictures to a folder; each
//! request is answered with the newest finished one. It stops when nobody asked for `idle`, when the person stops
//! the viewfinder, before a photo or a video takes the camera, or when the kernel shuts down or crashes.
use super::camera_linux::{stop_gracefully, LIBCAMERA_SETTLE_FRAMES};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

struct Session {
    id: u64,
    key: String,
    dir: PathBuf,
    last_asked: Arc<Mutex<Instant>>,
    exited: Arc<AtomicBool>,
    last_picture_number: Option<u64>,
    stop_tx: mpsc::SyncSender<()>,
    owner: Option<JoinHandle<()>>,
}

impl Session {
    /// Signal the session owner thread to stop the pipeline (interrupt first, kill after grace), remove its
    /// pictures, and wait until teardown completes so the sensor is free before any caller proceeds.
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

    /// The newest settled picture newer than the last one delivered by this session, starting a session
    /// (`build_command` receives the folder to write `f000000.jpg`, `f000001.jpg`, ... into) when none runs for `key`.
    pub(crate) fn latest_picture(
        &self,
        key: &str,
        build_command: impl FnOnce(&Path) -> Command,
        timeout: Duration,
    ) -> Result<Vec<u8>, StreamFailure> {
        let (session_id, dir, last_asked, exited, prev_picture) = {
            let mut slot = self
                .slot
                .lock()
                .map_err(|_| StreamFailure::Failed("viewfinder lock poisoned".into()))?;
            let running = slot
                .as_ref()
                .is_some_and(|s| s.key == key && !s.exited.load(Ordering::Acquire));
            if !running {
                if let Some(old) = slot.take() {
                    old.shut_down();
                }
                let id = self.next_id.fetch_add(1, Ordering::Relaxed);
                let dir = std::env::temp_dir().join(format!(
                    "chariox-camera-view-{}-{id}-{}",
                    std::process::id(),
                    crate::session::unix_epoch_ms()
                ));
                std::fs::create_dir_all(&dir)
                    .map_err(|error| StreamFailure::Failed(error.to_string()))?;
                let mut cmd = build_command(&dir);
                configure_pdeathsig(&mut cmd);
                let last_asked = Arc::new(Mutex::new(Instant::now()));
                let exited = Arc::new(AtomicBool::new(false));
                let (stop_tx, stop_rx) = mpsc::sync_channel(1);
                let (ready_tx, ready_rx) = mpsc::sync_channel(1);
                let owner = match spawn_session_owner(
                    cmd,
                    dir.clone(),
                    Arc::clone(&last_asked),
                    Arc::clone(&exited),
                    self.idle,
                    stop_rx,
                    ready_tx,
                ) {
                    Ok(owner) => owner,
                    Err(failure) => {
                        let _ = std::fs::remove_dir_all(&dir);
                        return Err(failure);
                    }
                };
                match ready_rx.recv() {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        let _ = owner.join();
                        let _ = std::fs::remove_dir_all(&dir);
                        return Err(StreamFailure::Failed(error.to_string()));
                    }
                    Err(_) => {
                        let _ = owner.join();
                        let _ = std::fs::remove_dir_all(&dir);
                        return Err(StreamFailure::Failed(
                            "viewfinder owner thread exited before spawn".into(),
                        ));
                    }
                }
                *slot = Some(Session {
                    id,
                    key: key.to_owned(),
                    dir,
                    last_asked,
                    exited,
                    last_picture_number: None,
                    stop_tx,
                    owner: Some(owner),
                });
            }
            let session = slot.as_mut().expect("the session was just started");
            touch_asked(&session.last_asked);
            (
                session.id,
                session.dir.clone(),
                Arc::clone(&session.last_asked),
                Arc::clone(&session.exited),
                session.last_picture_number,
            )
        };
        let deadline = Instant::now() + timeout;
        loop {
            touch_asked(&last_asked);
            if let Some((number, bytes)) = newest_settled_picture(&dir) {
                if prev_picture.is_none_or(|prev| number > prev) {
                    if let Ok(mut slot) = self.slot.lock() {
                        if let Some(session) = slot.as_mut().filter(|s| s.id == session_id) {
                            session.last_picture_number = Some(number);
                        }
                    }
                    return Ok(bytes);
                }
            }
            if exited.load(Ordering::Acquire) {
                self.stop_session(session_id);
                return Err(StreamFailure::Failed(
                    "the capture pipeline ended without a picture".into(),
                ));
            }
            if Instant::now() >= deadline {
                self.stop_session(session_id);
                return Err(StreamFailure::Stalled);
            }
            std::thread::sleep(Duration::from_millis(50));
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

/// Spawn a session-lived owner thread that spawns `cmd`, monitors it for stop requests, idle timeout, or early exit,
/// and owns both `stop_gracefully` and temp-directory removal. Only this thread ever touches `Child`.
fn spawn_session_owner(
    mut cmd: Command,
    dir: PathBuf,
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
                    exited.store(true, Ordering::Release);
                    let _ = ready_tx.send(Err(error));
                    return;
                }
            };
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
            let _ = std::fs::remove_dir_all(&dir);
            exited.store(true, Ordering::Release);
        })
        .map_err(|error| StreamFailure::Failed(error.to_string()))
}

/// The second newest picture `(number, bytes)`, once the newest is the settled one or later. The newest may still
/// be written.
fn newest_settled_picture(dir: &Path) -> Option<(u64, Vec<u8>)> {
    let mut pictures: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let number = name.strip_prefix('f')?.strip_suffix(".jpg")?.parse().ok()?;
            Some((number, entry.path()))
        })
        .collect();
    pictures.sort_by_key(|(number, _)| std::cmp::Reverse(*number));
    let (newest, _) = pictures.first()?;
    if *newest < u64::from(LIBCAMERA_SETTLE_FRAMES) {
        return None;
    }
    let (number, path) = pictures.get(1)?;
    let bytes = std::fs::read(path).ok()?;
    Some((*number, bytes))
}
