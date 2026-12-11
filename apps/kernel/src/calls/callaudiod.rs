//! callaudiod, the phone shell's call audio daemon (org.mobian_project.CallAudio on the owner's session bus):
//! it switches the sound card between its normal profile and the UCM "Voice Call" verb (earpiece, microphone and
//! the modem's voice routes). Reached through `busctl --user`, like the phone shell's own clients reach it.

use std::time::Duration;

use crate::error::DaemonError;
use crate::runtime::bounded_process::BoundedCommandExt as _;

const BUS_NAME: &str = "org.mobian_project.CallAudio";
const OBJECT_PATH: &str = "/org/mobian_project/CallAudio";
const INTERFACE: &str = "org.mobian_project.CallAudio";
/// callaudiod answers once the sound server has switched the card profile.
const CALL_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallAudioMode {
    Default,
    Call,
}

impl CallAudioMode {
    fn wire_value(self) -> &'static str {
        match self {
            Self::Default => "0",
            Self::Call => "1",
        }
    }

    fn describe(self) -> &'static str {
        match self {
            Self::Default => "normal mode",
            Self::Call => "call mode",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CallAudioDaemon {
    busctl: String,
}

impl CallAudioDaemon {
    pub fn new(busctl: impl Into<String>) -> Self {
        Self {
            busctl: busctl.into(),
        }
    }

    /// `SelectMode(u) -> b`. callaudiod answers `false` when it found no sound card it can drive: it needs a card
    /// with both a speaker and an earpiece port, and logs "lacks speaker and/or earpiece port" when it has none.
    pub fn select_mode(&self, mode: CallAudioMode) -> Result<(), DaemonError> {
        let mut command = crate::process_spawn::command(&self.busctl);
        command.args([
            "--user",
            "--timeout=10",
            "call",
            BUS_NAME,
            OBJECT_PATH,
            INTERFACE,
            "SelectMode",
            "u",
            mode.wire_value(),
        ]);
        let output = command
            .output_with_deadline(CALL_TIMEOUT)
            .map_err(|error| {
                super::refuse(
                    "calls_audio_mode_unavailable",
                    format!(
                        "callaudiod could not be asked for {}: {error}.",
                        mode.describe()
                    ),
                    true,
                )
            })?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !output.status.success() {
            return Err(super::refuse(
                "calls_audio_mode_unavailable",
                format!(
                    "callaudiod did not answer the switch to {} ({}): {}. It runs in the phone user's session \
                     (package callaudiod).",
                    mode.describe(),
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
                true,
            ));
        }
        match stdout.trim() {
            "b true" => Ok(()),
            "b false" => Err(super::refuse(
                "calls_audio_mode_refused",
                format!(
                    "callaudiod refused the switch to {}: it has no sound card with a speaker and an earpiece port \
                     (see `journalctl --user -t callaudiod`; the sound server lost the card's normal profile).",
                    mode.describe()
                ),
                true,
            )),
            other => Err(super::refuse(
                "calls_audio_mode_unavailable",
                format!(
                    "callaudiod answered the switch to {} with `{other}`, not a boolean.",
                    mode.describe()
                ),
                true,
            )),
        }
    }
}
