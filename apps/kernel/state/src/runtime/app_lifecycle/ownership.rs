//! Retained operation gates, cancellation and actual thread join ownership.
use super::*;
impl Drop for Operation {
    fn drop(&mut self) {
        self.inner
            .operations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}
impl Default for Control {
    fn default() -> Self {
        Self::new()
    }
}

impl Control {
    pub fn new() -> Self {
        Self {
            step: Mutex::new(Step::Claim),
            first_request: None,
            restore_data: Mutex::new(None),
            stop: AtomicBool::new(false),
            update: AtomicBool::new(false),
            manual: AtomicBool::new(false),
            manual_committed: AtomicBool::new(false),
            retiring: AtomicBool::new(false),
            done: Mutex::new(false),
            wake: Condvar::new(),
            notify: Arc::new(tokio::sync::Notify::new()),
            drain: Mutex::new(None),
            notification: Mutex::new(None),
            idle: AtomicBool::new(false),
            idle_requested: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-support"))]
            completion_checkpoint: Mutex::new(None),
            #[cfg(any(test, feature = "test-support"))]
            idle_refusal_checkpoint: Mutex::new(None),
        }
    }
    pub fn cancel_idle(&self) -> Result<()> {
        let _pending = self
            .notification
            .lock()
            .map_err(|_| LifecycleError::Supervisor)?;
        if self.stopped() {
            return Err(LifecycleError::Stopped);
        }
        self.idle.store(true, Ordering::Release);
        self.stop.store(true, Ordering::Release);
        self.wake.notify_all();
        self.notify.notify_one();
        Ok(())
    }
    pub fn cancel(&self, manual: bool) {
        let _pending = self
            .notification
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.idle.store(false, Ordering::Release);
        if manual {
            self.manual.store(true, Ordering::Release);
        }
        self.stop.store(true, Ordering::Release);
        if let Some(drain) = self
            .drain
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            self.begin_drain(drain);
        }
        self.wake.notify_all();
        self.notify.notify_one();
    }
    /// A local update replaces this owner's generation. Like an idle stop it
    /// is not a user stop; calls its worker refuses or loses say the App is
    /// updating.
    pub fn cancel_for_update(&self) {
        self.update.store(true, Ordering::Release);
        self.cancel(false);
    }
    fn begin_drain(&self, drain: &crate::runtime::app_worker::AppWorkerDrain) {
        if self.update.load(Ordering::Acquire) {
            drain.begin_update();
        } else {
            drain.begin();
        }
    }
    /// An idle stop's point of no return: false while a wake is being
    /// delivered. A worker without a drain handle has no live lease yet.
    pub fn begin_idle_drain(&self) -> bool {
        self.drain
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_none_or(|drain| drain.begin_idle())
    }
    pub fn retain_drain(&self, drain: crate::runtime::app_worker::AppWorkerDrain) {
        let mut retained = self
            .drain
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.stopped() {
            self.begin_drain(&drain);
        }
        *retained = Some(drain);
    }
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
    pub fn pending_manual_stop(&self) -> bool {
        self.manual.load(Ordering::Acquire) && !self.manual_committed.load(Ordering::Acquire)
    }
    pub fn confirm_manual_stop(&self) {
        self.manual_committed.store(true, Ordering::Release);
    }
    pub fn budget(self: &Arc<Self>) -> AppOperationBudget {
        let control = self.clone();
        AppOperationBudget::from_supervisor(move || control.stopped())
    }
    /// Names the step the start is in, so a deadline says what it waited on.
    pub fn enter(&self, step: Step) {
        *self
            .step
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = step;
    }
    pub fn step(&self) -> Step {
        *self
            .step
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub fn finished(&self) -> bool {
        *self
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub fn complete(&self) {
        // Match enqueue's lock order and publish done before releasing a
        // never-dispatched request. No notification can enter the cleanup gap.
        let mut pending = self
            .notification
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.restore_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        *self
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        if let Some(request) = pending.take() {
            let _ = request
                .reply
                .send(Err(LifecycleError::NotificationNotDispatched));
        }
        self.wake.notify_all();
        self.notify.notify_one();
    }
    pub fn has_pending_notification(&self) -> bool {
        self.notification
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }
    pub fn wait(&self, duration: Duration) {
        let done = self
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !*done && !self.stopped() {
            let _ = self.wake.wait_timeout(done, duration);
        }
    }
}
impl Entry {
    pub fn join(&self) {
        if let Some(thread) = self
            .thread
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = thread.join();
            self.control.complete();
        } else {
            let mut done = self
                .control
                .done
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while !*done {
                done = self
                    .control
                    .wake
                    .wait(done)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
    }
}

impl Inner {
    pub fn operation(self: &Arc<Self>, key: Key) -> Result<Operation> {
        let mut active = self
            .operations
            .lock()
            .map_err(|_| LifecycleError::Supervisor)?;
        if active.len() >= 8 || !active.insert(key.clone()) {
            return Err(LifecycleError::Busy);
        }
        Ok(Operation {
            inner: self.clone(),
            key,
        })
    }
    /// Marks a real kernel stop as underway before earlier shutdown stages run,
    /// while leaving every entry retained for `shutdown()` to join and persist.
    pub fn begin_shutdown(&self) {
        self.stopped.store(true, Ordering::Release);
        let entries: Vec<_> = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for entry in entries {
            entry.control.cancel(false);
        }
    }
    pub fn shutdown(&self) -> Result<()> {
        self.stopped.store(true, Ordering::Release);
        let _shutdown = self
            .shutdown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entries = std::mem::take(
            &mut *self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for entry in entries.values() {
            entry.control.cancel(false);
        }
        let mut pending = BTreeMap::new();
        for ((owner, installation), entry) in &entries {
            entry.join();
            // A requested user stop is distinct from ordinary kernel shutdown.
            // Make its final pending writer attempt after every native reap.
            if manual_stop::persist(
                &self.store,
                owner,
                installation,
                &entry.control,
                AppOperationBudget::from_supervisor(|| false),
            )
            .is_err()
            {
                pending.insert((owner.clone(), installation.clone()), entry.clone());
            }
        }
        if pending.is_empty() {
            return Ok(());
        }
        // Keep failed intent owned for an explicit retry. A caller must see
        // failed shutdown rather than confirmation of a stop we could not save.
        *self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = pending;
        Err(LifecycleError::Storage)
    }
}
impl Drop for Inner {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

impl AppLifecycleService {
    /// Cloud enrollment moved this owner's Apps to another owner: stop the
    /// workers started for the old one without recording a user stop, so the
    /// recovery scan starts them again under the new owner. The join runs off
    /// the caller, which holds the kernel state.
    pub fn release_owner(&self, owner: &str) {
        let released: Vec<_> = {
            let mut entries = self
                .0
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let keys: Vec<_> = entries
                .keys()
                .filter(|(entry_owner, _)| entry_owner == owner)
                .cloned()
                .collect();
            keys.iter().filter_map(|key| entries.remove(key)).collect()
        };
        if released.is_empty() {
            return;
        }
        for entry in &released {
            entry.control.cancel(false);
        }
        std::thread::spawn(move || {
            for entry in released {
                entry.join();
            }
        });
    }
}
