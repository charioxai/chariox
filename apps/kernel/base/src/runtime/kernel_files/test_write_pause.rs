//! A deterministic admitted-chunk pause for the real write-entry race regression.
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex};
#[cfg(test)]
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Point {
    Admission,
    Publication,
    BeforeStagingLock,
}

struct Hook {
    path: PathBuf,
    id: Uuid,
    point: Point,
    reached: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}
static HOOK: Mutex<Option<Hook>> = Mutex::new(None);

#[cfg(test)]
pub struct Pause {
    id: Uuid,
    reached: mpsc::Receiver<()>,
    release: mpsc::Sender<()>,
}
#[cfg(test)]
impl Pause {
    pub fn wait_until_admitted(&self) {
        self.reached
            .recv_timeout(Duration::from_secs(5))
            .expect("the original chunk is admitted");
    }
}
#[cfg(test)]
impl Drop for Pause {
    fn drop(&mut self) {
        let mut hook = HOOK.lock().unwrap();
        if hook.as_ref().is_some_and(|hook| hook.id == self.id) {
            *hook = None;
        }
        let _ = self.release.send(());
    }
}

#[cfg(test)]
pub fn pause(path: &Path, id: Uuid) -> Pause {
    at(path, id, Point::Admission)
}

#[cfg(test)]
pub fn before_publication(path: &Path, id: Uuid) -> Pause {
    at(path, id, Point::Publication)
}

#[cfg(test)]
pub fn before_staging_lock(path: &Path, id: Uuid) -> Pause {
    at(path, id, Point::BeforeStagingLock)
}

#[cfg(test)]
fn at(path: &Path, id: Uuid, point: Point) -> Pause {
    let (reached, observed) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let mut hook = HOOK.lock().unwrap();
    assert!(hook.is_none());
    *hook = Some(Hook {
        path: path.to_path_buf(),
        id,
        point,
        reached,
        release: released,
    });
    Pause {
        id,
        reached: observed,
        release,
    }
}

pub fn after_admission(path: &Path, id: Option<Uuid>) {
    reached(path, id, Point::Admission);
}

pub fn at_publication(path: &Path, id: Option<Uuid>) {
    reached(path, id, Point::Publication);
}

pub fn at_staging_lock(path: &Path, id: Option<Uuid>) {
    reached(path, id, Point::BeforeStagingLock);
}

fn reached(path: &Path, id: Option<Uuid>, point: Point) {
    let hook = {
        let mut hook = HOOK.lock().unwrap();
        if hook
            .as_ref()
            .is_some_and(|hook| hook.path == path && Some(hook.id) == id && hook.point == point)
        {
            hook.take()
        } else {
            None
        }
    };
    if let Some(hook) = hook {
        let _ = hook.reached.send(());
        let _ = hook.release.recv();
    }
}
