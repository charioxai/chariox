use std::sync::{Arc, Mutex, PoisonError};

type Change = Box<dyn FnMut() + Send>;

/// Changes something right after the kernel read it, on the same thread, so a test of two reads or of a read and a write
/// needs no second thread and no luck. The change runs after every such read until `None` takes it away; it must not read
/// the same thing the same way itself.
#[derive(Clone, Default)]
pub struct AfterRead(Arc<Mutex<Option<Change>>>);

impl AfterRead {
    pub fn set(&self, change: Option<Change>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = change;
    }

    pub fn run(&self) {
        if let Some(change) = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            change();
        }
    }
}

impl std::fmt::Debug for AfterRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AfterRead")
    }
}
