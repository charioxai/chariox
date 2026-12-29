// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Generic Linux thermal guard for the live camera viewfinder.
//!
//! Reads `/sys/class/thermal/thermal_zone*/temp` (millidegrees Celsius, injectable for tests) and
//! smooths max-zone readings over a 5 s rolling window so brief single-sample CPU spikes during a
//! cool session do not flicker the preview. The guard never stops or refuses the camera; it only
//! steps viewfinder resolution and frame rate down under load and steps back up with 5 C hysteresis:
//! - `>= 60.0 C` (immediate, no sustain wait): `640x360 @ 10 fps` (steps back up below `55.0 C`).
//! - `>= 80.0 C` (immediate): `320x180 @ 5 fps` (steps back up to `640x360 @ 10 fps` below `75.0 C`).
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Rolling-average threshold (Celsius) that steps viewfinder preview down to `640x360 @ 10 fps`.
pub const THERMAL_DOWNSHIFT_C: f64 = 60.0;
/// Hysteresis threshold (Celsius) below which a `640x360 @ 10 fps` viewfinder steps back up to normal.
pub const THERMAL_DOWNSHIFT_CLEAR_C: f64 = 55.0;
/// Rolling-average threshold (Celsius) that steps viewfinder preview down to `320x180 @ 5 fps`.
pub const THERMAL_LOW_C: f64 = 80.0;
/// Hysteresis threshold (Celsius) below which a `320x180 @ 5 fps` viewfinder steps back up to `640x360 @ 10 fps`.
pub const THERMAL_LOW_CLEAR_C: f64 = 75.0;
/// Rolling-average window for smoothing transient max-zone thermal spikes.
pub const THERMAL_AVG_WINDOW: Duration = Duration::from_secs(5);
/// Minimum interval between sysfs thermal scans during active frame polling.
pub const THERMAL_SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
/// Warm live viewfinder step (`>= 60 C`): `640x360 @ 10 fps`.
pub const VIEWFINDER_THERMAL_DOWNSHIFT_FPS: u32 = 10;
/// Warm live viewfinder maximum source envelope (`640x360`).
pub const VIEWFINDER_THERMAL_DOWNSHIFT_MAX_W: u32 = 640;
pub const VIEWFINDER_THERMAL_DOWNSHIFT_MAX_H: u32 = 360;
/// Hot live viewfinder step (`>= 80 C`): `320x180 @ 5 fps`.
pub const VIEWFINDER_THERMAL_LOW_FPS: u32 = 5;
pub const VIEWFINDER_THERMAL_LOW_MAX_W: u32 = 320;
pub const VIEWFINDER_THERMAL_LOW_MAX_H: u32 = 180;

const DEFAULT_THERMAL_ROOT: &str = "/sys/class/thermal";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThermalAction {
    #[default]
    Normal,
    Downshift,
    Low,
}

#[derive(Default)]
struct GuardState {
    level: ThermalAction,
    last_sample: Option<(Instant, Option<f64>)>,
    samples: VecDeque<(Instant, f64)>,
}

pub struct CameraThermalGuard {
    thermal_root: PathBuf,
    avg_window: Duration,
    sample_interval: Duration,
    state: Mutex<GuardState>,
}

impl CameraThermalGuard {
    pub fn new() -> Self {
        Self {
            thermal_root: PathBuf::from(DEFAULT_THERMAL_ROOT),
            avg_window: THERMAL_AVG_WINDOW,
            sample_interval: THERMAL_SAMPLE_INTERVAL,
            state: Mutex::new(GuardState::default()),
        }
    }

    #[cfg(test)]
    pub fn with_config(
        thermal_root: PathBuf,
        avg_window: Duration,
        sample_interval: Duration,
    ) -> Self {
        Self {
            thermal_root,
            avg_window,
            sample_interval,
            state: Mutex::new(GuardState::default()),
        }
    }

    /// Evaluate current thermal state, reusing the most recent sysfs reading within `sample_interval`.
    pub fn evaluate(&self) -> ThermalAction {
        self.evaluate_at(Instant::now())
    }

    /// Reset thermal state when the viewfinder closes so the next open evaluates current live
    /// sensor temperatures immediately.
    pub fn reset(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.level = ThermalAction::Normal;
            guard.last_sample = None;
            guard.samples.clear();
        }
    }

    pub fn evaluate_at(&self, now: Instant) -> ThermalAction {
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
            guard.level = ThermalAction::Normal;
            guard.samples.clear();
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
            guard.samples.push_back((now, raw_c));
        }
        let avg_c = if guard.samples.is_empty() {
            raw_c
        } else {
            let sum: f64 = guard.samples.iter().map(|&(_, c)| c).sum();
            sum / (guard.samples.len() as f64)
        };
        guard.level = match guard.level {
            ThermalAction::Normal => {
                if avg_c >= THERMAL_LOW_C {
                    ThermalAction::Low
                } else if avg_c >= THERMAL_DOWNSHIFT_C {
                    ThermalAction::Downshift
                } else {
                    ThermalAction::Normal
                }
            }
            ThermalAction::Downshift => {
                if avg_c >= THERMAL_LOW_C {
                    ThermalAction::Low
                } else if avg_c < THERMAL_DOWNSHIFT_CLEAR_C {
                    ThermalAction::Normal
                } else {
                    ThermalAction::Downshift
                }
            }
            ThermalAction::Low => {
                if avg_c < THERMAL_DOWNSHIFT_CLEAR_C {
                    ThermalAction::Normal
                } else if avg_c < THERMAL_LOW_CLEAR_C {
                    ThermalAction::Downshift
                } else {
                    ThermalAction::Low
                }
            }
        };
        guard.level
    }
}

pub use crate::device_shared::thermal::{hottest_celsius, read_max_thermal_celsius};
