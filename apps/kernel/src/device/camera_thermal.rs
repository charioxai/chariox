//! Generic Linux thermal guard for the live camera viewfinder.
//!
//! Reads `/sys/class/thermal/thermal_zone*/temp` (millidegrees Celsius, injectable for tests) and
//! smooths max-zone readings over a 5 s rolling window so brief single-sample CPU spikes (such as
//! Chromium opening the Camera view) do not falsely trip protection:
//! - 5 s rolling average `>= 60.0 C` sustained for `20 s`: downshift live viewfinder preview to
//!   `640x360 @ 10 fps` (clears once the 5 s rolling average cools below `55.0 C` or on close).
//! - 5 s rolling average `>= 70.0 C` (across a full 5 s observation window with at least 2 samples):
//!   stop the viewfinder cleanly and surface a plain-language reason to the UI.
//! - Raw instantaneous reading `>= 80.0 C`: stop immediately on sample 1 without waiting for the
//!   5 s rolling average.
use crate::error::DaemonError;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Sustained 5 s rolling-average threshold (Celsius) that triggers viewfinder resolution/FPS downshift.
pub(crate) const THERMAL_DOWNSHIFT_C: f64 = 60.0;
/// Hysteresis threshold (Celsius) below which a downshifted viewfinder returns to normal settings.
pub(crate) const THERMAL_DOWNSHIFT_CLEAR_C: f64 = 55.0;
/// 5 s rolling-average temperature threshold (Celsius) that pauses the viewfinder cleanly.
pub(crate) const THERMAL_STOP_C: f64 = 70.0;
/// Raw instantaneous temperature threshold (Celsius) that stops preview immediately on sample 1.
pub(crate) const THERMAL_INSTANT_STOP_C: f64 = 80.0;
/// Rolling-average window for smoothing transient max-zone thermal spikes.
pub(crate) const THERMAL_AVG_WINDOW: Duration = Duration::from_secs(5);
/// Duration the 5 s rolling average must hold `>= THERMAL_DOWNSHIFT_C` before downshifting preview.
pub(crate) const THERMAL_DOWNSHIFT_SUSTAIN: Duration = Duration::from_secs(20);
/// Minimum interval between sysfs thermal scans during active frame polling.
pub(crate) const THERMAL_SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
/// Downshifted live viewfinder frame-rate cap (fps).
pub(crate) const VIEWFINDER_THERMAL_DOWNSHIFT_FPS: u32 = 10;
/// Downshifted live viewfinder maximum source envelope (16:9 `640x360`).
pub(crate) const VIEWFINDER_THERMAL_DOWNSHIFT_MAX_W: u32 = 640;
pub(crate) const VIEWFINDER_THERMAL_DOWNSHIFT_MAX_H: u32 = 360;
/// Machine error code returned when thermal protection pauses the camera viewfinder.
pub(crate) const CAMERA_THERMAL_STOP_CODE: &str = "camera_thermal_limit";
/// Plain-language reason surfaced to the UI when thermal protection pauses the viewfinder.
pub(crate) const CAMERA_THERMAL_STOP_MESSAGE: &str =
    "Camera paused because this device is getting warm. Let it cool down, then try again.";

const DEFAULT_THERMAL_ROOT: &str = "/sys/class/thermal";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThermalAction {
    Normal,
    Downshift,
    Stop,
}

#[derive(Default)]
struct GuardState {
    warm_since: Option<Instant>,
    downshifted: bool,
    last_sample: Option<(Instant, Option<f64>)>,
    samples: VecDeque<(Instant, f64)>,
    window_started_at: Option<Instant>,
}

pub(crate) struct CameraThermalGuard {
    thermal_root: PathBuf,
    downshift_sustain: Duration,
    avg_window: Duration,
    sample_interval: Duration,
    state: Mutex<GuardState>,
}

impl CameraThermalGuard {
    pub(crate) fn new() -> Self {
        Self {
            thermal_root: PathBuf::from(DEFAULT_THERMAL_ROOT),
            downshift_sustain: THERMAL_DOWNSHIFT_SUSTAIN,
            avg_window: THERMAL_AVG_WINDOW,
            sample_interval: THERMAL_SAMPLE_INTERVAL,
            state: Mutex::new(GuardState::default()),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_config(
        thermal_root: PathBuf,
        downshift_sustain: Duration,
        avg_window: Duration,
        sample_interval: Duration,
    ) -> Self {
        Self {
            thermal_root,
            downshift_sustain,
            avg_window,
            sample_interval,
            state: Mutex::new(GuardState::default()),
        }
    }

    /// Evaluate current thermal state, reusing the most recent sysfs reading within `sample_interval`.
    pub(crate) fn evaluate(&self) -> ThermalAction {
        self.evaluate_at(Instant::now())
    }

    /// Reset sustained downshift state and throttle cache when the viewfinder closes.
    /// Recent rolling-window samples remain subject to their natural `avg_window` TTL so an
    /// immediate retry after a sustained `>= 70 C` stop still refuses while the phone stays hot.
    pub(crate) fn reset(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.warm_since = None;
            guard.downshifted = false;
            guard.last_sample = None;
        }
    }

    pub(crate) fn evaluate_at(&self, now: Instant) -> ThermalAction {
        let Ok(mut guard) = self.state.lock() else {
            return ThermalAction::Normal;
        };
        let (temp, fresh) = match guard.last_sample {
            Some((sampled_at, cached))
                if !self.sample_interval.is_zero()
                    && now.saturating_duration_since(sampled_at) < self.sample_interval =>
            {
                (cached, false)
            }
            _ => {
                let measured = read_max_thermal_celsius(&self.thermal_root);
                guard.last_sample = Some((now, measured));
                (measured, true)
            }
        };
        let Some(raw_c) = temp else {
            guard.warm_since = None;
            guard.downshifted = false;
            guard.samples.clear();
            guard.window_started_at = None;
            return ThermalAction::Normal;
        };
        if fresh {
            while let Some(&(ts, _)) = guard.samples.front() {
                if now.saturating_duration_since(ts) > self.avg_window {
                    guard.samples.pop_front();
                } else {
                    break;
                }
            }
            if guard.samples.is_empty() {
                guard.window_started_at = Some(now);
            }
            guard.samples.push_back((now, raw_c));
        }
        if raw_c >= THERMAL_INSTANT_STOP_C {
            return ThermalAction::Stop;
        }
        let avg_c = if guard.samples.is_empty() {
            raw_c
        } else {
            let sum: f64 = guard.samples.iter().map(|&(_, c)| c).sum();
            sum / (guard.samples.len() as f64)
        };
        let window_ready = match (guard.samples.front(), guard.samples.back()) {
            (Some(&(oldest_ts, _)), Some(&(latest_ts, _))) if guard.samples.len() >= 2 => {
                let observed = latest_ts
                    .saturating_duration_since(guard.window_started_at.unwrap_or(oldest_ts));
                let span = latest_ts.saturating_duration_since(oldest_ts);
                observed >= self.avg_window && span >= self.avg_window / 2
            }
            _ => false,
        };
        if window_ready && avg_c >= THERMAL_STOP_C {
            return ThermalAction::Stop;
        }
        if avg_c >= THERMAL_DOWNSHIFT_C {
            let since = *guard.warm_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= self.downshift_sustain {
                guard.downshifted = true;
            }
        } else {
            guard.warm_since = None;
            if avg_c < THERMAL_DOWNSHIFT_CLEAR_C {
                guard.downshifted = false;
            }
        }
        if guard.downshifted {
            ThermalAction::Downshift
        } else {
            ThermalAction::Normal
        }
    }
}

pub(crate) fn thermal_stop_error() -> DaemonError {
    DaemonError::MachineRequest {
        code: CAMERA_THERMAL_STOP_CODE.into(),
        message: CAMERA_THERMAL_STOP_MESSAGE.into(),
    }
}

/// The hottest part of this machine now; `None` where it does not say.
pub(crate) fn hottest_celsius() -> Option<f64> {
    read_max_thermal_celsius(Path::new(DEFAULT_THERMAL_ROOT))
}

/// Read the highest valid thermal zone temperature (Celsius) from a Linux `/sys/class/thermal` tree.
/// Unreadable zones and non-physical sentinel readings (`<= 0 C` or `>= 150 C`) are ignored; returns
/// `None` on hosts without thermal sysfs zones so desktop/VM environments run unhindered.
pub(crate) fn read_max_thermal_celsius(thermal_root: &Path) -> Option<f64> {
    let entries = std::fs::read_dir(thermal_root).ok()?;
    let mut max_c: Option<f64> = None;
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        if !name.to_str().is_some_and(|s| s.starts_with("thermal_zone")) {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(entry.path().join("temp")) else {
            continue;
        };
        let Ok(millic) = raw.trim().parse::<i64>() else {
            continue;
        };
        let celsius = (millic as f64) / 1000.0;
        if celsius > 0.0 && celsius < 150.0 {
            max_c = Some(max_c.map_or(celsius, |prev| prev.max(celsius)));
        }
    }
    max_c
}
