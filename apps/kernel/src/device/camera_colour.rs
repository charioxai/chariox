//! Sensor colour calibration for Linux `libcamerasrc` pipelines (shared by viewfinder preview, still photos, and
//! video recording). On uncalibrated OnePlus 6 (`sdm845`) sensors (`imx376` rear 2x2 binned and `imx371` front
//! un-binned 4-cell Quad-Bayer under `libcamera 0.4.0`, where `/usr/share/libcamera/ipa/simple/` only ships
//! `uncalibrated.yaml` without `blackLevel: 4096` or `Ccm:`), this module:
//! 1. Provides `imx371.yaml` and `imx376.yaml` via `LIBCAMERA_IPA_CONFIG_PATH`.
//! 2. Selects the in-process pure-Rust ISP (`camera_isp`) so `imx371` Quad-Bayer colour is recovered before
//!    scaling and both sensors get linear grey-world AWB, Sony IMX 3x3 sRGB CCM, and adaptive indoor exposure.
//!
//! Non-OnePlus 6 cameras remain completely untouched.
use super::camera_isp::RawSensorMode;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Default on-device directory checked for Chariox-supplied `libcamera` IPA tuning YAML files (`imx376.yaml`,
/// `imx371.yaml`) when `CHARIOX_CAMERA_IPA_CONFIG_DIR` is not explicitly set.
const DEFAULT_CHARIOX_IPA_CONFIG_DIR: &str = "/usr/share/chariox/libcamera/ipa";

/// OnePlus 6 (`sdm845`) CSI/CCI libcamera path prefix. Colour overrides are scoped strictly to this hardware so
/// calibrated USB/RPi cameras remain untouched.
const ONEPLUS6_SDM845_PATH_PREFIX: &str = "/base/soc@0/cci@ac4a000/";

/// Sony IMX371 (un-binned 10-bit Quad-Bayer) IPA tuning with explicit 10-bit 64 optical black pedestal.
/// Uses a raw string literal (never `\` line continuations, which strip leading indentation in Rust).
const ONEPLUS6_IMX371_IPA_YAML: &str = r#"# SPDX-License-Identifier: CC0-1.0
%YAML 1.1
---
version: 1
algorithms:
  - BlackLevel:
      blackLevel: 4096
  - Awb:
  - Lut:
  - Agc:
...
"#;

/// Sony IMX376 (2x2 binned Bayer) IPA tuning letting libcamera run adaptive BlackLevel without crushing
/// low-light R/B channels under a fixed 4096 pedestal; Rust ISP removes any residual pedestal per channel.
const ONEPLUS6_IMX376_IPA_YAML: &str = r#"# SPDX-License-Identifier: CC0-1.0
%YAML 1.1
---
version: 1
algorithms:
  - BlackLevel:
  - Awb:
  - Lut:
  - Agc:
...
"#;

/// Native `libcamerasrc` `RGB24` stream parameters for OnePlus 6 sensors processed by `camera_isp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RawIspSpec {
    pub(crate) src_width: u32,
    pub(crate) src_height: u32,
    pub(crate) mode: RawSensorMode,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SensorColourProfile {
    /// Optional `LIBCAMERA_IPA_CONFIG_PATH` override directory (prepended before system IPA config paths).
    pub(crate) ipa_config_dir: Option<PathBuf>,
    /// Native raw-RGB ISP specification for uncalibrated OnePlus 6 `imx371`/`imx376` sensors.
    pub(crate) raw_isp: Option<RawIspSpec>,
    /// Validated `key=value` properties applied directly to `libcamerasrc` (e.g. `colour-gains=<1.2,1.2>`,
    /// `saturation=1.2`).
    pub(crate) libcamerasrc_props: Vec<String>,
    /// Validated `key=value` properties for a `videobalance` stage (e.g. `saturation=1.25`, `contrast=1.05`).
    pub(crate) videobalance_props: Vec<String>,
}

impl SensorColourProfile {
    /// Resolve the colour calibration profile for a Linux camera node. Returns an empty profile for calibrated
    /// (non-OnePlus 6) cameras so their GStreamer pipelines stay completely unchanged.
    pub(crate) fn for_sensor(
        nick: &str,
        libcamera_path: Option<&str>,
        runtime_dir: Option<&Path>,
    ) -> Self {
        let Some(path) = libcamera_path else {
            return Self::default();
        };
        if !path.starts_with(ONEPLUS6_SDM845_PATH_PREFIX) {
            return Self::default();
        }
        let ipa_config_dir = resolve_ipa_config_dir(
            std::env::var_os("CHARIOX_CAMERA_IPA_CONFIG_DIR").map(PathBuf::from),
            Path::new(DEFAULT_CHARIOX_IPA_CONFIG_DIR),
            runtime_dir,
        );
        let raw_isp = oneplus6_raw_isp_spec(nick);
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
            raw_isp,
            libcamerasrc_props,
            videobalance_props,
        }
    }

    /// Apply any `LIBCAMERA_IPA_CONFIG_PATH` tuning directory to `cmd` before spawning `gst-launch-1.0`.
    /// Prepends both `<dir>` and `<dir>/simple` so `libcamera` 0.4+ finds `imx371.yaml`/`imx376.yaml`
    /// whether the proxy appends the IPA module name or searches the directory directly.
    pub(crate) fn apply_to_command(&self, cmd: &mut Command) {
        if let Some(dir) = &self.ipa_config_dir {
            let mut value = dir.as_os_str().to_os_string();
            let simple_dir = dir.join("simple");
            if simple_dir.is_dir() {
                value.push(":");
                value.push(simple_dir.as_os_str());
            }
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

fn oneplus6_raw_isp_spec(nick: &str) -> Option<RawIspSpec> {
    match nick.to_ascii_lowercase().as_str() {
        "imx371" => Some(RawIspSpec {
            src_width: 4096,
            src_height: 2160,
            mode: RawSensorMode::QuadBayerSoftIsp,
        }),
        "imx376" => Some(RawIspSpec {
            src_width: 2560,
            src_height: 1600,
            mode: RawSensorMode::StandardRgb,
        }),
        _ => None,
    }
}

fn resolve_ipa_config_dir(
    override_dir: Option<PathBuf>,
    default_dir: &Path,
    runtime_dir: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(dir) = override_dir.filter(|dir| dir.is_dir()) {
        return Some(dir);
    }
    if default_dir.is_dir() {
        return Some(default_dir.to_path_buf());
    }
    runtime_dir.and_then(ensure_runtime_ipa_config_dir)
}

/// Materialize `imx371.yaml` and `imx376.yaml` (`BlackLevel: 4096`) under `<runtime_dir>/chariox-camera-ipa/simple/`
/// so stock Mobian OnePlus 6 kernels immediately get proper optical black-level subtraction without touching `/usr`.
fn ensure_runtime_ipa_config_dir(runtime_dir: &Path) -> Option<PathBuf> {
    if !runtime_dir.is_dir() {
        return None;
    }
    let root = runtime_dir.join("chariox-camera-ipa");
    let simple = root.join("simple");
    std::fs::create_dir_all(&simple).ok()?;
    for (sensor, yaml) in [
        ("imx371.yaml", ONEPLUS6_IMX371_IPA_YAML),
        ("imx376.yaml", ONEPLUS6_IMX376_IPA_YAML),
    ] {
        for dir in [&root, &simple] {
            let path = dir.join(sensor);
            let needs_write = std::fs::read_to_string(&path)
                .map(|existing| existing != yaml)
                .unwrap_or(true);
            if needs_write {
                let _ = std::fs::write(&path, yaml);
            }
        }
    }
    Some(root)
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
    use crate::test_support::TestTempDir;

    #[test]
    fn non_sdm845_sensors_get_empty_colour_profile() {
        let profile = SensorColourProfile::for_sensor(
            "imx371",
            Some("/base/soc/i2c0mux/i2c@1/imx371@10"),
            None,
        );
        assert_eq!(profile, SensorColourProfile::default());
        assert!(profile.transform_elements().is_empty());
    }

    #[test]
    fn oneplus6_sensors_get_raw_isp_and_materialized_black_level_ipa_yaml() {
        let temp = TestTempDir::new("camera-colour-ipa");
        let front = SensorColourProfile::for_sensor(
            "imx371",
            Some("/base/soc@0/cci@ac4a000/i2c-bus@0/camera@10"),
            Some(temp.path()),
        );
        assert_eq!(
            front.raw_isp,
            Some(RawIspSpec {
                src_width: 4096,
                src_height: 2160,
                mode: RawSensorMode::QuadBayerSoftIsp,
            })
        );
        let ipa_dir = front.ipa_config_dir.expect("runtime IPA dir materialized");
        let imx371_yaml = std::fs::read_to_string(ipa_dir.join("simple/imx371.yaml")).unwrap();
        let imx371_doc: serde_yaml::Value = serde_yaml::from_str(&imx371_yaml)
            .unwrap_or_else(|err| panic!("imx371.yaml must be valid YAML: {err}\n{imx371_yaml}"));
        assert_eq!(imx371_doc["version"].as_u64(), Some(1), "{imx371_yaml}");
        let imx371_algos = imx371_doc["algorithms"]
            .as_sequence()
            .expect("imx371.yaml algorithms sequence");
        assert_eq!(imx371_algos.len(), 4, "{imx371_yaml}");
        assert_eq!(
            imx371_algos[0]["BlackLevel"]["blackLevel"].as_u64(),
            Some(4096),
            "imx371.yaml must nest blackLevel: 4096 under BlackLevel:\n{imx371_yaml}"
        );
        assert!(imx371_algos[1].as_mapping().unwrap().contains_key("Awb"));
        assert!(imx371_algos[2].as_mapping().unwrap().contains_key("Lut"));
        assert!(imx371_algos[3].as_mapping().unwrap().contains_key("Agc"));

        let imx376_yaml = std::fs::read_to_string(ipa_dir.join("simple/imx376.yaml")).unwrap();
        let imx376_doc: serde_yaml::Value = serde_yaml::from_str(&imx376_yaml)
            .unwrap_or_else(|err| panic!("imx376.yaml must be valid YAML: {err}\n{imx376_yaml}"));
        assert_eq!(imx376_doc["version"].as_u64(), Some(1), "{imx376_yaml}");
        let imx376_algos = imx376_doc["algorithms"]
            .as_sequence()
            .expect("imx376.yaml algorithms sequence");
        assert_eq!(imx376_algos.len(), 4, "{imx376_yaml}");
        assert_eq!(
            imx376_algos[0].as_mapping().unwrap().get("BlackLevel"),
            Some(&serde_yaml::Value::Null),
            "imx376.yaml must leave BlackLevel adaptive (null):\n{imx376_yaml}"
        );
        assert!(imx376_algos[1].as_mapping().unwrap().contains_key("Awb"));
        assert!(imx376_algos[2].as_mapping().unwrap().contains_key("Lut"));
        assert!(imx376_algos[3].as_mapping().unwrap().contains_key("Agc"));

        let rear = SensorColourProfile::for_sensor(
            "imx376",
            Some("/base/soc@0/cci@ac4a000/i2c-bus@1/camera@10"),
            Some(temp.path()),
        );
        assert_eq!(
            rear.raw_isp,
            Some(RawIspSpec {
                src_width: 2560,
                src_height: 1600,
                mode: RawSensorMode::StandardRgb,
            })
        );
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
            raw_isp: None,
            libcamerasrc_props: Vec::new(),
            videobalance_props: vec!["saturation=1.25".into(), "contrast=1.05".into()],
        };
        assert_eq!(
            tuned.transform_elements(),
            vec!["!", "videobalance", "saturation=1.25", "contrast=1.05"]
        );
    }
}
