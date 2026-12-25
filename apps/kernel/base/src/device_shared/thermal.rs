use std::path::Path;

pub const DEFAULT_THERMAL_ROOT: &str = "/sys/class/thermal";

/// The hottest part of this machine now; `None` where it does not say.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub fn hottest_celsius() -> Option<f64> {
    read_max_thermal_celsius(Path::new(DEFAULT_THERMAL_ROOT))
}

/// This machine is not asked how warm it is off Linux.
#[cfg(any(not(target_os = "linux"), chariox_device_unsupported))]
pub fn hottest_celsius() -> Option<f64> {
    None
}

/// Read the highest valid thermal zone temperature (Celsius) from a Linux `/sys/class/thermal` tree.
/// Unreadable zones and non-physical sentinel readings (`<= 0 C` or `>= 150 C`) are ignored; returns
/// `None` on hosts without thermal sysfs zones so desktop/VM environments run unhindered.
pub fn read_max_thermal_celsius(thermal_root: &Path) -> Option<f64> {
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
