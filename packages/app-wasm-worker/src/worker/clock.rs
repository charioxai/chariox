//! The clock behind the limits on running App code: it raises the engine's
//! epoch every `TICK` while guest code can run, and sleeps while none can.
//!
//! Guest code runs only inside a poll of the future that drives its store, or
//! inside a synchronous call. That is what callers mark, not open App calls:
//! code an App left behind after its last answer has the same limits.
use super::TICK;
use std::{
    future::Future,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread::JoinHandle,
};

#[derive(Default)]
struct State {
    running: usize,
    asleep: bool,
    stopped: bool,
}
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}
impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) struct Clock {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
/// Guest code may run while this is held.
pub(crate) struct Running<'a>(&'a Shared);
impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.lock().running -= 1;
    }
}
impl Clock {
    pub(crate) fn start(tick: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        let shared = Arc::new(Shared::default());
        let ticking = shared.clone();
        let thread = std::thread::Builder::new()
            .name("app-epoch".into())
            .spawn(move || loop {
                let mut state = ticking.lock();
                while state.running == 0 && !state.stopped {
                    state.asleep = true;
                    state = ticking
                        .wake
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                state.asleep = false;
                if state.stopped {
                    return;
                }
                drop(state);
                // Always ends in a tick, also when the guest paused meanwhile:
                // many short runs never add up to less than they used.
                std::thread::sleep(TICK);
                tick();
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }
    /// A clock that never ticks, for tests that need no yields of the guest.
    #[cfg(test)]
    pub(crate) fn still() -> Self {
        Self {
            shared: Arc::default(),
            thread: None,
        }
    }
    pub(crate) fn running(&self) -> Running<'_> {
        let mut state = self.shared.lock();
        state.running += 1;
        if state.asleep {
            state.asleep = false;
            self.shared.wake.notify_one();
        }
        Running(&self.shared)
    }
    /// Drives a future that runs guest code; the clock ticks during its polls.
    pub(crate) async fn during<F: Future>(&self, future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        std::future::poll_fn(|context| {
            let _running = self.running();
            future.as_mut().poll(context)
        })
        .await
    }
}
impl Drop for Clock {
    fn drop(&mut self) {
        self.shared.lock().stopped = true;
        self.shared.wake.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::atomic::{AtomicU64, Ordering},
        time::{Duration, Instant},
    };

    fn counted() -> (Clock, Arc<AtomicU64>) {
        let ticks = Arc::new(AtomicU64::new(0));
        let counter = ticks.clone();
        let clock = Clock::start(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        })
        .unwrap();
        (clock, ticks)
    }
    fn spin(time: Duration) {
        let started = Instant::now();
        while started.elapsed() < time {
            std::hint::spin_loop();
        }
    }

    #[tokio::test]
    async fn ticks_during_every_poll_and_rests_between_them() {
        let (clock, ticks) = counted();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(ticks.load(Ordering::Relaxed), 0, "nothing runs yet");
        clock
            .during(async {
                for _ in 0..2 {
                    let before = ticks.load(Ordering::Relaxed);
                    let started = Instant::now();
                    while ticks.load(Ordering::Relaxed) < before + 5 {
                        assert!(started.elapsed() < Duration::from_secs(5), "no tick");
                        std::hint::spin_loop();
                    }
                    // A wait inside the future is not running code. One tick
                    // may still be on its way.
                    let waiting = ticks.load(Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    assert!(ticks.load(Ordering::Relaxed) <= waiting + 2);
                }
            })
            .await;
    }

    #[test]
    fn many_short_runs_count_at_least_the_time_they_used() {
        let (clock, ticks) = counted();
        for _ in 0..100 {
            let running = clock.running();
            spin(Duration::from_millis(1));
            drop(running);
            std::thread::sleep(Duration::from_millis(1));
        }
        // 100 ms of code in 200 ms. A loaded machine wakes the clock late, so
        // this asks for half of the 20 ticks the code itself used.
        assert!(ticks.load(Ordering::Relaxed) >= 10);
    }

    #[test]
    fn overlapping_runs_keep_it_ticking_until_the_last_one_ends() {
        let (clock, ticks) = counted();
        let first = clock.running();
        let second = clock.running();
        drop(first);
        let started = Instant::now();
        while ticks.load(Ordering::Relaxed) < 5 {
            assert!(started.elapsed() < Duration::from_secs(5), "no tick");
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(second);
        std::thread::sleep(Duration::from_millis(50));
        let rest = ticks.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(ticks.load(Ordering::Relaxed), rest);
    }
}
