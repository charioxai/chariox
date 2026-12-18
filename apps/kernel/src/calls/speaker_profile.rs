//! Direct PipeWire/PulseAudio card-profile switching for loudspeaker vs. earpiece during a call.
//!
//! On phones whose ALSA UCM2 Voice Call verb splits `Earpiece` and `Speaker` into separate card
//! profiles (`Voice Call (Earpiece, Mic)` and `Voice Call (Mic, Speaker)`) with unknown port
//! availability, `callaudiod`'s `EnableSpeaker` logs `"no available output found!"` and returns
//! `true` without changing the card profile or sink. Switching the card profile directly via
//! `pactl` and reading back both the active profile and the exposed sink guarantees the route
//! actually moved and fails clearly if it did not.

use std::time::Duration;

use crate::error::DaemonError;
use crate::runtime::bounded_process::BoundedCommandExt as _;

const PACTL_TIMEOUT: Duration = Duration::from_secs(5);
const VERIFY_ATTEMPTS: usize = 20;
const SOURCE_MUTE_RESTORE_ATTEMPTS: usize = 10;
const VERIFY_STEP: Duration = Duration::from_millis(50);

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

#[derive(Debug, Clone)]
pub struct SpeakerProfileSwitcher {
    pactl: String,
}

impl SpeakerProfileSwitcher {
    pub fn new(pactl: impl Into<String>) -> Self {
        Self {
            pactl: pactl.into(),
        }
    }

    /// Switches the phone's Voice Call card profile between loudspeaker and earpiece and reads back
    /// both `Active Profile` and the exposed Voice Call sink.
    pub fn set_speaker(&self, speaker: bool) -> Result<(), DaemonError> {
        let cards = self.list_cards()?;
        let route = select_voice_call_card(&cards).ok_or_else(|| {
            super::refuse(
                "calls_audio_speaker_refused",
                "No sound card with both Voice Call earpiece and speaker profiles was found.",
                true,
            )
        })?;
        let target_profile = if speaker {
            route.speaker_profile.as_str()
        } else {
            route.earpiece_profile.as_str()
        };
        let previous_profile = route.active_profile.as_deref();
        let describe = route_label(speaker);
        self.run_pactl(
            &["set-card-profile", &route.card_name, target_profile],
            describe,
            "calls_audio_speaker_refused",
        )?;
        if let Err(error) = self.verify_until_settled(&route.card_name, target_profile, speaker) {
            if let Some(prev) = previous_profile.filter(|prev| *prev != target_profile) {
                let _ = self.run_pactl(
                    &["set-card-profile", &route.card_name, prev],
                    "profile rollback",
                    "calls_audio_speaker_refused",
                );
            }
            return Err(error);
        }
        Ok(())
    }

    /// Confirms the Voice Call card is still on the expected profile and sink (e.g. after syncing
    /// `callaudiod`'s `SpeakerState`).
    pub fn verify_speaker(&self, speaker: bool) -> Result<(), DaemonError> {
        let cards = self.list_cards()?;
        let route = select_voice_call_card(&cards).ok_or_else(|| {
            super::refuse(
                "calls_audio_speaker_unverified",
                "No sound card with both Voice Call earpiece and speaker profiles was found.",
                true,
            )
        })?;
        let target_profile = if speaker {
            route.speaker_profile.as_str()
        } else {
            route.earpiece_profile.as_str()
        };
        let sinks = self.list_sinks_short()?;
        if route.active_profile.as_deref() == Some(target_profile)
            && sinks_match_route(&sinks, speaker)
        {
            return Ok(());
        }
        Err(super::refuse(
            "calls_audio_speaker_unverified",
            format!(
                "The sound card did not stay on {} (active profile: `{}`, sinks: {}).",
                route_label(speaker),
                route.active_profile.as_deref().unwrap_or("none"),
                format_sinks(&sinks)
            ),
            true,
        ))
    }

    fn verify_until_settled(
        &self,
        card_name: &str,
        target_profile: &str,
        speaker: bool,
    ) -> Result<(), DaemonError> {
        let mut last_profile = None;
        let mut last_sinks = Vec::new();
        for attempt in 0..VERIFY_ATTEMPTS {
            let cards = self.list_cards()?;
            last_profile = cards
                .iter()
                .find(|card| card.name == card_name)
                .and_then(|card| card.active_profile.clone());
            last_sinks = self.list_sinks_short()?;
            if last_profile.as_deref() == Some(target_profile)
                && sinks_match_route(&last_sinks, speaker)
            {
                return Ok(());
            }
            if attempt + 1 < VERIFY_ATTEMPTS {
                std::thread::sleep(VERIFY_STEP);
            }
        }
        Err(super::refuse(
            "calls_audio_speaker_unverified",
            format!(
                "The phone could not confirm switching to {} (`{target_profile}`; active profile: `{}`, sinks: {}).",
                route_label(speaker),
                last_profile.as_deref().unwrap_or("none"),
                format_sinks(&last_sinks)
            ),
            true,
        ))
    }

    fn list_cards(&self) -> Result<Vec<AudioCard>, DaemonError> {
        let stdout = self.run_pactl(
            &["list", "cards"],
            "card profile inspection",
            "calls_audio_speaker_refused",
        )?;
        Ok(parse_cards(&stdout))
    }

    fn list_sinks_short(&self) -> Result<Vec<String>, DaemonError> {
        let stdout = self.run_pactl(
            &["list", "sinks", "short"],
            "sink inspection",
            "calls_audio_speaker_refused",
        )?;
        Ok(parse_sink_names(&stdout))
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
        let mut command = crate::process_spawn::command(&self.pactl);
        command.args(args).env("LC_ALL", "C");
        let output = command
            .output_with_deadline(PACTL_TIMEOUT)
            .map_err(|error| {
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

fn format_sinks(sinks: &[String]) -> String {
    if sinks.is_empty() {
        "none".to_string()
    } else {
        sinks.join(", ")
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

/// Finds the first sound card that exposes both a Voice Call earpiece profile and a Voice Call
/// speaker profile (preferring profiles that keep the microphone active, such as
/// `Voice Call (Earpiece, Mic)` and `Voice Call (Mic, Speaker)`).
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

fn pick_profile<'a>(profiles: &[&'a str], include: &str, exclude: &str) -> Option<&'a str> {
    let matches: Vec<&'a str> = profiles
        .iter()
        .copied()
        .filter(|name| {
            let lower = name.to_ascii_lowercase();
            lower.contains(include) && !lower.contains(exclude)
        })
        .collect();
    matches
        .iter()
        .copied()
        .find(|name| name.to_ascii_lowercase().contains("mic"))
        .or_else(|| matches.first().copied())
}

/// Parses `pactl list sinks short` into sink names (column 2 of each line).
pub fn parse_sink_names(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| line.split_whitespace().nth(1).map(str::to_string))
        .collect()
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

/// Returns true iff `sinks` exposes the requested Voice Call output sink without leaving the
/// opposite Voice Call output sink active.
pub fn sinks_match_route(sinks: &[String], speaker: bool) -> bool {
    let (want, forbid) = if speaker {
        ("speaker", "earpiece")
    } else {
        ("earpiece", "speaker")
    };
    let has_want = sinks.iter().any(|sink| {
        let lower = sink.to_ascii_lowercase();
        lower.contains(want) && !lower.contains(forbid)
    });
    let has_stale_voice_opposite = sinks.iter().any(|sink| {
        let lower = sink.to_ascii_lowercase();
        (lower.contains("voice_call") || lower.contains("voice call")) && lower.contains(forbid)
    });
    has_want && !has_stale_voice_opposite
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

        let earpiece_sinks = parse_sink_names(
            "71\talsa_output.platform-sound.Voice_Call__Earpiece__sink\tPipeWire\ts16le 2ch 48000Hz\tSUSPENDED\n",
        );
        assert!(sinks_match_route(&earpiece_sinks, false));
        assert!(!sinks_match_route(&earpiece_sinks, true));

        let speaker_sinks = parse_sink_names(
            "79\talsa_output.platform-sound.Voice_Call__Speaker__sink\tPipeWire\ts16le 2ch 48000Hz\tSUSPENDED\n",
        );
        assert!(sinks_match_route(&speaker_sinks, true));
        assert!(!sinks_match_route(&speaker_sinks, false));
    }

    #[test]
    fn parses_pactl_source_mute_output() {
        assert_eq!(parse_source_mute("Mute: yes\n"), Some(true));
        assert_eq!(parse_source_mute("Mute: no\n"), Some(false));
        assert_eq!(parse_source_mute("  Mute: yes  "), Some(true));
        assert_eq!(parse_source_mute("Volume: 1.00"), None);
    }
}
