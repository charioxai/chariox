//! Writers share the staging name even when a fresh opener replaces its inode.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, Weak};

static LOCKS: LazyLock<Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>> = LazyLock::new(Default::default);

pub(super) fn for_path(path: &Path) -> Arc<Mutex<()>> {
    let mut locks = LOCKS.lock().unwrap_or_else(|error| error.into_inner());
    // Only active or waiting writers keep a lock alive; completed paths retain no state.
    locks.retain(|_, lock| lock.strong_count() > 0);
    let path = super::upload_attempts::identity_path(path);
    if let Some(lock) = locks.get(&path).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert(path, Arc::downgrade(&lock));
    lock
}
