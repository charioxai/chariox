//! Which cores speech programs use on a phone, on how many threads, and that their models load one after the other.
//!
//! On all cores of a phone, loading one speech model brings the hottest core to 86 °C within 10 s, and that heat stays
//! in the hand. So a phone runs them on its small cores only. The machine finds out by itself whether it is a phone and
//! which cores are small; every other computer keeps all its cores.

use std::path::Path;
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

const CPUS: &str = "/sys/devices/system/cpu";
/// What the phone's own hardware description says it is; computers with another kind of firmware have no such file.
const CHASSIS: &str = "/proc/device-tree/chassis-type";

#[derive(Clone)]
struct PhoneCores {
    small: Arc<[usize]>,
    big: Arc<[usize]>,
}

/// The cores speech programs may use; `None` for all of them. The default is what this machine needs.
#[derive(Clone)]
pub struct SpeechCores(Option<PhoneCores>);

/// Threads of a speech program.
const THREADS: usize = 4;
/// One small core stays free for the recording and the next model.
const PHONE_THREADS: usize = 3;
/// A phone this warm gets there with the work of the person's own programs.
const WARM_CELSIUS: f64 = 60.0;
const WARM_PHONE_THREADS: usize = 2;
/// Maximum trimmed utterance length (6 s at 16 kHz) eligible for the bounded big-core decode burst.
const SHORT_DECODE_MAX_SAMPLES: usize = 6 * crate::local::DICTATION_SAMPLE_RATE_HZ as usize;
/// Number of big cores used during a cool short-decode burst (leaves the rest for audio and UI).
const SHORT_DECODE_BURST_CORES: usize = 2;
/// Hard ceiling on any single big-core decode burst so speech can never heat the phone.
const SHORT_DECODE_BURST_LIMIT: Duration = Duration::from_secs(1);

impl Default for SpeechCores {
    fn default() -> Self {
        static OWN: LazyLock<SpeechCores> =
            LazyLock::new(|| SpeechCores::of(Path::new(CHASSIS), Path::new(CPUS)));
        OWN.clone()
    }
}

impl SpeechCores {
    fn of(chassis: &Path, cpus: &Path) -> Self {
        let phone = std::fs::read_to_string(chassis)
            .is_ok_and(|kind| kind.trim_end_matches(['\0', '\n']) == "handset");
        if !phone {
            return Self(None);
        }
        Self(phone_core_split(cpus).map(|(small, big)| PhoneCores {
            small: Arc::from(small),
            big: Arc::from(big),
        }))
    }

    /// Whether speech has to do with the few cores of a phone.
    pub fn are_few(&self) -> bool {
        self.0.is_some()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn only(small: &[usize]) -> Self {
        Self(Some(PhoneCores {
            small: Arc::from(small),
            big: Arc::from([]),
        }))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn handset(small: &[usize], big: &[usize]) -> Self {
        Self(Some(PhoneCores {
            small: Arc::from(small),
            big: Arc::from(big),
        }))
    }

    /// How many threads a speech program starts with now.
    pub fn threads(&self) -> usize {
        self.threads_at(
            self.0
                .as_ref()
                .and_then(|_| crate::device_shared::thermal::hottest_celsius()),
        )
    }

    fn threads_at(&self, hottest_celsius: Option<f64>) -> usize {
        match hottest_celsius {
            _ if self.0.is_none() => THREADS,
            Some(celsius) if celsius > WARM_CELSIUS => WARM_PHONE_THREADS,
            _ => PHONE_THREADS,
        }
    }

    /// Returns the two big cores for a short final decode only when this is a cool phone
    /// (`< 60 °C`, readable sensor) and the audio clip is within the 6 s short-decode bound.
    fn short_decode_burst_cores_at(
        &self,
        sample_count: usize,
        hottest_celsius: Option<f64>,
    ) -> Option<&[usize]> {
        let layout = self.0.as_ref()?;
        if sample_count == 0
            || sample_count > SHORT_DECODE_MAX_SAMPLES
            || layout.big.len() < SHORT_DECODE_BURST_CORES
        {
            return None;
        }
        let celsius = hottest_celsius?;
        (celsius < WARM_CELSIUS).then_some(&layout.big[..SHORT_DECODE_BURST_CORES])
    }

    /// Waits until no other model loads on this phone; the next one loads once the answer is dropped. Other computers
    /// do not wait.
    pub fn loading_turn(&self) -> Option<MutexGuard<'static, ()>> {
        static LOADING: Mutex<()> = Mutex::new(());
        self.0
            .is_some()
            .then(|| LOADING.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Holds a program and all its threads to the small cores. Threads it starts later inherit them.
    pub fn hold(&self, pid: u32) {
        if let Some(layout) = &self.0 {
            hold_threads(pid, &layout.small);
        }
    }

    /// The same for a program that spreads its threads over all cores by itself while it loads, as Piper does: they are
    /// taken back as soon as they are there.
    pub fn hold_while_loading(&self, pid: u32) {
        let Some(layout) = &self.0 else { return };
        let cores = Arc::clone(&layout.small);
        std::thread::spawn(move || {
            let (mut before, mut same) = (0, 0);
            for _ in 0..600 {
                let now = hold_threads(pid, &cores);
                same = if now == before { same + 1 } else { 0 };
                // Ended, or its threads are all there.
                if now == 0 || (now > 1 && same >= 25) {
                    return;
                }
                before = now;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        });
    }

    /// Holds the calling thread, and the threads it starts, until the answer is dropped.
    pub fn hold_this_thread(&self) -> HeldThread {
        HeldThread {
            #[cfg(target_os = "linux")]
            before: self.0.as_ref().and_then(|layout| {
                let before = affinity(0)?;
                set_affinity(0, &layout.small).then_some(before)
            }),
            #[cfg(target_os = "linux")]
            watchdog: None,
            _own_thread: std::marker::PhantomData,
        }
    }

    /// Holds the calling thread for an already-loaded decode: uses 2 big cores for at most 1 s when
    /// the phone is cool (`< 60 °C`) and the utterance is short (`<= 6 s`), otherwise holds small cores.
    pub fn hold_this_thread_for_decode(&self, sample_count: usize) -> (HeldThread, usize) {
        let hottest = self
            .0
            .as_ref()
            .and_then(|_| crate::device_shared::thermal::hottest_celsius());
        self.hold_this_thread_for_decode_with(sample_count, hottest, SHORT_DECODE_BURST_LIMIT)
    }

    fn hold_this_thread_for_decode_with(
        &self,
        sample_count: usize,
        hottest_celsius: Option<f64>,
        limit: Duration,
    ) -> (HeldThread, usize) {
        #[cfg(target_os = "linux")]
        if let (Some(layout), Some(burst)) = (
            self.0.as_ref(),
            self.short_decode_burst_cores_at(sample_count, hottest_celsius),
        ) {
            if let Some(before) = affinity(0) {
                if set_affinity(0, burst) {
                    let tid = current_tid();
                    let burst_vec = burst.to_vec();
                    let small = Arc::clone(&layout.small);
                    let watchdog = Some(BurstWatchdog::start(limit, move || {
                        set_affinity(tid, &small);
                        demote_matching_self_threads(&burst_vec, &small);
                    }));
                    return (
                        HeldThread {
                            before: Some(before),
                            watchdog,
                            _own_thread: std::marker::PhantomData,
                        },
                        SHORT_DECODE_BURST_CORES,
                    );
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (sample_count, hottest_celsius, limit);
        (self.hold_this_thread(), self.threads_at(hottest_celsius))
    }

    /// Temporarily moves an already-loaded speech worker process onto 2 big cores for at most 1 s
    /// during a short final decode when the phone is cool (`< 60 °C`), and always returns it to
    /// small cores on drop or when the 1 s cap expires.
    pub fn boost_pid_for_decode(&self, pid: u32, sample_count: usize) -> PidBoostGuard {
        let hottest = self
            .0
            .as_ref()
            .and_then(|_| crate::device_shared::thermal::hottest_celsius());
        self.boost_pid_for_decode_with(pid, sample_count, hottest, SHORT_DECODE_BURST_LIMIT)
    }

    fn boost_pid_for_decode_with(
        &self,
        pid: u32,
        sample_count: usize,
        hottest_celsius: Option<f64>,
        limit: Duration,
    ) -> PidBoostGuard {
        #[cfg(target_os = "linux")]
        if let (Some(layout), Some(burst)) = (
            self.0.as_ref(),
            self.short_decode_burst_cores_at(sample_count, hottest_celsius),
        ) {
            if hold_threads(pid, burst) > 0 {
                let small_for_timer = Arc::clone(&layout.small);
                let watchdog = Some(BurstWatchdog::start(limit, move || {
                    hold_threads(pid, &small_for_timer);
                }));
                return PidBoostGuard {
                    pid,
                    small: Some(Arc::clone(&layout.small)),
                    watchdog,
                };
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (pid, sample_count, hottest_celsius, limit);
        PidBoostGuard {
            #[cfg(target_os = "linux")]
            pid,
            #[cfg(target_os = "linux")]
            small: None,
            #[cfg(target_os = "linux")]
            watchdog: None,
        }
    }
}

#[cfg(target_os = "linux")]
struct BurstWatchdog {
    done: Arc<(Mutex<bool>, Condvar)>,
    handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "linux")]
impl BurstWatchdog {
    fn start(limit: Duration, on_timeout: impl FnOnce() + Send + 'static) -> Self {
        let done = Arc::new((Mutex::new(false), Condvar::new()));
        let worker_done = Arc::clone(&done);
        let handle = std::thread::spawn(move || {
            let (lock, cv) = &*worker_done;
            let mut finished = lock.lock().unwrap_or_else(|e| e.into_inner());
            let deadline = std::time::Instant::now() + limit;
            while !*finished {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    on_timeout();
                    return;
                }
                let (guard, result) = cv
                    .wait_timeout(finished, remaining)
                    .unwrap_or_else(|e| e.into_inner());
                finished = guard;
                if result.timed_out() && !*finished {
                    on_timeout();
                    return;
                }
            }
        });
        Self {
            done,
            handle: Some(handle),
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for BurstWatchdog {
    fn drop(&mut self) {
        let (lock, cv) = &*self.done;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cv.notify_all();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Gives the thread its cores back when dropped, on the same thread.
pub struct HeldThread {
    #[cfg(target_os = "linux")]
    before: Option<Vec<usize>>,
    #[cfg(target_os = "linux")]
    watchdog: Option<BurstWatchdog>,
    _own_thread: std::marker::PhantomData<*const ()>,
}

#[cfg(target_os = "linux")]
impl Drop for HeldThread {
    fn drop(&mut self) {
        // Stop any pending demotion timer before restoring the caller's original affinity.
        self.watchdog.take();
        if let Some(before) = &self.before {
            set_affinity(0, before);
        }
    }
}

/// Returns a temporarily boosted worker process back to the phone's small cores on drop.
pub struct PidBoostGuard {
    #[cfg(target_os = "linux")]
    pid: u32,
    #[cfg(target_os = "linux")]
    small: Option<Arc<[usize]>>,
    #[cfg(target_os = "linux")]
    watchdog: Option<BurstWatchdog>,
}

#[cfg(target_os = "linux")]
impl Drop for PidBoostGuard {
    fn drop(&mut self) {
        self.watchdog.take();
        if let Some(small) = &self.small {
            hold_threads(self.pid, small);
        }
    }
}

#[cfg(target_os = "linux")]
fn current_tid() -> i32 {
    // SAFETY: `SYS_gettid` takes no arguments and returns the calling thread's kernel tid.
    unsafe { libc::syscall(libc::SYS_gettid) as i32 }
}

/// Demotes any thread in the current process that still carries the exact short-burst affinity
/// (e.g. a whisper.cpp worker thread inherited from the calling thread) back to small cores.
#[cfg(target_os = "linux")]
fn demote_matching_self_threads(burst: &[usize], small: &[usize]) {
    let Ok(threads) = std::fs::read_dir("/proc/self/task") else {
        return;
    };
    for thread in threads.filter_map(|t| t.ok()?.file_name().to_str()?.parse::<i32>().ok()) {
        if affinity(thread).as_deref() == Some(burst) {
            set_affinity(thread, small);
        }
    }
}

/// How many threads the program has; 0 once it has ended.
#[cfg(target_os = "linux")]
fn hold_threads(pid: u32, cores: &[usize]) -> usize {
    let Ok(threads) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return 0;
    };
    threads
        .filter_map(|thread| thread.ok()?.file_name().to_str()?.parse::<i32>().ok())
        // A thread that has ended meanwhile needs nothing.
        .inspect(|&thread| {
            set_affinity(thread, cores);
        })
        .count()
}

#[cfg(not(target_os = "linux"))]
fn hold_threads(_pid: u32, _cores: &[usize]) -> usize {
    0
}

/// `thread` 0 is the calling one.
#[cfg(target_os = "linux")]
fn set_affinity(thread: i32, cores: &[usize]) -> bool {
    // SAFETY: a plain bit set on the stack; every core number is checked against its size.
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        for &core in cores {
            if core < libc::CPU_SETSIZE as usize {
                libc::CPU_SET(core, &mut set);
            }
        }
        libc::sched_setaffinity(thread, size_of::<libc::cpu_set_t>(), &set) == 0
    }
}

#[cfg(target_os = "linux")]
fn affinity(thread: i32) -> Option<Vec<usize>> {
    // SAFETY: the call fills the bit set it is given, whose size it is told.
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        (libc::sched_getaffinity(thread, size_of::<libc::cpu_set_t>(), &mut set) == 0).then(|| {
            (0..libc::CPU_SETSIZE as usize)
                .filter(|&core| libc::CPU_ISSET(core, &set))
                .collect()
        })
    }
}

/// Detect efficiency ("little") CPU indices on asymmetric big.LITTLE Linux SoCs (e.g. Snapdragon 845
/// `cpu0..cpu3` capacity 407 / 1.77 GHz vs `cpu4..cpu7` capacity 1024 / 2.65 GHz) from sysfs.
/// Returns `None` on symmetric machines so desktop/server CPUs are never artificially restricted.
pub fn small_cores(cpu_root: &Path) -> Option<Vec<usize>> {
    phone_core_split(cpu_root).map(|(small, _)| small)
}

fn phone_core_split(cpu_root: &Path) -> Option<(Vec<usize>, Vec<usize>)> {
    let scored = core_sizes(cpu_root);
    if scored.len() < 2 {
        return None;
    }
    let min_score = scored.iter().map(|&(_, s)| s).min()?;
    let max_score = scored.iter().map(|&(_, s)| s).max()?;
    if min_score >= max_score {
        return None;
    }
    let mut little: Vec<usize> = scored
        .iter()
        .filter_map(|&(idx, score)| (score == min_score).then_some(idx))
        .collect();
    let mut big: Vec<usize> = scored
        .into_iter()
        .filter_map(|(idx, score)| (score == max_score).then_some(idx))
        .collect();
    little.sort_unstable();
    big.sort_unstable();
    (!little.is_empty()).then_some((little, big))
}

/// The cores that are switched on, in their order, each with its size.
fn core_sizes(cpu_root: &Path) -> Vec<(usize, u64)> {
    let Ok(entries) = std::fs::read_dir(cpu_root) else {
        return Vec::new();
    };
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
    scored.sort_unstable();
    scored
}

fn read_sysfs_u64(path: &Path) -> Option<u64> {
    std::fs::read_to_string(path)
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
}

/// A core this test may use.
#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
pub fn own_core() -> usize {
    affinity(0).expect("own cores")[0]
}

#[cfg(all(test, target_os = "linux"))]
#[path = "phone_cores_tests.rs"]
mod tests;
