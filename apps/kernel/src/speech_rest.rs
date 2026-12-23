//! When the speech models give their memory back. All three together hold about 1.1 GB, and a phone needs 7 s to load them.
use std::sync::OnceLock;
use std::time::Duration;

use tokio::time::Instant;

pub(crate) const SOON: Duration = Duration::from_secs(5 * 60);
const LATER: Duration = Duration::from_secs(30 * 60);
/// "At once" still lets somebody who dictates come to the next sentence.
const QUIET: Duration = Duration::from_secs(10);
/// How often the machine is looked at while models stay for long. Without a loaded model it is not looked at.
const LOOK: Duration = Duration::from_secs(5);
/// Hotter than this, nothing stays loaded for later.
const HOT_CELSIUS: f64 = 75.0;
/// The models are only a convenience: they go long before anything else has to.
const MEMORY_SHARE: u64 = 8;

/// How long models stay after their last use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rest {
    Soon,
    /// The person talks to the locked phone, and the next question must not wait for the models.
    Later,
    AtOnce,
    /// Somebody talks right now; it is asked again.
    InUse,
}

/// What decides about models that nobody uses at the moment.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Machine {
    pub talks_while_locked: bool,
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
            _ => Rest::Later,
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
                Rest::Soon => left(SOON),
                Rest::Later => left(LATER).min(LOOK),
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

#[cfg(test)]
#[path = "speech_rest_tests.rs"]
mod tests;
