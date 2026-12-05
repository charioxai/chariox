//! Worker resource and concurrency ceilings for contained Node.js LTS Apps.
use serde::{Deserialize, Serialize};
use std::io;

pub const DEFAULT_MEMORY_BYTES: u64 = 512 * 1024 * 1024;
pub const MIN_MEMORY_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_CALLS: usize = 64;
pub const MAX_LIVE_EVENTS: usize = 16;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// Total process RSS/physical-footprint ceiling (cgroup v2 + watchdog).
    pub memory_bytes: u64,
    /// V8 old-space heap cap passed via `--max-old-space-size`.
    pub v8_heap_mib: u32,
    /// Maximum wall-clock duration for one call.
    pub call_ms: u64,
    /// Grace window for cooperative cancellation before killing and restarting Node.
    pub cancel_grace_ms: u64,
    /// Maximum concurrent in-flight calls per installation.
    pub max_calls: usize,
    /// RSS watchdog polling interval in milliseconds.
    pub watchdog_interval_ms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory_bytes: DEFAULT_MEMORY_BYTES,
            v8_heap_mib: 256,
            call_ms: 30_000,
            cancel_grace_ms: 500,
            max_calls: MAX_CALLS,
            watchdog_interval_ms: 20,
        }
    }
}

impl Limits {
    pub fn with_memory_bytes(memory_bytes: u64) -> Self {
        let clamped = memory_bytes.clamp(MIN_MEMORY_BYTES, DEFAULT_MEMORY_BYTES);
        // Keep V8 old-space heap below total process RSS ceiling so GC runs
        // before native RSS triggers OOM, while native Buffer allocations are
        // still bounded by cgroup v2 + RSS watchdog.
        let v8_heap_mib = ((clamped / (1024 * 1024)) / 2).clamp(16, 256) as u32;
        Self {
            memory_bytes: clamped,
            v8_heap_mib,
            ..Self::default()
        }
    }

    pub fn validate(&self) -> io::Result<()> {
        if !(MIN_MEMORY_BYTES..=DEFAULT_MEMORY_BYTES).contains(&self.memory_bytes)
            || !(16..=512).contains(&self.v8_heap_mib)
            || !(10..=30_000).contains(&self.call_ms)
            || !(10..=5_000).contains(&self.cancel_grace_ms)
            || !(1..=MAX_CALLS).contains(&self.max_calls)
            || !(5..=1_000).contains(&self.watchdog_interval_ms)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid Node worker limits",
            ));
        }
        Ok(())
    }
}
