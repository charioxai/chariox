//! When the speech models give their memory back, and when one is loaded for later. All three together hold about
//! 1.1 GB. On its small cores a phone needs 17 s for the recogniser, so only that one is kept for the next question.
use std::sync::OnceLock;
use std::time::Duration;

use tokio::time::Instant;

pub(crate) const SOON: Duration = Duration::from_secs(5 * 60);
/// "At once" still lets somebody who dictates come to the next sentence.
const QUIET: Duration = Duration::from_secs(10);
/// How often the machine is looked at while a model stays. Without a loaded model it is not looked at.
const LOOK: Duration = Duration::from_secs(5);
/// Somebody who locks the phone only to unlock it again does not need the recogniser.
#[cfg(any(test, all(target_os = "linux", not(chariox_device_unsupported))))]
const SETTLED: Duration = Duration::from_secs(5);
/// How often a phone that is too warm to load is looked at.
#[cfg(any(test, all(target_os = "linux", not(chariox_device_unsupported))))]
const LOOK_AGAIN: Duration = Duration::from_secs(30);
/// Hotter than this, nothing stays loaded for later.
const HOT_CELSIUS: f64 = 75.0;
/// The models are only a convenience: they go long before anything else has to.
const MEMORY_SHARE: u64 = 8;

/// How long models stay after their last use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rest {
    Soon,
    /// The person talks to the locked phone, and the next question must not wait for this model.
    Kept,
    AtOnce,
    /// Somebody talks right now; it is asked again.
    InUse,
}

/// Loads what a question to the locked phone needs, one after the other in the order it is needed: the words, whose
/// voice it is, and the voice that answers. Nothing more loads once the phone is in use again.
#[cfg(any(test, all(target_os = "linux", not(chariox_device_unsupported))))]
pub(crate) fn load_in_order(
    locked: impl Fn() -> bool,
    recogniser: impl FnOnce(),
    voice_check: impl FnOnce(),
    speaking_voice: impl FnOnce(),
) {
    if locked() {
        recogniser();
    }
    if locked() {
        voice_check();
    }
    if locked() {
        speaking_voice();
    }
}

/// What decides about models that nobody uses at the moment.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Machine {
    pub talks_while_locked: bool,
    /// The model is the one that takes longest to load.
    pub loads_slowly: bool,
    pub in_use: bool,
    pub memory_short: bool,
    pub battery_low: bool,
    pub hottest_celsius: Option<f64>,
}

impl Machine {
    pub(crate) fn rest(&self) -> Rest {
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
            Self {
                loads_slowly: false,
                ..
            } => Rest::Soon,
            _ => Rest::Kept,
        }
    }
}

/// Whether less than an eighth of this machine's memory is left. `false` where it does not say.
pub(crate) fn memory_is_short() -> bool {
    std::fs::read_to_string("/proc/meminfo").is_ok_and(|text| is_short(&text))
}

fn is_short(meminfo: &str) -> bool {
    let kib = |key: &str| {
        meminfo.lines().find_map(|line| {
            line.strip_prefix(key)?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
    };
    let (total, available): (Option<u64>, Option<u64>) = (kib("MemTotal:"), kib("MemAvailable:"));
    total
        .zip(available)
        .is_some_and(|(total, available)| available < total / MEMORY_SHARE)
}

/// One model's rest. Until it is told a rule, the model goes after five minutes.
#[derive(Default)]
pub(crate) struct ModelRest(OnceLock<Box<dyn Fn() -> Rest + Send + Sync>>);

impl ModelRest {
    /// The first rule stays.
    pub(crate) fn follow(&self, rule: impl Fn() -> Rest + Send + Sync + 'static) {
        let _ = self.0.set(Box::new(rule));
    }

    /// Waits from the last use until the model has to go. `false`: it was used again meanwhile.
    pub(crate) async fn is_over(&self, unused: impl Fn() -> bool) -> bool {
        let last_use = Instant::now();
        loop {
            let rest = self.0.get().map_or(Rest::Soon, |rule| rule());
            let left = |stays: Duration| stays.saturating_sub(last_use.elapsed());
            let wait = match rest {
                Rest::Soon => left(SOON).min(LOOK),
                Rest::Kept => LOOK,
                Rest::AtOnce => left(QUIET),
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

/// Loads the recogniser once the phone was locked for a moment: with a person's programs at work as well, the phone gets
/// too hot. Unlocked before it was loaded, the load ends. Once for each lock, so that a phone short of memory does not
/// load and drop it again and again.
#[cfg(any(test, all(target_os = "linux", not(chariox_device_unsupported))))]
pub(crate) async fn load_while_locked<Loading: std::future::Future<Output = ()>>(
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
                    Rest::Kept => return load().await,
                    // Not turned on.
                    Rest::Soon => return,
                    Rest::AtOnce | Rest::InUse => tokio::time::sleep(LOOK_AGAIN).await,
                }
            }
        };
        let loaded = tokio::select! {
            _ = locked.wait_for(|locked| !locked) => false,
            () = load => true,
        };
        if !loaded {
            stop();
        } else if locked.wait_for(|locked| !locked).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
#[path = "speech_rest_tests.rs"]
mod tests;
