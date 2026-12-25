// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Call audio of a generic Linux phone: the phone shell's call audio daemon (callaudiod) switches the sound card to
//! its UCM "Voice Call" verb, mutes the microphone and turns the loudspeaker on. The person talks through the
//! phone; the kernel has no streams of its own into the call, so an agent cannot talk on it. This is what a machine
//! uses when no device pack serves `audio` (or a pack asks for `builtin:callaudiod`).

use std::sync::{Mutex, MutexGuard};

use super::bridge::{
    BridgeHandle, CallAudioBridge, CallAudioModeState, CallAudioUse, CallStreams,
    DEFAULT_CALL_SAMPLE_RATE_HZ,
};
use super::callaudiod::{CallAudioDaemon, CallAudioMode};
use super::modem::validate_call_id;
use super::speaker_profile::{SpeakerProfileSwitcher, VoiceCallProfiles};
use crate::error::DaemonError;
use crate::local::CallAudioRoute;

/// The label a generic handle carries instead of a PCM: the kernel opens no stream on it.
pub const NO_KERNEL_STREAM: &str = "none";

struct Active {
    call_id: String,
    route: CallAudioRoute,
}

pub struct GenericCallAudioBridge {
    call_audio: CallAudioDaemon,
    speaker_profile: SpeakerProfileSwitcher,
    active: Mutex<Option<Active>>,
}

impl Default for GenericCallAudioBridge {
    fn default() -> Self {
        Self::new(None)
    }
}

impl GenericCallAudioBridge {
    pub fn new(profiles: Option<VoiceCallProfiles>) -> Self {
        Self::with_binaries("busctl", "pactl", profiles)
    }

    pub fn with_binaries(
        busctl: impl Into<String>,
        pactl: impl Into<String>,
        profiles: Option<VoiceCallProfiles>,
    ) -> Self {
        let mut speaker_profile = SpeakerProfileSwitcher::new(pactl);
        if let Some(names) = profiles {
            speaker_profile = speaker_profile.with_profiles(names);
        }
        Self {
            call_audio: CallAudioDaemon::new(busctl),
            speaker_profile,
            active: Mutex::new(None),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<Active>> {
        self.active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn not_bridged(call_id: &str) -> DaemonError {
        super::refuse(
            "calls_bridge_inactive",
            format!("Call `{call_id}` is not bridged."),
            false,
        )
    }
}

fn no_kernel_voice() -> DaemonError {
    super::refuse(
        "calls_voice_unavailable",
        "This phone gives the kernel no call audio streams, so only a person can talk on its calls.",
        false,
    )
}

impl CallAudioBridge for GenericCallAudioBridge {
    fn start_bridge(
        &self,
        call_id: &str,
        audio_use: CallAudioUse,
    ) -> Result<BridgeHandle, DaemonError> {
        validate_call_id(call_id)?;
        if audio_use == CallAudioUse::KernelVoice {
            return Err(no_kernel_voice());
        }
        let mut active = self.lock();
        if let Some(current) = active.as_ref() {
            return Err(super::refuse(
                "calls_bridge_already_active",
                format!(
                    "The phone's call audio is in use by call `{}`.",
                    current.call_id
                ),
                false,
            ));
        }
        let call_audio_mode = match self.call_audio.select_mode(CallAudioMode::Call) {
            Ok(()) => CallAudioModeState::Call,
            Err(error) => CallAudioModeState::AudioModeRefused {
                reason: error.to_string(),
            },
        };
        *active = Some(Active {
            call_id: call_id.to_string(),
            route: CallAudioRoute::default(),
        });
        Ok(BridgeHandle {
            call_id: call_id.to_string(),
            playback_target: NO_KERNEL_STREAM.to_string(),
            capture_source: NO_KERNEL_STREAM.to_string(),
            sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
            channels: 1,
            call_audio_mode,
            audio_use,
        })
    }

    fn stop_bridge(&self, call_id: &str) -> Result<(), DaemonError> {
        validate_call_id(call_id)?;
        let Some(current) = self.lock().take_if(|current| current.call_id == call_id) else {
            return Ok(());
        };
        if current.route.speaker {
            let _ = self.call_audio.enable_speaker(false);
        }
        if current.route.muted {
            let _ = self.call_audio.mute_mic(false);
        }
        let _ = self.call_audio.select_mode(CallAudioMode::Default);
        Ok(())
    }

    fn set_audio_route(
        &self,
        call_id: &str,
        muted: bool,
        speaker: bool,
    ) -> Result<(), DaemonError> {
        let mut active = self.lock();
        let current = active
            .as_mut()
            .filter(|current| current.call_id == call_id)
            .ok_or_else(|| Self::not_bridged(call_id))?;
        if current.route.muted != muted {
            self.call_audio.mute_mic(muted)?;
            current.route.muted = muted;
        }
        if current.route.speaker != speaker {
            // callaudiod first; on cards whose UCM splits earpiece and speaker into two profiles it reports success
            // without switching, so the card profile is switched as well.
            let _ = self.call_audio.enable_speaker(speaker);
            self.speaker_profile
                .set_speaker(speaker)
                .and_then(|route| self.speaker_profile.verify_speaker(&route, speaker))?;
            current.route.speaker = speaker;
        }
        Ok(())
    }

    fn audio_route(&self, call_id: &str) -> Option<CallAudioRoute> {
        self.lock()
            .as_ref()
            .filter(|current| current.call_id == call_id)
            .map(|current| current.route)
    }

    fn hand_to_person(&self, call_id: &str) -> Result<(), DaemonError> {
        self.lock()
            .as_ref()
            .filter(|current| current.call_id == call_id)
            .map(|_| ())
            .ok_or_else(|| Self::not_bridged(call_id))
    }

    fn hand_to_kernel_voice(&self, _call_id: &str) -> Result<(), DaemonError> {
        Err(no_kernel_voice())
    }

    fn open_streams(&self, _handle: &BridgeHandle) -> Result<CallStreams, DaemonError> {
        Err(no_kernel_voice())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    /// A `busctl` that answers `b true` to every call and logs its arguments.
    fn fake_busctl(dir: &std::path::Path) -> std::path::PathBuf {
        let path = dir.join("busctl");
        let log = dir.join("busctl.log");
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\necho 'b true'\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn a_generic_phone_switches_call_mode_and_gives_the_kernel_no_streams() {
        let dir = tempfile::tempdir().unwrap();
        let bridge = GenericCallAudioBridge::with_binaries(
            fake_busctl(dir.path()).display().to_string(),
            dir.path().join("no-pactl").display().to_string(),
            None,
        );
        let handle = bridge.start_bridge("4", CallAudioUse::Person).unwrap();
        assert_eq!(handle.call_audio_mode, CallAudioModeState::Call);
        assert_eq!(handle.capture_source, NO_KERNEL_STREAM);
        let refused = bridge.open_streams(&handle).err().unwrap();
        assert!(refused.to_string().contains("only a person"), "{refused}");
        assert!(bridge.hand_to_kernel_voice("4").is_err());
        assert!(bridge.start_bridge("5", CallAudioUse::Person).is_err());
        bridge.set_audio_route("4", true, false).unwrap();
        assert_eq!(
            bridge.audio_route("4"),
            Some(CallAudioRoute {
                muted: true,
                speaker: false
            })
        );
        bridge.stop_bridge("4").unwrap();
        assert_eq!(bridge.audio_route("4"), None);
        let log = std::fs::read_to_string(dir.path().join("busctl.log")).unwrap();
        let calls: Vec<&str> = log
            .lines()
            .filter_map(|line| line.rsplit(" org.mobian_project.CallAudio ").next())
            .collect();
        assert_eq!(
            calls,
            [
                "SelectMode u 1",
                "MuteMic b true",
                "MuteMic b false",
                "SelectMode u 0"
            ],
            "{log}"
        );
    }

    #[test]
    fn kernel_voice_calls_are_refused_before_anything_changes() {
        let dir = tempfile::tempdir().unwrap();
        let bridge = GenericCallAudioBridge::with_binaries(
            fake_busctl(dir.path()).display().to_string(),
            dir.path().join("no-pactl").display().to_string(),
            None,
        );
        assert!(bridge.start_bridge("4", CallAudioUse::KernelVoice).is_err());
        assert!(!dir.path().join("busctl.log").exists());
    }
}
