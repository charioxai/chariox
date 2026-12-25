//! Shared state locks identify their caller while waiting and while held.
use std::ops::{Deref, DerefMut};
use std::sync::{
    LockResult, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard,
    TryLockError, TryLockResult,
};
#[cfg(any(test, feature = "test-support"))]
use std::time::Duration;
use std::time::Instant;

use super::stall_watchdog::{self, Watch};

#[cfg(any(test, feature = "test-support"))]
pub const LOCK_ORDER: &[(&str, u16)] = &[
    ("room_list_launch_target", 5),
    ("provider_managed_admission", 10),
    ("provider_move_admission", 20),
    ("provider_service", 30),
    // The planned reload's admission gate (a std RwLock): provider work takes it inside the
    // provider service lock, never the other way round.
    ("hot_reload_admission", 35),
    ("process_rows_snapshot", 40),
    ("provider_operation_lanes", 50),
];

#[cfg(any(test, feature = "test-support"))]
thread_local! { static HELD: std::cell::RefCell<Vec<(usize, u16)>> = const { std::cell::RefCell::new(Vec::new()) }; }

pub struct CheckedMutex<T> {
    inner: Mutex<T>,
    name: &'static str,
}

pub struct CheckedMutexGuard<'a, T> {
    guard: MutexGuard<'a, T>,
    _watch: Watch,
    acquired: Instant,
    name: &'static str,
    #[cfg(any(test, feature = "test-support"))]
    identity: usize,
}

impl<T: std::fmt::Debug> std::fmt::Debug for CheckedMutex<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckedMutex")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl<T> CheckedMutex<T> {
    pub const fn new(name: &'static str, value: T) -> Self {
        Self {
            inner: Mutex::new(value),
            name,
        }
    }

    #[track_caller]
    pub fn lock(&self) -> LockResult<CheckedMutexGuard<'_, T>> {
        self.check_order();
        let location = std::panic::Location::caller();
        let waiting = stall_watchdog::watch_at(self.name, "lock_wait", location);
        let result = self.lock_inner(location);
        drop(waiting);
        let guard = |guard| CheckedMutexGuard {
            guard,
            _watch: stall_watchdog::watch_at(self.name, "lock_hold", location),
            acquired: Instant::now(),
            name: self.name,
            #[cfg(any(test, feature = "test-support"))]
            identity: self.acquired(),
        };
        match result {
            Ok(value) => Ok(guard(value)),
            Err(error) => Err(PoisonError::new(guard(error.into_inner()))),
        }
    }

    fn lock_inner(
        &self,
        location: &'static std::panic::Location<'static>,
    ) -> LockResult<MutexGuard<'_, T>> {
        let _ = location;
        #[cfg(any(test, feature = "test-support"))]
        if crate::is_test_harness() {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                match self.inner.try_lock() {
                    Ok(guard) => return Ok(guard),
                    Err(std::sync::TryLockError::Poisoned(error)) => return Err(error),
                    Err(std::sync::TryLockError::WouldBlock) => {
                        assert!(
                            Instant::now() < deadline,
                            "{} lock wait exceeded 30s at {}",
                            self.name,
                            location
                        );
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            }
        }
        self.inner.lock()
    }

    #[track_caller]
    fn check_order(&self) {
        #[cfg(any(test, feature = "test-support"))]
        if crate::is_test_harness() {
            check_order_of(self.name, self as *const Self as usize);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    fn acquired(&self) -> usize {
        if !crate::is_test_harness() {
            return 0;
        }
        let identity = self as *const Self as usize;
        HELD.with(|held| held.borrow_mut().push((identity, rank_of(self.name))));
        identity
    }

    #[track_caller]
    pub fn try_lock(&self) -> TryLockResult<CheckedMutexGuard<'_, T>> {
        self.check_order();
        let location = std::panic::Location::caller();
        let guard = |guard| CheckedMutexGuard {
            guard,
            _watch: stall_watchdog::watch_at(self.name, "lock_hold", location),
            acquired: Instant::now(),
            name: self.name,
            #[cfg(any(test, feature = "test-support"))]
            identity: self.acquired(),
        };
        match self.inner.try_lock() {
            Ok(value) => Ok(guard(value)),
            Err(TryLockError::WouldBlock) => Err(TryLockError::WouldBlock),
            Err(TryLockError::Poisoned(error)) => Err(TryLockError::Poisoned(PoisonError::new(
                guard(error.into_inner()),
            ))),
        }
    }
}

impl<T> Deref for CheckedMutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> DerefMut for CheckedMutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

impl<T> Drop for CheckedMutexGuard<'_, T> {
    fn drop(&mut self) {
        let _ = (&self.acquired, self.name);
        #[cfg(any(test, feature = "test-support"))]
        if crate::is_test_harness() {
            HELD.with(|held| held.borrow_mut().retain(|(id, _)| *id != self.identity));
            if !std::thread::panicking() {
                assert!(
                    self.acquired.elapsed() < Duration::from_secs(30),
                    "{} lock held longer than 30s",
                    self.name
                );
            }
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
fn rank_of(name: &str) -> u16 {
    LOCK_ORDER
        .iter()
        .find(|(ranked, _)| *ranked == name)
        .map_or(0, |(_, rank)| *rank)
}

#[cfg(any(test, feature = "test-support"))]
#[track_caller]
fn check_order_of(name: &'static str, identity: usize) {
    let rank = rank_of(name);
    let location = std::panic::Location::caller();
    HELD.with(|held| {
        assert!(
            held.borrow()
                .iter()
                .all(|(id, previous)| *id != identity && *previous <= rank),
            "lock order inversion for {name} at {location}"
        );
    });
}

/// A lock that is not a [`CheckedMutex`] (the reload admission gate), held in the inventory's
/// order while this lives.
#[cfg(any(test, feature = "test-support"))]
pub struct OrderedHold {
    identity: usize,
}

#[cfg(any(test, feature = "test-support"))]
impl OrderedHold {
    #[track_caller]
    pub fn acquire(name: &'static str, identity: usize) -> Self {
        if !crate::is_test_harness() {
            return Self { identity: 0 };
        }
        check_order_of(name, identity);
        HELD.with(|held| held.borrow_mut().push((identity, rank_of(name))));
        Self { identity }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for OrderedHold {
    fn drop(&mut self) {
        if self.identity != 0 {
            HELD.with(|held| held.borrow_mut().retain(|(id, _)| *id != self.identity));
        }
    }
}

/// Locks a plain std mutex. Only a contended wait registers with the stall watchdog, so an
/// uncontended lock costs one `try_lock` and a wait that never ends is named, with its call
/// site, at the watchdog's threshold.
#[track_caller]
pub fn lock_watched<'a, T>(
    name: &'static str,
    mutex: &'a Mutex<T>,
) -> LockResult<MutexGuard<'a, T>> {
    match mutex.try_lock() {
        Ok(guard) => Ok(guard),
        Err(TryLockError::Poisoned(error)) => Err(error),
        Err(TryLockError::WouldBlock) => {
            let _waiting =
                stall_watchdog::watch_at(name, "lock_wait", std::panic::Location::caller());
            mutex.lock()
        }
    }
}

/// [`lock_watched`] for the read side of a std `RwLock`.
#[track_caller]
pub fn read_watched<'a, T>(
    name: &'static str,
    lock: &'a RwLock<T>,
) -> LockResult<RwLockReadGuard<'a, T>> {
    match lock.try_read() {
        Ok(guard) => Ok(guard),
        Err(TryLockError::Poisoned(error)) => Err(error),
        Err(TryLockError::WouldBlock) => {
            let _waiting =
                stall_watchdog::watch_at(name, "lock_wait", std::panic::Location::caller());
            lock.read()
        }
    }
}

/// [`lock_watched`] for the write side of a std `RwLock`.
#[track_caller]
pub fn write_watched<'a, T>(
    name: &'static str,
    lock: &'a RwLock<T>,
) -> LockResult<RwLockWriteGuard<'a, T>> {
    match lock.try_write() {
        Ok(guard) => Ok(guard),
        Err(TryLockError::Poisoned(error)) => Err(error),
        Err(TryLockError::WouldBlock) => {
            let _waiting =
                stall_watchdog::watch_at(name, "lock_wait", std::panic::Location::caller());
            lock.write()
        }
    }
}

/// A std `RwLock` read guard that stays registered with the stall watchdog as a `lock_hold`
/// while it lives: [`read_watched`] names who waits, this names who they wait for.
pub struct HeldReadGuard<'a, T> {
    guard: RwLockReadGuard<'a, T>,
    _hold: Watch,
}

/// [`HeldReadGuard`] for the write side.
pub struct HeldWriteGuard<'a, T> {
    guard: RwLockWriteGuard<'a, T>,
    _hold: Watch,
}

impl<T> Deref for HeldReadGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> Deref for HeldWriteGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> DerefMut for HeldWriteGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

/// [`read_watched`] for a guard its caller keeps across its own work: the hold is registered
/// too, so the watchdog names its call site once it lasts. The registration costs a registry
/// entry; a lock taken for one in-memory call uses [`read_watched`].
#[track_caller]
pub fn read_held<'a, T>(
    name: &'static str,
    lock: &'a RwLock<T>,
) -> LockResult<HeldReadGuard<'a, T>> {
    let location = std::panic::Location::caller();
    let held = |guard| HeldReadGuard {
        guard,
        _hold: stall_watchdog::watch_at(name, "lock_hold", location),
    };
    match read_watched(name, lock) {
        Ok(guard) => Ok(held(guard)),
        Err(error) => Err(PoisonError::new(held(error.into_inner()))),
    }
}

/// [`read_held`] for the write side of a std `RwLock`.
#[track_caller]
pub fn write_held<'a, T>(
    name: &'static str,
    lock: &'a RwLock<T>,
) -> LockResult<HeldWriteGuard<'a, T>> {
    let location = std::panic::Location::caller();
    let held = |guard| HeldWriteGuard {
        guard,
        _hold: stall_watchdog::watch_at(name, "lock_hold", location),
    };
    match write_watched(name, lock) {
        Ok(guard) => Ok(held(guard)),
        Err(error) => Err(PoisonError::new(held(error.into_inner()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_lock_order_rejects_reverse_edges() {
        let store = CheckedMutex::new("provider_service", ());
        let earlier = CheckedMutex::new("provider_move_admission", ());
        let _store = store.lock().unwrap();
        let inversion = std::panic::catch_unwind(|| {
            let _guard = earlier.lock().unwrap();
        });
        assert!(inversion.is_err());
    }

    #[test]
    fn watchdog_logs_the_holder_call_site_before_release() {
        let capture = crate::logging::capture::start();
        let lock = CheckedMutex::new("watchdog_lock_test", ());
        let guard = lock.lock().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let notice = loop {
            if let Some(record) = capture.records().into_iter().find(|record| {
                record.contains("watchdog_lock_test") && record.contains("lock_hold")
            }) {
                break record;
            }
            assert!(
                Instant::now() < deadline,
                "watchdog did not log a held lock"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(notice.contains("checked_lock.rs"));
        assert!(notice.contains("call_site"));
        assert!(notice.contains("held_locks"));
        drop(guard);
        assert_eq!(
            capture
                .records()
                .iter()
                .filter(
                    |record| record.contains("watchdog_lock_test") && record.contains("lock_hold")
                )
                .count(),
            1
        );
    }

    // Row 963: a session store guard held for minutes was invisible; only its waiters were
    // logged.
    #[test]
    fn watchdog_logs_the_call_site_of_a_long_held_read_guard() {
        let capture = crate::logging::capture::start();
        let lock = RwLock::new(());
        let guard = read_held("watchdog_read_hold_test", &lock).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let notice = loop {
            if let Some(record) = capture.records().into_iter().find(|record| {
                record.contains("watchdog_read_hold_test") && record.contains("lock_hold")
            }) {
                break record;
            }
            assert!(
                Instant::now() < deadline,
                "watchdog did not log a held read guard"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(notice.contains("checked_lock.rs"));
        assert!(lock.try_write().is_err());
        drop(guard);
        assert!(write_held("watchdog_read_hold_test", &lock).is_ok());
    }

    #[test]
    fn excessive_hold_panics_in_tests() {
        let lock = CheckedMutex::new("checked_lock_test", 0);
        let result = std::panic::catch_unwind(|| {
            let mut guard = lock.lock().unwrap();
            guard.acquired = Instant::now() - Duration::from_secs(31);
        });
        assert!(result.is_err());
    }
}
