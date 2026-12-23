//! Which cores speech programs use on a phone.
//!
//! On all cores of a phone, loading one speech model brings the hottest core to 86 °C within 10 s, and that heat stays
//! in the hand. So a phone runs them on its small cores, and gives one big core to what cannot wait: loading, which
//! takes 2 to 7 s there instead of 6 to 17 s, and the voice check. That stayed at 71 °C and below. The machine finds out
//! by itself whether it is a phone and which cores are which; every other computer keeps all its cores.

use std::path::Path;
use std::sync::{Arc, LazyLock};

const CPUS: &str = "/sys/devices/system/cpu";
/// What the phone's own hardware description says it is; computers with another kind of firmware have no such file.
const CHASSIS: &str = "/proc/device-tree/chassis-type";

/// The cores speech programs may use; `None` for all of them. The default is what this machine needs.
#[derive(Clone)]
pub(crate) struct SpeechCores(Option<Arc<Cores>>);

struct Cores {
    small: Vec<usize>,
    big: usize,
    /// The small ones and the big one. A speech library starts as many threads as it has cores while it loads, so it
    /// must not load on the big core alone.
    loading: Vec<usize>,
}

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
        let Some(small) = small_cores(cpus) else {
            return Self(None);
        };
        let big = core_sizes(cpus)
            .into_iter()
            .map(|(core, _)| core)
            .rfind(|core| !small.contains(core));
        Self(big.map(|big| Arc::new(Cores::new(small, big))))
    }

    /// Whether speech has to do with the few cores of a phone.
    pub(crate) fn are_few(&self) -> bool {
        self.0.is_some()
    }

    #[cfg(test)]
    pub(crate) fn only(small: &[usize], big: usize) -> Self {
        Self(Some(Arc::new(Cores::new(small.to_vec(), big))))
    }

    /// Lets a program that has just been started load quickly. Once it has answered, it is held to its own cores.
    pub(crate) fn hold_for_loading(&self, pid: u32) {
        if let Some(cores) = &self.0 {
            hold_threads(pid, &cores.loading);
        }
    }

    /// Holds a program with one thread, which must not take time from the others, to one big core.
    pub(crate) fn hold_on_big(&self, pid: u32) {
        if let Some(cores) = &self.0 {
            hold_threads(pid, &[cores.big]);
        }
    }

    /// Holds a program and all its threads to the small cores. Threads it starts later inherit them.
    pub(crate) fn hold(&self, pid: u32) {
        if let Some(cores) = &self.0 {
            hold_threads(pid, &cores.small);
        }
    }

    /// The same for a program that spreads its threads over all cores by itself while it loads, as Piper does: they are
    /// taken back as soon as they are there.
    pub(crate) fn hold_while_loading(&self, pid: u32) {
        let Some(cores) = self.0.clone() else { return };
        std::thread::spawn(move || {
            let (mut before, mut same) = (0, 0);
            for _ in 0..600 {
                let now = hold_threads(pid, &cores.small);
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
    pub(crate) fn hold_this_thread(&self) -> HeldThread {
        HeldThread {
            #[cfg(target_os = "linux")]
            before: self.0.as_ref().and_then(|cores| {
                let before = affinity(0)?;
                set_affinity(0, &cores.small).then_some(before)
            }),
            _own_thread: std::marker::PhantomData,
        }
    }
}

impl Cores {
    fn new(small: Vec<usize>, big: usize) -> Self {
        let mut loading = small.clone();
        loading.push(big);
        Self {
            small,
            big,
            loading,
        }
    }
}

/// Gives the thread its cores back when dropped, on the same thread.
pub(crate) struct HeldThread {
    #[cfg(target_os = "linux")]
    before: Option<Vec<usize>>,
    _own_thread: std::marker::PhantomData<*const ()>,
}

#[cfg(target_os = "linux")]
impl Drop for HeldThread {
    fn drop(&mut self) {
        if let Some(before) = &self.before {
            set_affinity(0, before);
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
pub(crate) fn small_cores(cpu_root: &Path) -> Option<Vec<usize>> {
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
        .into_iter()
        .filter_map(|(idx, score)| (score == min_score).then_some(idx))
        .collect();
    little.sort_unstable();
    (!little.is_empty()).then_some(little)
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

/// Two cores this test may use.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn two_cores() -> (usize, usize) {
    let own = affinity(0).expect("own cores");
    (own[0], own[1])
}

#[cfg(all(test, target_os = "linux"))]
#[path = "phone_cores_tests.rs"]
mod tests;
