//! One capture pipeline per viewing session. Every start of a `libcamerasrc` stream makes auto exposure begin from
//! dark (the first pictures are black), so a viewfinder that started a pipeline for each picture showed a slide show
//! of 2-3 s pictures. The pipeline runs while pictures are asked for and writes its pictures to a folder; each
//! request is answered with the newest finished one. It stops when nobody asked for `idle`, when the person stops
//! the viewfinder, or before a photo or a video takes the camera.
use super::camera_linux::{stop_gracefully, LIBCAMERA_SETTLE_FRAMES};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Session {
    id: u64,
    key: String,
    child: Child,
    dir: PathBuf,
    last_asked: Instant,
}

impl Session {
    /// Close the pipeline's stream (interrupt first, kill after a grace) and remove its pictures.
    fn shut_down(mut self) {
        stop_gracefully(&mut self.child);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[derive(Debug)]
pub(crate) enum StreamFailure {
    /// No settled picture arrived in time.
    Stalled,
    /// The pipeline ended or could not start; what it said, for the log.
    Failed(String),
}

pub(crate) struct ViewfinderStream {
    slot: Arc<Mutex<Option<Session>>>,
    next_id: AtomicU64,
    idle: Duration,
}

impl ViewfinderStream {
    pub(crate) fn new(idle: Duration) -> Self {
        Self {
            slot: Arc::new(Mutex::new(None)),
            next_id: AtomicU64::new(1),
            idle,
        }
    }

    /// The newest settled picture of the pipeline for `key`, starting it (`start` gets the folder to write
    /// `f000000.jpg`, `f000001.jpg`, ... into) when none runs for that key.
    pub(crate) fn latest_picture(
        &self,
        key: &str,
        start: impl FnOnce(&Path) -> std::io::Result<Child>,
        timeout: Duration,
    ) -> Result<Vec<u8>, StreamFailure> {
        let dir = {
            let mut slot = self
                .slot
                .lock()
                .map_err(|_| StreamFailure::Failed("viewfinder lock poisoned".into()))?;
            let running = slot
                .as_mut()
                .is_some_and(|s| s.key == key && matches!(s.child.try_wait(), Ok(None)));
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
                let child = match start(&dir) {
                    Ok(child) => child,
                    Err(error) => {
                        let _ = std::fs::remove_dir_all(&dir);
                        return Err(StreamFailure::Failed(error.to_string()));
                    }
                };
                *slot = Some(Session {
                    id,
                    key: key.to_owned(),
                    child,
                    dir,
                    last_asked: Instant::now(),
                });
                reap_when_idle(Arc::clone(&self.slot), id, self.idle);
            }
            let session = slot.as_mut().expect("the session was just started");
            session.last_asked = Instant::now();
            session.dir.clone()
        };
        let deadline = Instant::now() + timeout;
        loop {
            self.keep_asked(&dir);
            if let Some(bytes) = newest_settled_picture(&dir) {
                return Ok(bytes);
            }
            if self.ended(&dir) {
                self.stop();
                return Err(StreamFailure::Failed(
                    "the capture pipeline ended without a picture".into(),
                ));
            }
            if Instant::now() >= deadline {
                self.stop();
                return Err(StreamFailure::Stalled);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// A request that waits for its picture is a request: the pipeline is not idle.
    fn keep_asked(&self, dir: &Path) {
        if let Ok(mut slot) = self.slot.lock() {
            if let Some(session) = slot.as_mut().filter(|session| session.dir == dir) {
                session.last_asked = Instant::now();
            }
        }
    }

    /// Whether the pipeline that writes into `dir` has exited (or is gone).
    fn ended(&self, dir: &Path) -> bool {
        let Ok(mut slot) = self.slot.lock() else {
            return true;
        };
        match slot.as_mut() {
            Some(session) if session.dir == dir => !matches!(session.child.try_wait(), Ok(None)),
            _ => true,
        }
    }

    /// Close the pipeline, if one runs: before a photo or a video takes the camera, and when the viewfinder closes.
    pub(crate) fn stop(&self) {
        let session = self.slot.lock().ok().and_then(|mut slot| slot.take());
        if let Some(session) = session {
            session.shut_down();
        }
    }
}

impl Drop for ViewfinderStream {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Watches one session and closes it when nobody has asked for a picture for `idle`, or when it ended by itself.
fn reap_when_idle(slot: Arc<Mutex<Option<Session>>>, id: u64, idle: Duration) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(100));
        let finished = {
            let Ok(mut guard) = slot.lock() else {
                return;
            };
            let stop = match guard.as_mut() {
                Some(session) if session.id == id => {
                    session.last_asked.elapsed() >= idle
                        || !matches!(session.child.try_wait(), Ok(None))
                }
                _ => return,
            };
            if stop {
                guard.take()
            } else {
                None
            }
        };
        if let Some(session) = finished {
            session.shut_down();
            return;
        }
    });
}

/// The second newest picture, once the newest is the settled one or later. The newest may still be written.
fn newest_settled_picture(dir: &Path) -> Option<Vec<u8>> {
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
    std::fs::read(&pictures.get(1)?.1).ok()
}
