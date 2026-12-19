//! Sensor colour calibration for Linux `libcamerasrc` pipelines (shared by viewfinder preview, still photos, and
//! video recording). On uncalibrated sensors (OnePlus 6 `sdm845` `imx376` and `imx371` under `libcamera 0.4.0`,
//! where `/usr/share/libcamera/ipa/simple/` only ships `uncalibrated.yaml` without `Ccm:` or sensor helpers), this
//! module allows pointing `LIBCAMERA_IPA_CONFIG_PATH` at calibrated tuning YAML files and/or applying validated
//! GStreamer colour properties without touching calibrated desktop or Raspberry Pi cameras.
use std::path::{Path, PathBuf};
use std::process::Command;

/// Default on-device directory checked for Chariox-supplied `libcamera` IPA tuning YAML files (`imx376.yaml`,
/// `imx371.yaml`) when `CHARIOX_CAMERA_IPA_CONFIG_DIR` is not explicitly set.
const DEFAULT_CHARIOX_IPA_CONFIG_DIR: &str = "/usr/share/chariox/libcamera/ipa";

/// OnePlus 6 (`sdm845`) CSI/CCI libcamera path prefix. Colour overrides are scoped strictly to this hardware so
/// calibrated USB/RPi cameras remain untouched.
const ONEPLUS6_SDM845_PATH_PREFIX: &str = "/base/soc@0/cci@ac4a000/";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SensorColourProfile {
    /// Optional `LIBCAMERA_IPA_CONFIG_PATH` override directory (prepended before system IPA config paths).
    pub(crate) ipa_config_dir: Option<PathBuf>,
    /// Validated `key=value` properties applied directly to `libcamerasrc` (e.g. `colour-gains=<1.2,1.2>`,
    /// `saturation=1.2`).
    pub(crate) libcamerasrc_props: Vec<String>,
    /// Validated `key=value` properties for a `videobalance` stage (e.g. `saturation=1.25`, `contrast=1.05`).
    pub(crate) videobalance_props: Vec<String>,
}

impl SensorColourProfile {
    /// Resolve the colour calibration profile for a Linux camera node. Returns an empty profile for calibrated
    /// (non-OnePlus 6) cameras so their GStreamer pipelines stay completely unchanged.
    pub(crate) fn for_sensor(nick: &str, libcamera_path: Option<&str>) -> Self {
        let Some(path) = libcamera_path else {
            return Self::default();
        };
        if !path.starts_with(ONEPLUS6_SDM845_PATH_PREFIX) {
            return Self::default();
        }
        let ipa_config_dir = resolve_ipa_config_dir(
            std::env::var_os("CHARIOX_CAMERA_IPA_CONFIG_DIR").map(PathBuf::from),
            Path::new(DEFAULT_CHARIOX_IPA_CONFIG_DIR),
        );
        let suffix = sensor_env_suffix(nick);
        let libcamerasrc_props = suffix
            .as_deref()
            .and_then(|s| std::env::var(format!("CHARIOX_CAMERA_COLOUR_PROPS_{s}")).ok())
            .map(|raw| parse_validated_props(&raw))
            .unwrap_or_default();
        let videobalance_props = suffix
            .as_deref()
            .and_then(|s| std::env::var(format!("CHARIOX_CAMERA_VIDEOBALANCE_{s}")).ok())
            .map(|raw| parse_validated_props(&raw))
            .unwrap_or_default();
        Self {
            ipa_config_dir,
            libcamerasrc_props,
            videobalance_props,
        }
    }

    /// Apply any `LIBCAMERA_IPA_CONFIG_PATH` tuning directory to `cmd` before spawning `gst-launch-1.0`.
    pub(crate) fn apply_to_command(&self, cmd: &mut Command) {
        if let Some(dir) = &self.ipa_config_dir {
            let mut value = dir.as_os_str().to_os_string();
            if let Some(existing) = std::env::var_os("LIBCAMERA_IPA_CONFIG_PATH") {
                if !existing.is_empty() {
                    value.push(":");
                    value.push(existing);
                }
            }
            cmd.env("LIBCAMERA_IPA_CONFIG_PATH", value);
        }
    }

    /// Extra validated `libcamerasrc` element properties (`key=value`).
    pub(crate) fn source_properties(&self) -> &[String] {
        &self.libcamerasrc_props
    }

    /// Optional GStreamer `videobalance` pipeline elements (`! videobalance key=value ...`), empty when no
    /// videobalance properties are configured.
    pub(crate) fn transform_elements(&self) -> Vec<String> {
        if self.videobalance_props.is_empty() {
            return Vec::new();
        }
        let mut args = Vec::with_capacity(2 + self.videobalance_props.len());
        args.push("!".to_owned());
        args.push("videobalance".to_owned());
        args.extend(self.videobalance_props.iter().cloned());
        args
    }
}

fn resolve_ipa_config_dir(override_dir: Option<PathBuf>, default_dir: &Path) -> Option<PathBuf> {
    if let Some(dir) = override_dir.filter(|dir| dir.is_dir()) {
        return Some(dir);
    }
    default_dir.is_dir().then(|| default_dir.to_path_buf())
}

fn sensor_env_suffix(nick: &str) -> Option<String> {
    let cleaned: String = nick
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Parse space-separated `key=value` GStreamer properties, dropping any token that could alter pipeline syntax
/// (rejecting quotes, bangs, semicolons, backslashes, control characters, or empty keys/values).
pub(crate) fn parse_validated_props(raw: &str) -> Vec<String> {
    raw.split_whitespace()
        .filter(|token| is_safe_gst_prop(token))
        .map(ToOwned::to_owned)
        .collect()
}

pub(crate) fn is_safe_gst_prop(token: &str) -> bool {
    let Some((key, value)) = token.split_once('=') else {
        return false;
    };
    if key.is_empty() || value.is_empty() || token.len() > 128 {
        return false;
    }
    key.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ',' | '+' | '<' | '>')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_sdm845_sensors_get_empty_colour_profile() {
        let profile =
            SensorColourProfile::for_sensor("imx371", Some("/base/soc/i2c0mux/i2c@1/imx371@10"));
        assert_eq!(profile, SensorColourProfile::default());
        assert!(profile.transform_elements().is_empty());
    }

    #[test]
    fn prop_validation_allows_numeric_and_tuple_gains_and_rejects_injection() {
        assert_eq!(
            parse_validated_props(
                "colour-gains=<1.25,1.15> saturation=1.2 ! fakesink bad=\"x\" a;b"
            ),
            vec!["colour-gains=<1.25,1.15>", "saturation=1.2"]
        );
        assert!(!is_safe_gst_prop("=1.0"));
        assert!(!is_safe_gst_prop("saturation="));
        assert!(!is_safe_gst_prop("a\\b=1"));
    }

    #[test]
    fn transform_elements_emit_videobalance_only_when_configured() {
        let empty = SensorColourProfile::default();
        assert!(empty.transform_elements().is_empty());

        let tuned = SensorColourProfile {
            ipa_config_dir: None,
            libcamerasrc_props: Vec::new(),
            videobalance_props: vec!["saturation=1.25".into(), "contrast=1.05".into()],
        };
        assert_eq!(
            tuned.transform_elements(),
            vec!["!", "videobalance", "saturation=1.25", "contrast=1.05"]
        );
    }
}
