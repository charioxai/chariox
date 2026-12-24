// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Direct PipeWire/PulseAudio card-profile switching for loudspeaker vs. earpiece during a call.
//!
//! On phones whose ALSA UCM2 Voice Call verb splits `Earpiece` and `Speaker` into separate card
//! profiles (`Voice Call (Earpiece, Mic)` and `Voice Call (Mic, Speaker)`) with unknown port
//! availability, `callaudiod`'s `EnableSpeaker` logs `"no available output found!"` and returns
//! `true` without changing the card profile or sink. Switching the card profile directly via
//! `pactl` needs a settled output and microphone on the same card before reporting success.

use std::time::{Duration, Instant};

use crate::error::DaemonError;
use crate::runtime::bounded_process::BoundedCommandExt as _;

const PACTL_TIMEOUT: Duration = Duration::from_secs(5);
/// A stream the sound server closes for a new route can hold it for the sound driver's own 5 s, and a route closes two
/// (row 2238).
pub(super) const ROUTE_TIMEOUT: Duration = Duration::from_secs(12);
/// The agent's words wait for this answer.
const VOLUME_TIMEOUT: Duration = Duration::from_secs(1);
const VERIFY_ATTEMPTS: usize = 20;
const SOURCE_MUTE_RESTORE_ATTEMPTS: usize = 10;
const VERIFY_STEP: Duration = Duration::from_millis(50);
const SINK_ATTEMPTS: usize = 10;
/// As many looks as fit into [`ROUTE_TIMEOUT`], should every answer come at once.
const CLOSED_ATTEMPTS: u128 = ROUTE_TIMEOUT.as_millis() / VERIFY_STEP.as_millis();

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioCard {
    pub name: String,
    pub profiles: Vec<String>,
    pub active_profile: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceCallCard {
    pub card_name: String,
    pub earpiece_profile: String,
    pub speaker_profile: String,
    pub active_profile: Option<String>,
}

/// The card profile names of a device's earpiece and loudspeaker call routes, from its pack's `audio` data
/// (`"voice_call_profiles": {"earpiece": "...", "speaker": "..."}`). Without them the switcher looks for "Voice Call"
/// profiles naming a microphone and the earpiece or the speaker, which is how ALSA UCM2 names them.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceCallProfiles {
    pub earpiece: String,
    pub speaker: String,
}

#[derive(Debug, Clone)]
pub struct SpeakerProfileSwitcher {
    pactl: String,
    names: Option<VoiceCallProfiles>,
}

impl VoiceCallCard {
    fn profile(&self, speaker: bool) -> &str {
        if speaker {
            &self.speaker_profile
        } else {
            &self.earpiece_profile
        }
    }
}

impl SpeakerProfileSwitcher {
    pub fn new(pactl: impl Into<String>) -> Self {
        Self {
            pactl: pactl.into(),
            names: None,
        }
    }

    pub(super) fn pactl(&self) -> &str {
        &self.pactl
    }

    /// Uses the device's own profile names instead of looking for them.
    pub fn with_profiles(mut self, names: VoiceCallProfiles) -> Self {
        self.names = Some(names);
        self
    }

    pub fn set_speaker(&self, speaker: bool) -> Result<VoiceCallCard, DaemonError> {
        let cards = self.list_cards()?;
        let found = match &self.names {
            Some(names) => select_named_voice_call_card(&cards, names),
            None => select_voice_call_card(&cards),
        };
        let route = found.ok_or_else(|| {
            super::refuse(
                "calls_audio_speaker_refused",
                "No sound card with both Voice Call earpiece and speaker profiles was found.",
                true,
            )
        })?;
        self.run_pactl_within(
            ROUTE_TIMEOUT,
            &["set-card-profile", &route.card_name, route.profile(speaker)],
            route_label(speaker),
            "calls_audio_speaker_refused",
        )?;
        Ok(route)
    }

    pub fn verify_speaker(&self, route: &VoiceCallCard, speaker: bool) -> Result<(), DaemonError> {
        // WirePlumber can recreate the endpoints after pactl returns. Require
        // consecutive observations on the same card across that transition.
        let mut previous = false;
        for attempt in 0..VERIFY_ATTEMPTS {
            let sinks = self.endpoints("sinks")?;
            let sources = self.endpoints("sources")?;
            let confirmed = self.list_cards()?.iter().any(|card| {
                card.name == route.card_name
                    && card.active_profile.as_deref() == Some(route.profile(speaker))
            }) && endpoints_match(&route.card_name, &sinks, &sources, speaker);
            if confirmed && previous {
                return Ok(());
            }
            previous = confirmed;
            if attempt + 1 < VERIFY_ATTEMPTS {
                std::thread::sleep(VERIFY_STEP);
            }
        }
        Err(super::refuse(
            "calls_audio_speaker_unverified",
            format!(
                "The phone could not confirm {} and its microphone. Try again.",
                route_label(speaker)
            ),
            true,
        ))
    }

    /// The sound server's sink of the call. It is one sink for both outputs, and its name need not follow the switch
    /// from the ear to the loudspeaker. The phone's sound service may still be making it when the call has just begun.
    pub fn call_sink(&self) -> Result<String, DaemonError> {
        for attempt in 0..SINK_ATTEMPTS {
            let found = self.endpoints("sinks")?.into_iter().find(|name| {
                name.starts_with("alsa_output.")
                    && name.contains(".Voice_Call__")
                    && name.ends_with("__sink")
            });
            if let Some(sink) = found {
                return Ok(sink);
            }
            if attempt + 1 < SINK_ATTEMPTS {
                std::thread::sleep(VERIFY_STEP);
            }
        }
        Err(super::refuse(
            "calls_audio_sink_missing",
            "The phone has no call sound.",
            true,
        ))
    }

    /// Runs `change` while the sound server has let go of the card behind `sink`, and gives the card back to it. Never
    /// runs it while the card is still in use.
    pub fn with_sink_closed(
        &self,
        sink: &str,
        change: impl FnOnce() -> Result<(), DaemonError>,
    ) -> Result<(), DaemonError> {
        let suspend = |on: &str| {
            self.run_pactl_within(
                ROUTE_TIMEOUT,
                &["suspend-sink", sink, on],
                "pausing the call sound",
                "calls_audio_sink_busy",
            )
            .map(drop)
        };
        let until = Instant::now() + ROUTE_TIMEOUT;
        let changed = suspend("1")
            .and_then(|()| self.wait_until_closed(sink, until))
            .and_then(|()| change());
        let given_back = suspend("0");
        changed.and(given_back)
    }

    /// The server answers for its streams while the sound driver still holds one of them, so an answer that says "open" is
    /// asked again until `until`.
    fn wait_until_closed(&self, sink: &str, until: Instant) -> Result<(), DaemonError> {
        for _ in 0..CLOSED_ATTEMPTS {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let sinks = self.run_pactl_within(
                left,
                &["list", "sinks", "short"],
                "audio route inspection",
                "calls_audio_sink_busy",
            )?;
            let closed = sinks.lines().any(|line| {
                line.split_whitespace().nth(1) == Some(sink)
                    && line.split_whitespace().last() == Some("SUSPENDED")
            });
            if closed {
                return Ok(());
            }
            std::thread::sleep(VERIFY_STEP.min(left));
        }
        Err(super::refuse(
            "calls_audio_sink_busy",
            "The phone's call sound did not let go of the sound card.",
            true,
        ))
    }

    fn list_cards(&self) -> Result<Vec<AudioCard>, DaemonError> {
        let stdout = self.run_pactl_within(
            ROUTE_TIMEOUT,
            &["list", "cards"],
            "card profile inspection",
            "calls_audio_speaker_refused",
        )?;
        Ok(parse_cards(&stdout))
    }

    fn endpoints(&self, kind: &str) -> Result<Vec<String>, DaemonError> {
        let stdout = self.run_pactl_within(
            ROUTE_TIMEOUT,
            &["list", kind, "short"],
            "audio route inspection",
            "calls_audio_speaker_refused",
        )?;
        Ok(parse_endpoint_names(&stdout))
    }

    /// Reads the current default PipeWire/PulseAudio audio source name.
    pub fn default_source(&self) -> Result<String, DaemonError> {
        let stdout = self.run_pactl(
            &["get-default-source"],
            "default source inspection",
            "calls_audio_mic_unverified",
        )?;
        Ok(stdout.trim().to_string())
    }

    /// Switches away from an internal secondary/top microphone (`HiFi__Mic2__source`) to its
    /// sibling mouth-facing bottom microphone (`HiFi__Mic1__source`) on the same ALSA card when
    /// returning to HiFi after a call. Retries briefly while WirePlumber settles the HiFi profile.
    /// External headsets, Bluetooth, and USB mics are untouched.
    pub fn restore_hifi_speech_source(&self) -> Result<Option<String>, DaemonError> {
        for attempt in 0..SOURCE_MUTE_RESTORE_ATTEMPTS {
            let current = self.default_source()?;
            if current.contains(".Voice_Call__") {
                if attempt + 1 < SOURCE_MUTE_RESTORE_ATTEMPTS {
                    std::thread::sleep(VERIFY_STEP);
                }
                continue;
            }
            if !current.ends_with(".HiFi__Mic2__source") {
                return Ok(None);
            }
            let sources = self.endpoints("sources")?;
            if let Some(target) = preferred_hifi_speech_source(&current, &sources) {
                self.run_pactl(
                    &["set-default-source", &target],
                    "selecting the HiFi bottom microphone",
                    "calls_audio_mic_refused",
                )?;
                return Ok(Some(target));
            }
            if attempt + 1 < SOURCE_MUTE_RESTORE_ATTEMPTS {
                std::thread::sleep(VERIFY_STEP);
            }
        }
        Ok(None)
    }

    /// Reads whether the default PipeWire/PulseAudio audio source is currently muted.
    pub fn default_source_muted(&self) -> Result<bool, DaemonError> {
        let stdout = self.run_pactl(
            &["get-source-mute", "@DEFAULT_SOURCE@"],
            "default source mute inspection",
            "calls_audio_mic_unverified",
        )?;
        parse_source_mute(&stdout).ok_or_else(|| {
            super::refuse(
                "calls_audio_mic_unverified",
                format!(
                    "pactl returned an unexpected default source mute status: `{}`.",
                    stdout.trim()
                ),
                true,
            )
        })
    }

    /// Sets the mute state of the default PipeWire/PulseAudio audio source.
    pub fn set_default_source_muted(&self, muted: bool) -> Result<(), DaemonError> {
        self.run_pactl(
            &[
                "set-source-mute",
                "@DEFAULT_SOURCE@",
                if muted { "1" } else { "0" },
            ],
            if muted {
                "muting the default audio source"
            } else {
                "unmuting the default audio source"
            },
            "calls_audio_mic_refused",
        )?;
        Ok(())
    }

    /// Restores the default PipeWire/PulseAudio audio source mute state after a profile switch
    /// (such as returning from `Voice Call` to `HiFi` at call end) and confirms it by readback.
    pub fn restore_default_source_muted(&self, muted: bool) -> Result<(), DaemonError> {
        let mut last_error = None;
        for attempt in 0..SOURCE_MUTE_RESTORE_ATTEMPTS {
            match self.default_source_muted() {
                Ok(current) if current == muted => return Ok(()),
                Ok(_) | Err(_) => {
                    if let Err(error) = self.set_default_source_muted(muted) {
                        last_error = Some(error);
                    } else if self.default_source_muted().ok() == Some(muted) {
                        return Ok(());
                    }
                }
            }
            if attempt + 1 < SOURCE_MUTE_RESTORE_ATTEMPTS {
                std::thread::sleep(VERIFY_STEP);
            }
        }
        Err(last_error.unwrap_or_else(|| {
            super::refuse(
                "calls_audio_not_restored",
                "The phone could not confirm the default microphone mute state after the call.",
                true,
            )
        }))
    }

    fn run_pactl(
        &self,
        args: &[&str],
        describe: &str,
        code: &'static str,
    ) -> Result<String, DaemonError> {
        self.run_pactl_within(PACTL_TIMEOUT, args, describe, code)
    }

    fn run_pactl_within(
        &self,
        limit: Duration,
        args: &[&str],
        describe: &str,
        code: &'static str,
    ) -> Result<String, DaemonError> {
        let mut command = crate::process_spawn::command(&self.pactl);
        command.args(args).env("LC_ALL", "C");
        let output = command.output_with_deadline(limit).map_err(|error| {
            super::refuse(
                code,
                format!("pactl could not perform {describe}: {error}."),
                true,
            )
        })?;
        if !output.status.success() {
            return Err(super::refuse(
                code,
                format!(
                    "pactl failed for {describe} ({}): {}.",
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
                true,
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

fn route_label(speaker: bool) -> &'static str {
    if speaker {
        "the loudspeaker"
    } else {
        "the earpiece"
    }
}

/// Parses `pactl list cards` output into card names, available profile names, and active profiles.
pub fn parse_cards(output: &str) -> Vec<AudioCard> {
    let mut cards = Vec::new();
    let mut current: Option<AudioCard> = None;
    let mut in_profiles = false;

    for raw_line in output.lines() {
        if raw_line.starts_with("Card #") {
            if let Some(card) = current.take() {
                if !card.name.is_empty() {
                    cards.push(card);
                }
            }
            current = Some(AudioCard {
                name: String::new(),
                profiles: Vec::new(),
                active_profile: None,
            });
            in_profiles = false;
            continue;
        }
        let Some(card) = current.as_mut() else {
            continue;
        };
        let is_profile_entry = raw_line.starts_with("\t\t") || raw_line.starts_with("        ");
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if in_profiles {
            if is_profile_entry {
                if let Some((profile_name, _)) = trimmed.split_once(": ") {
                    let profile_name = profile_name.trim();
                    if !profile_name.is_empty() {
                        card.profiles.push(profile_name.to_string());
                    }
                }
                continue;
            }
            in_profiles = false;
        }
        if let Some(name) = trimmed.strip_prefix("Name:") {
            card.name = name.trim().to_string();
        } else if trimmed == "Profiles:" {
            in_profiles = true;
        } else if let Some(active) = trimmed.strip_prefix("Active Profile:") {
            card.active_profile = Some(active.trim().to_string());
        }
    }
    if let Some(card) = current {
        if !card.name.is_empty() {
            cards.push(card);
        }
    }
    cards
}

/// Both profiles must include the voice microphone.
pub fn select_voice_call_card(cards: &[AudioCard]) -> Option<VoiceCallCard> {
    for card in cards {
        let voice_profiles: Vec<&str> = card
            .profiles
            .iter()
            .map(String::as_str)
            .filter(|name| name.to_ascii_lowercase().contains("voice call"))
            .collect();
        let earpiece = pick_profile(&voice_profiles, "earpiece", "speaker");
        let speaker = pick_profile(&voice_profiles, "speaker", "earpiece");
        if let (Some(earpiece_profile), Some(speaker_profile)) = (earpiece, speaker) {
            return Some(VoiceCallCard {
                card_name: card.name.clone(),
                earpiece_profile: earpiece_profile.to_string(),
                speaker_profile: speaker_profile.to_string(),
                active_profile: card.active_profile.clone(),
            });
        }
    }
    None
}

/// The first card that has both of the device's named call profiles.
pub fn select_named_voice_call_card(
    cards: &[AudioCard],
    names: &VoiceCallProfiles,
) -> Option<VoiceCallCard> {
    cards
        .iter()
        .find(|card| {
            card.profiles.contains(&names.earpiece) && card.profiles.contains(&names.speaker)
        })
        .map(|card| VoiceCallCard {
            card_name: card.name.clone(),
            earpiece_profile: names.earpiece.clone(),
            speaker_profile: names.speaker.clone(),
            active_profile: card.active_profile.clone(),
        })
}

fn pick_profile<'a>(profiles: &[&'a str], include: &str, exclude: &str) -> Option<&'a str> {
    profiles.iter().copied().find(|name| {
        let lower = name.to_ascii_lowercase();
        lower.contains("mic") && lower.contains(include) && !lower.contains(exclude)
    })
}

fn parse_endpoint_names(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| line.split_whitespace().nth(1).map(str::to_string))
        .collect()
}

/// When the default PipeWire source is an internal ALSA secondary/top microphone
/// (`alsa_input.<card>.HiFi__Mic2__source`) and the sibling mouth-facing bottom microphone
/// (`alsa_input.<card>.HiFi__Mic1__source`) exists on the same card, returns `Mic1`.
/// External Bluetooth/USB/headset sources are never overridden.
pub fn preferred_hifi_speech_source(default_source: &str, sources: &[String]) -> Option<String> {
    let prefix = default_source.strip_suffix(".HiFi__Mic2__source")?;
    if !prefix.starts_with("alsa_input.") {
        return None;
    }
    let candidate = format!("{prefix}.HiFi__Mic1__source");
    sources
        .iter()
        .any(|name| name == &candidate)
        .then_some(candidate)
}

/// 100 % in the sound server's volumes, which are cubic: a stream's volume times its sink's is what is heard.
const FULL_VOLUME: u64 = 65_536;
/// The most a stream makes up for its sink: a sink at 10 %, 60 dB.
const MOST_VOLUME: u64 = 10 * FULL_VOLUME;

/// The stream volume that makes sound on `sink` as loud as if the sink stood at 100 %. `None` when the sink is silent, is
/// at 100 % or more, or did not say.
pub(super) fn volume_that_undoes_the_sinks(pactl: &str, sink: &str) -> Option<u64> {
    let mut command = crate::process_spawn::command(pactl);
    command.args(["get-sink-volume", sink]).env("LC_ALL", "C");
    let output = command.output_with_deadline(VOLUME_TIMEOUT).ok()?;
    let sinks = parse_sink_volume(&String::from_utf8_lossy(&output.stdout))?;
    (1..FULL_VOLUME)
        .contains(&sinks)
        .then(|| (FULL_VOLUME * FULL_VOLUME / sinks).min(MOST_VOLUME))
}

/// Parses `pactl get-sink-volume <sink>` output (`Volume: front-left: 19661 /  30% / -31.37 dB, ...`): the loudest channel.
pub fn parse_sink_volume(output: &str) -> Option<u64> {
    output
        .lines()
        .find_map(|line| line.trim().strip_prefix("Volume:"))?
        .split(',')
        .filter_map(|channel| {
            channel
                .split('/')
                .next()?
                .rsplit(':')
                .next()?
                .trim()
                .parse()
                .ok()
        })
        .max()
}

/// Parses `pactl get-source-mute <source>` output (`Mute: yes` / `Mute: no`).
pub fn parse_source_mute(output: &str) -> Option<bool> {
    let value = output
        .lines()
        .find_map(|line| line.trim().strip_prefix("Mute:"))?
        .trim();
    match value {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

fn endpoints_match(card: &str, sinks: &[String], sources: &[String], speaker: bool) -> bool {
    let Some(device) = card.strip_prefix("alsa_card.") else {
        return false;
    };
    let output = format!("alsa_output.{device}.Voice_Call__");
    let input = format!("alsa_input.{device}.Voice_Call__Mic__source");
    let (wanted, stale) = if speaker {
        ("Speaker", "Earpiece")
    } else {
        ("Earpiece", "Speaker")
    };
    let has_output = |name| {
        sinks.iter().any(|sink| {
            sink.strip_prefix(&output)
                .is_some_and(|port| port.strip_suffix("__sink") == Some(name))
        })
    };
    has_output(wanted) && !has_output(stale) && sources.contains(&input)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_CARDS: &str = "\
Card #42
\tName: alsa_card.platform-sound
\tDriver: alsa
\tProfiles:
\t\tHiFi (Mic, Speaker): Play HiFi quality Music (sinks: 1, sources: 1, priority: 8400, available: yes)
\t\tVoice Call (Earpiece, Mic): Make a phone call (sinks: 1, sources: 1, priority: 4400, available: yes)
\t\tVoice Call (Mic, Speaker): Make a phone call (sinks: 1, sources: 1, priority: 4300, available: yes)
\t\toff: Off (sinks: 0, sources: 0, priority: 0, available: yes)
\tActive Profile: Voice Call (Earpiece, Mic)
";

    #[test]
    fn row_2237_reads_the_volume_of_a_sink() {
        // The OnePlus 6 in a call, 24 December 2026.
        let phone = "Volume: front-left: 19661 /  30% / -31.37 dB,   front-right: 19661 /  30% / -31.37 dB\n        balance 0.00\n";
        assert_eq!(parse_sink_volume(phone), Some(19_661));
        assert_eq!(
            parse_sink_volume("Volume: mono: 0 /   0% / -inf dB"),
            Some(0)
        );
        assert_eq!(parse_sink_volume("Failure: No such entity"), None);
    }

    #[test]
    fn parses_oneplus6_voice_call_profiles_and_sinks() {
        let cards = parse_cards(SAMPLE_CARDS);
        assert_eq!(cards.len(), 1);
        let route = select_voice_call_card(&cards).expect("voice call card");
        assert_eq!(route.card_name, "alsa_card.platform-sound");
        assert_eq!(route.earpiece_profile, "Voice Call (Earpiece, Mic)");
        assert_eq!(route.speaker_profile, "Voice Call (Mic, Speaker)");
        assert_eq!(
            route.active_profile.as_deref(),
            Some("Voice Call (Earpiece, Mic)")
        );

        let sources = parse_endpoint_names(
            "80\talsa_input.platform-sound.Voice_Call__Mic__source\tPipeWire\n",
        );
        let mut sinks = parse_endpoint_names(
            "71\talsa_output.platform-sound.Voice_Call__Earpiece__sink\tPipeWire\n",
        );
        assert!(endpoints_match(&route.card_name, &sinks, &sources, false));
        assert!(!endpoints_match(&route.card_name, &sinks, &sources, true));
        sinks.push("alsa_output.platform-sound.Voice_Call__Speaker__sink".into());
        assert!(!endpoints_match(&route.card_name, &sinks, &sources, true));
        sinks.remove(0);
        assert!(endpoints_match(&route.card_name, &sinks, &sources, true));
        assert!(!endpoints_match(&route.card_name, &sinks, &sources, false));
    }

    #[test]
    fn named_profiles_from_a_device_pack_win_over_the_name_search() {
        let cards = parse_cards(SAMPLE_CARDS);
        let names = VoiceCallProfiles {
            earpiece: "Voice Call (Earpiece, Mic)".into(),
            speaker: "HiFi (Mic, Speaker)".into(),
        };
        let route = select_named_voice_call_card(&cards, &names).expect("named card");
        assert_eq!(route.speaker_profile, "HiFi (Mic, Speaker)");
        let missing = VoiceCallProfiles {
            earpiece: "Handset".into(),
            speaker: "Speaker".into(),
        };
        assert_eq!(select_named_voice_call_card(&cards, &missing), None);
    }

    #[test]
    fn parses_pactl_source_mute_output() {
        assert_eq!(parse_source_mute("Mute: yes\n"), Some(true));
        assert_eq!(parse_source_mute("Mute: no\n"), Some(false));
        assert_eq!(parse_source_mute("  Mute: yes  "), Some(true));
        assert_eq!(parse_source_mute("Volume: 1.00"), None);
    }
}
