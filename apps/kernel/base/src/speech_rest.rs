// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! When the speech models give their memory back, and when they are loaded for later. All three together hold about
//! 1.1 GB. On its small cores a phone needs half a minute to load them, so they are kept for the next question.
use std::sync::OnceLock;
use std::time::Duration;

use tokio::time::Instant;

pub const SOON: Duration = Duration::from_secs(5 * 60);
/// "At once" still lets somebody who dictates come to the next sentence.
#[cfg(any(
    any(test, feature = "test-support"),
    all(target_os = "linux", not(chariox_device_unsupported))
))]
const QUIET: Duration = Duration::from_secs(10);
/// How often the machine is looked at while a model stays. Without a loaded model it is not looked at.
const LOOK: Duration = Duration::from_secs(5);
/// Somebody who locks the phone only to unlock it again does not need the models.
#[cfg(any(
    any(test, feature = "test-support"),
    all(target_os = "linux", not(chariox_device_unsupported))
))]
const SETTLED: Duration = Duration::from_secs(5);
/// How often a phone that is too warm to load is looked at.
#[cfg(any(
    any(test, feature = "test-support"),
    all(target_os = "linux", not(chariox_device_unsupported))
))]
const LOOK_AGAIN: Duration = Duration::from_secs(30);
/// Hotter than this, nothing stays loaded for later.
#[cfg(any(
    any(test, feature = "test-support"),
    all(target_os = "linux", not(chariox_device_unsupported))
))]
const HOT_CELSIUS: f64 = 75.0;
/// The models are only a convenience: they go long before anything else has to.
#[cfg(any(
    any(test, feature = "test-support"),
    all(target_os = "linux", not(chariox_device_unsupported))
))]
const MEMORY_SHARE: u64 = 8;
/// At least 1.5 GB must stay available on a phone after the better speech model is loaded.
pub const PHONE_KEEP_FREE_BYTES: u64 = 1_500_000_000;
/// Worst-case RAM held by the better speech model (Parakeet).
pub const PARAKEET_MEMORY_BYTES: u64 = 1_140_000_000;

/// How long models stay after their last use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rest {
    Soon,
    /// The person talks to the locked phone, and the next question must not wait for a model.
    #[cfg(any(
        any(test, feature = "test-support"),
        all(target_os = "linux", not(chariox_device_unsupported))
    ))]
    Kept,
    #[cfg(any(
        any(test, feature = "test-support"),
        all(target_os = "linux", not(chariox_device_unsupported))
    ))]
    AtOnce,
    /// Somebody talks right now; it is asked again.
    #[cfg(any(
        any(test, feature = "test-support"),
        all(target_os = "linux", not(chariox_device_unsupported))
    ))]
    InUse,
}

/// Loads what a question to the locked phone needs, one after the other in the order it is needed: the words, whose
/// voice it is, and the voice that answers. Nothing more loads once it is not wanted any more, as after the unlock; then
/// the answer is `false`.
#[cfg(any(
    any(test, feature = "test-support"),
    all(target_os = "linux", not(chariox_device_unsupported))
))]
pub fn load_in_order(
    wanted: impl Fn() -> bool,
    recogniser: impl FnOnce(),
    voice_check: impl FnOnce(),
    speaking_voice: impl FnOnce(),
) -> bool {
    if !wanted() {
        return false;
    }
    recogniser();
    if !wanted() {
        return false;
    }
    voice_check();
    if !wanted() {
        return false;
    }
    speaking_voice();
    true
}

/// What decides about models that nobody uses at the moment.
#[cfg(any(
    any(test, feature = "test-support"),
    all(target_os = "linux", not(chariox_device_unsupported))
))]
#[derive(Debug, Clone, Copy)]
pub struct Machine {
    pub talks_while_locked: bool,
    pub in_use: bool,
    pub memory_short: bool,
    pub battery_low: bool,
    pub hottest_celsius: Option<f64>,
}

#[cfg(any(
    any(test, feature = "test-support"),
    all(target_os = "linux", not(chariox_device_unsupported))
))]
impl Machine {
    pub fn rest(&self) -> Rest {
        let short = self.memory_short || self.battery_low;
        let hot = self
            .hottest_celsius
            .is_some_and(|celsius| celsius > HOT_CELSIUS);
        match self {
            Self {
                talks_while_locked: false,
                ..
            } => Rest::Soon,
            Self { in_use: true, .. } => Rest::InUse,
            _ if short || hot => Rest::AtOnce,
            _ => Rest::Kept,
        }
    }
}

/// Returns available system memory in bytes from `/proc/meminfo`, or `None` if unavailable.
pub fn available_memory_bytes() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    meminfo_kib(&text, "MemAvailable:").map(|kib| kib.saturating_mul(1024))
}

/// Whether loading the better speech model will still leave at least [`PHONE_KEEP_FREE_BYTES`]
/// (1.5 GB) available. `true` where `/proc/meminfo` is absent.
pub fn can_preload_better() -> bool {
    can_preload_better_with(available_memory_bytes())
}

pub fn can_preload_better_with(available_bytes: Option<u64>) -> bool {
    available_bytes
        .is_none_or(|avail| avail >= PHONE_KEEP_FREE_BYTES.saturating_add(PARAKEET_MEMORY_BYTES))
}

fn meminfo_kib(meminfo: &str, key: &str) -> Option<u64> {
    meminfo.lines().find_map(|line| {
        line.strip_prefix(key)?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    })
}

/// Whether less than an eighth of this machine's memory or under 1.5 GB is left.
/// `false` where it does not say.
#[cfg(any(
    any(test, feature = "test-support"),
    all(target_os = "linux", not(chariox_device_unsupported))
))]
pub fn memory_is_short() -> bool {
    let floor_kib = PHONE_KEEP_FREE_BYTES / 1024;
    std::fs::read_to_string("/proc/meminfo").is_ok_and(|text| is_short_with_floor(&text, floor_kib))
}

#[cfg(test)]
fn is_short(meminfo: &str) -> bool {
    is_short_with_floor(meminfo, 0)
}

#[cfg(any(
    any(test, feature = "test-support"),
    all(target_os = "linux", not(chariox_device_unsupported))
))]
fn is_short_with_floor(meminfo: &str, min_available_kib: u64) -> bool {
    let (total, available) = (
        meminfo_kib(meminfo, "MemTotal:"),
        meminfo_kib(meminfo, "MemAvailable:"),
    );
    total
        .zip(available)
        .is_some_and(|(total, available)| available < (total / MEMORY_SHARE).max(min_available_kib))
}

/// One model's rest. Until it is told a rule, the model goes after five minutes.
#[derive(Default)]
pub struct ModelRest(OnceLock<Box<dyn Fn() -> Rest + Send + Sync>>);

impl ModelRest {
    /// The first rule stays.
    #[cfg(any(
        any(test, feature = "test-support"),
        all(target_os = "linux", not(chariox_device_unsupported))
    ))]
    pub fn follow(&self, rule: impl Fn() -> Rest + Send + Sync + 'static) {
        let _ = self.0.set(Box::new(rule));
    }

    /// Waits from the last use until the model has to go. `false`: it was used again meanwhile.
    pub async fn is_over(&self, unused: impl Fn() -> bool) -> bool {
        let last_use = Instant::now();
        loop {
            let rest = self.0.get().map_or(Rest::Soon, |rule| rule());
            let left = |stays: Duration| stays.saturating_sub(last_use.elapsed());
            let wait = match rest {
                Rest::Soon => left(SOON).min(LOOK),
                #[cfg(any(
                    any(test, feature = "test-support"),
                    all(target_os = "linux", not(chariox_device_unsupported))
                ))]
                Rest::Kept => LOOK,
                #[cfg(any(
                    any(test, feature = "test-support"),
                    all(target_os = "linux", not(chariox_device_unsupported))
                ))]
                Rest::AtOnce => left(QUIET),
                #[cfg(any(
                    any(test, feature = "test-support"),
                    all(target_os = "linux", not(chariox_device_unsupported))
                ))]
                Rest::InUse => LOOK,
            };
            if wait.is_zero() {
                return unused();
            }
            tokio::time::sleep(wait).await;
            if !unused() {
                return false;
            }
        }
    }
}

/// Loads the models once the phone was locked for a moment: with a person's programs at work as well, the phone gets
/// too hot. An unlock ends every load. Once for each lock, so that a phone short of memory does not load and drop them
/// again and again; only a load that a call cut short goes on after the call. `load` says whether it was whole.
#[cfg(any(
    any(test, feature = "test-support"),
    all(target_os = "linux", not(chariox_device_unsupported))
))]
pub async fn load_while_locked<Loading: std::future::Future<Output = bool>>(
    mut locked: tokio::sync::watch::Receiver<bool>,
    rest: impl Fn() -> Rest,
    load: impl Fn() -> Loading,
    stop: impl Fn(),
) {
    while locked.wait_for(|locked| *locked).await.is_ok() {
        let load = async {
            tokio::time::sleep(SETTLED).await;
            loop {
                match rest() {
                    Rest::Kept => {
                        if load().await || rest() != Rest::InUse {
                            return;
                        }
                    }
                    // Not turned on.
                    Rest::Soon => return,
                    Rest::AtOnce | Rest::InUse => {}
                }
                tokio::time::sleep(LOOK_AGAIN).await;
            }
        };
        let load = async {
            load.await;
            std::future::pending().await
        };
        let unlocked = tokio::select! {
            unlocked = locked.wait_for(|locked| !locked) => unlocked.is_ok(),
            unlocked = load => unlocked,
        };
        // Also a load that a press began. Not turned on, it can only be somebody else's.
        if rest() != Rest::Soon {
            stop();
        }
        if !unlocked {
            return;
        }
    }
}

#[cfg(test)]
#[path = "speech_rest_tests.rs"]
mod tests;
