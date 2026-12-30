// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The `voice` and `slices` room commands (Rows 1142–1143): the person's Voice/Dictation settings
//! and Slices buttons, found through chariox.commands.docs/search and run with
//! chariox.room.run_command through the service command executor, never listed as tools.
//! One argument shape per action: a field that belongs to another action is refused.
use crate::local::DictationProvider;

pub const VOICE: &str = "voice";
pub const SLICES: &str = "slices";

/// Which of the person's two voice settings an action changes.
#[derive(serde::Deserialize, Clone, Copy, Default)]
#[serde(rename_all = "snake_case")]
pub enum VoiceTarget {
    Dictation,
    Voice,
    #[default]
    Both,
}

/// Service selection target: changing spoken voice never changes dictation; dictation requires `target: "dictation"`.
#[derive(serde::Deserialize, Clone, Copy, Default)]
#[serde(rename_all = "snake_case")]
pub enum ServiceTarget {
    Dictation,
    #[default]
    Voice,
}

impl From<ServiceTarget> for VoiceTarget {
    fn from(target: ServiceTarget) -> Self {
        match target {
            ServiceTarget::Dictation => Self::Dictation,
            ServiceTarget::Voice => Self::Voice,
        }
    }
}

/// `voice <action>`. API keys and Vault secrets have no field here: they stay with the person.
#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum VoiceCommandArgs {
    Get {
        #[serde(default)]
        target: VoiceTarget,
        #[serde(default)]
        machine: Option<String>,
    },
    SetService {
        service: DictationProvider,
        #[serde(default)]
        target: ServiceTarget,
        #[serde(default)]
        machine: Option<String>,
    },
    ClearService {
        #[serde(default)]
        target: ServiceTarget,
        #[serde(default)]
        machine: Option<String>,
    },
    /// `language: null` returns to automatic detection.
    SetLanguage {
        language: Option<String>,
        #[serde(default)]
        target: VoiceTarget,
        #[serde(default)]
        machine: Option<String>,
    },
    /// Dictation only: the recognition languages, main first, as on the person's settings page.
    SetLanguages {
        languages: Vec<String>,
        #[serde(default)]
        auto_detect: bool,
        #[serde(default)]
        machine: Option<String>,
    },
    /// Speech output only: dictation has no voice.
    SetVoice {
        voice: Option<String>,
        #[serde(default)]
        machine: Option<String>,
    },
    /// Phone call live voice choice (`mode: "auto"` for Live, `"off"` for Standard).
    /// Omitted `provider` / `voice` keep the stored value; explicit `null` clears it.
    SetLiveVoice {
        mode: crate::voice_capabilities::LiveVoiceMode,
        #[serde(default, deserialize_with = "deserialize_optional_field")]
        provider: Option<Option<String>>,
        #[serde(default, deserialize_with = "deserialize_optional_field")]
        voice: Option<Option<String>>,
        #[serde(default)]
        machine: Option<String>,
    },
    /// Talk conversation live voice choice (`mode: "auto"` for Live, `"off"` for Standard).
    /// Omitted `provider` / `voice` keep the stored value; explicit `null` clears it.
    SetTalkLiveVoice {
        mode: crate::voice_capabilities::LiveVoiceMode,
        #[serde(default, deserialize_with = "deserialize_optional_field")]
        provider: Option<Option<String>>,
        #[serde(default, deserialize_with = "deserialize_optional_field")]
        voice: Option<Option<String>>,
        #[serde(default)]
        machine: Option<String>,
    },
    DownloadModel {
        #[serde(default)]
        target: VoiceTarget,
        #[serde(default)]
        machine: Option<String>,
    },
}

/// `slices <action>`.
#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SlicesCommandArgs {
    List {
        #[serde(default)]
        machine: Option<String>,
    },
    Inspect(SliceRef),
    Start(SliceRef),
    Stop(SliceRef),
    Delete(SliceRef),
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliceRef {
    pub slice_ref: String,
    #[serde(default)]
    pub machine: Option<String>,
}

fn deserialize_optional_field<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(serde::Deserialize::deserialize(deserializer)?))
}
