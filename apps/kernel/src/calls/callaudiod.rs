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
        self.call_bool(
            "SelectMode",
            "u",
            mode.wire_value(),
            mode.describe(),
            "calls_audio_mode_unavailable",
            "calls_audio_mode_refused",
        )
    }

    /// `MuteMic(b) -> b`: the person's microphone in the call.
    pub fn mute_mic(&self, muted: bool) -> Result<(), DaemonError> {
        self.call_bool(
            "MuteMic",
            "b",
            if muted { "true" } else { "false" },
            if muted {
                "a muted microphone"
            } else {
                "an open microphone"
            },
            "calls_audio_mic_refused",
            "calls_audio_mic_refused",
        )
    }

    /// `EnableSpeaker(b) -> b`: the loudspeaker instead of the earpiece or headset.
    pub fn enable_speaker(&self, speaker: bool) -> Result<(), DaemonError> {
        self.call_bool(
            "EnableSpeaker",
            "b",
            if speaker { "true" } else { "false" },
            if speaker {
                "the loudspeaker"
            } else {
                "the earpiece"
            },
            "calls_audio_speaker_refused",
            "calls_audio_speaker_refused",
        )
    }

    fn call_bool(
        &self,
        method: &str,
        signature: &str,
        value: &str,
        describe: &str,
        unavailable: &str,
        refused: &str,
    ) -> Result<(), DaemonError> {
        let mut command = crate::process_spawn::command(&self.busctl);
        command.args([
            "--user",
            "--timeout=10",
            "call",
            BUS_NAME,
            OBJECT_PATH,
            INTERFACE,
            method,
            signature,
            value,
        ]);
        let output = command
            .output_with_deadline(CALL_TIMEOUT)
            .map_err(|error| {
                super::refuse(
                    unavailable,
                    format!("callaudiod could not be asked for {describe}: {error}."),
                    true,
                )
            })?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !output.status.success() {
            return Err(super::refuse(
                unavailable,
                format!(
                    "callaudiod did not answer the switch to {describe} ({}): {}. It runs in the phone user's \
                     session (package callaudiod).",
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
                true,
            ));
        }
        match stdout.trim() {
            "b true" => Ok(()),
            "b false" => Err(super::refuse(
                refused,
                format!(
                    "callaudiod refused the switch to {describe}: it has no sound card with a speaker and an \
                     earpiece port (see `journalctl --user -t callaudiod`; the sound server lost the card's normal \
                     profile)."
                ),
                true,
            )),
            other => Err(super::refuse(
                unavailable,
                format!("callaudiod answered the switch to {describe} with `{other}`, not a boolean."),
                true,
            )),
        }
    }
}
