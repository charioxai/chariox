// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Wired headphones in a call (row 1848).
//!
//! The call's sound reaches the codec on the line that also feeds the headphone jack, so moving it from the ear to
//! the headphones is a matter of the codec's own switches: the card's profile, the modem's voice path and the switch
//! that cuts the microphone stay as they are. The agent's voice and the end tones take the same line and move along.
//! The loudspeaker has its own line; a call on it stays there until the person turns it off.

use super::mixer::{AlsaMixer, MixerValues};
use crate::error::DaemonError;

/// The switches of one device's headphone jack: they come from the device pack's `audio` data
/// (`{"q6_dsp": {"headphones": {...}}}`). Without them the jack is not used in calls.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct DspHeadphones {
    /// The card's own signal, `on` while something is plugged in.
    pub jack: String,
    pub outputs: Vec<DspSwitch>,
    /// Closes the ear while the headphones play.
    pub earpiece: DspSwitch,
    #[serde(default)]
    pub microphone: Option<DspHeadsetMicrophone>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct DspSwitch {
    pub control: String,
    pub plugged: String,
    pub unplugged: String,
}

/// The headset's microphone on the channel of the phone's own one. That channel's cut comes after these switches.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct DspHeadsetMicrophone {
    pub jack: String,
    pub switches: Vec<DspSwitch>,
}

/// What the switches are for now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Until {
    /// The call goes on: without headphones the ear is open, unless the loudspeaker plays.
    CallGoesOn { speaker: bool },
    /// The call ends: the everyday sound profile opens for the jack what it needs.
    CallEnds,
}

/// What is plugged in: the headphones, and whether they have a microphone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Plugged {
    pub(super) headphones: bool,
    microphone: bool,
}

impl DspHeadphones {
    pub(super) fn plugged(&self, mixer: &AlsaMixer) -> Result<Plugged, DaemonError> {
        let headphones = mixer.card_signal(&self.jack)?;
        let microphone = match &self.microphone {
            Some(microphone) if headphones => mixer.card_signal(&microphone.jack)?,
            _ => false,
        };
        Ok(Plugged {
            headphones,
            microphone,
        })
    }

    /// Moves the call to the headphones or back. The new output opens before the old one closes, so a switch that
    /// fails leaves the person with sound. The switch that cuts the microphone is never touched here.
    pub(super) fn follow(
        &self,
        mixer: &AlsaMixer,
        plugged: Plugged,
        until: Until,
    ) -> Result<(), DaemonError> {
        let now = mixer.read()?;
        let changes = self.changes(plugged, until);
        // All or nothing: a card without one of the switches keeps its sound where it is.
        if let Some((missing, _)) = changes
            .iter()
            .find(|(control, _)| !now.contains_key(*control))
        {
            return Err(super::refuse(
                "calls_audio_path_missing",
                format!("This phone's sound driver has no `{missing}`."),
                false,
            ));
        }
        for (control, value) in changes {
            if now[control] != value {
                mixer.set(control, value)?;
            }
        }
        Ok(())
    }

    /// Every switch of the jack as it is now.
    pub(super) fn values(&self, mixer: &AlsaMixer) -> Result<MixerValues, DaemonError> {
        let mut now = mixer.read()?;
        now.retain(|control, _| self.switches().any(|switch| switch.control == *control));
        Ok(now)
    }

    /// Puts back what [`Self::values`] read.
    pub(super) fn put_back(
        &self,
        mixer: &AlsaMixer,
        before: &MixerValues,
    ) -> Result<(), DaemonError> {
        let now = mixer.read()?;
        for (control, value) in before {
            if now.get(control) != Some(value) {
                mixer.set(control, value)?;
            }
        }
        Ok(())
    }

    fn switches(&self) -> impl Iterator<Item = &DspSwitch> {
        let microphone = self.microphone.iter();
        let microphone = microphone.flat_map(|microphone| microphone.switches.iter());
        (self.outputs.iter())
            .chain([&self.earpiece])
            .chain(microphone)
    }

    fn changes(&self, plugged: Plugged, until: Until) -> Vec<(&str, &str)> {
        let goes_on = until != Until::CallEnds;
        let headphones = goes_on && plugged.headphones;
        let headset = headphones && plugged.microphone;
        let outputs = self.outputs.iter().map(|switch| switch.put(headphones));
        let microphone = self
            .microphone
            .iter()
            .flat_map(|microphone| microphone.switches.iter().map(|switch| switch.put(headset)));
        // The loudspeaker's profile keeps the ear closed, and so does the everyday one.
        let ear = (headphones || until == Until::CallGoesOn { speaker: false })
            .then(|| self.earpiece.put(headphones));
        if headphones {
            outputs.chain(microphone).chain(ear).collect()
        } else {
            ear.into_iter().chain(microphone).chain(outputs).collect()
        }
    }
}

impl DspSwitch {
    fn put(&self, plugged: bool) -> (&str, &str) {
        let value = if plugged {
            &self.plugged
        } else {
            &self.unplugged
        };
        (&self.control, value)
    }
}
