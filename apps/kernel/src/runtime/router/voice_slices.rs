// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The `voice` (Row 1142) and `slices` (Row 1143) room commands, run by the service command
//! executor. Each executes the same `LocalDaemonRequest` the person's UI uses, on this kernel or
//! another kernel of the owner (`dispatch_owner_parity_request`).
use super::service_parity::{bad_args, require_non_empty};
use super::*;
use crate::error::DaemonError;
use crate::local::{
    DictationCommand, DictationProvider, DictationRequest, ListSlicesRequest, LocalDaemonRequest,
    SliceRefRequest, VoiceCommand, VoiceRequest,
};
use crate::runtime::state::reach::ReachCaller;
use crate::runtime::state::voice_slices_tools::{
    SliceRef, SlicesCommandArgs, VoiceCommandArgs, VoiceTarget, SLICES, VOICE,
};
use crate::voice::VoiceProvider;

fn to_voice_provider(service: DictationProvider) -> VoiceProvider {
    match service {
        DictationProvider::Local => VoiceProvider::Local,
        DictationProvider::Openai => VoiceProvider::Openai,
        DictationProvider::Elevenlabs => VoiceProvider::Elevenlabs,
    }
}

impl CommandRouter {
    pub(super) async fn voice_command(
        &self,
        reach: &ReachCaller,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, DaemonError> {
        let args: VoiceCommandArgs =
            serde_json::from_value(arguments).map_err(|e| bad_args(VOICE, e))?;
        if reach.guest.is_some() {
            return self.voice_in_a_guests_turn(reach, args).await;
        }
        // `set_language null` turns dictation to detecting any language and keeps the person's list.
        let keep_dictation_languages =
            matches!(&args, VoiceCommandArgs::SetLanguage { language: None, .. });
        // Each action names the Dictation and the Voice request it sends; `None` skips that side.
        let (target, machine, dictation, voice) = match args {
            VoiceCommandArgs::Get { target, machine } => (
                target,
                machine,
                Some(DictationCommand::Status),
                Some(VoiceCommand::Status),
            ),
            VoiceCommandArgs::SetService {
                service,
                target,
                machine,
            } => (
                target.into(),
                machine,
                Some(DictationCommand::SetService { service }),
                Some(VoiceCommand::SetService {
                    service: to_voice_provider(service),
                }),
            ),
            VoiceCommandArgs::ClearService { target, machine } => (
                target.into(),
                machine,
                Some(DictationCommand::ClearService),
                Some(VoiceCommand::ClearService),
            ),
            VoiceCommandArgs::SetLanguage {
                language,
                target,
                machine,
            } => (
                target,
                machine,
                // Dictation recognizes a list of languages (row 1246): one code is that list,
                // `null` is detecting any language.
                Some(DictationCommand::SetLanguages {
                    languages: language.iter().cloned().collect(),
                    auto_detect: language.is_none(),
                }),
                Some(VoiceCommand::SetLanguage { language }),
            ),
            VoiceCommandArgs::SetLanguages {
                languages,
                auto_detect,
                machine,
            } => (
                VoiceTarget::Dictation,
                machine,
                Some(DictationCommand::SetLanguages {
                    languages,
                    auto_detect,
                }),
                None,
            ),
            VoiceCommandArgs::SetVoice { voice, machine } => (
                VoiceTarget::Voice,
                machine,
                None,
                Some(VoiceCommand::SetVoice { voice }),
            ),
            VoiceCommandArgs::SetLiveVoice {
                mode,
                provider,
                voice,
                machine,
            } => {
                let live_voice = self
                    .merge_live_voice(reach, machine.as_deref(), false, mode, provider, voice)
                    .await?;
                (
                    VoiceTarget::Voice,
                    machine,
                    None,
                    Some(VoiceCommand::SetLiveVoice { live_voice }),
                )
            }
            VoiceCommandArgs::SetTalkLiveVoice {
                mode,
                provider,
                voice,
                machine,
            } => {
                let live_voice = self
                    .merge_live_voice(reach, machine.as_deref(), true, mode, provider, voice)
                    .await?;
                (
                    VoiceTarget::Voice,
                    machine,
                    None,
                    Some(VoiceCommand::SetTalkLiveVoice { live_voice }),
                )
            }
            VoiceCommandArgs::DownloadModel { target, machine } => (
                target,
                machine,
                Some(DictationCommand::DownloadModel),
                Some(VoiceCommand::DownloadModel),
            ),
        };
        let mut out = serde_json::Map::new();
        if let Some(mut command) =
            dictation.filter(|_| matches!(target, VoiceTarget::Dictation | VoiceTarget::Both))
        {
            if keep_dictation_languages {
                command = DictationCommand::SetLanguages {
                    languages: self.dictation_languages(reach, machine.as_deref()).await?,
                    auto_detect: true,
                };
            }
            let reply = self
                .dispatch_owner_parity_request(
                    reach,
                    VOICE,
                    machine.as_deref(),
                    LocalDaemonRequest::Dictation(DictationRequest { command }),
                )
                .await?;
            out.insert("dictation".into(), reply);
        }
        if let Some(command) =
            voice.filter(|_| matches!(target, VoiceTarget::Voice | VoiceTarget::Both))
        {
            let reply = self
                .dispatch_owner_parity_request(
                    reach,
                    VOICE,
                    machine.as_deref(),
                    LocalDaemonRequest::Voice(VoiceRequest { command }),
                )
                .await?;
            out.insert("voice".into(), reply);
        }
        Ok(serde_json::Value::Object(out))
    }

    /// Row 3317: in a guest's turn the owner's agent still sees which voice is set here, and changes nothing. These are no
    /// requests of the guest's, so they are read here instead of being asked in their name.
    async fn voice_in_a_guests_turn(
        &self,
        reach: &ReachCaller,
        args: VoiceCommandArgs,
    ) -> Result<serde_json::Value, DaemonError> {
        let VoiceCommandArgs::Get {
            target,
            machine: None,
        } = args
        else {
            return Err(crate::runtime::kernel_access::Refusal::GuestsTurn.error());
        };
        let owner = reach.owner_user_id.as_str();
        let command = |request: &LocalDaemonRequest| {
            crate::runtime::command::KernelCommand::from_local_request(
                format!("{}:{}", reach.id, rand::random::<u64>()),
                None,
                None,
                request,
            )
        };
        let mut out = serde_json::Map::new();
        if matches!(target, VoiceTarget::Dictation | VoiceTarget::Both) {
            let status = || DictationCommand::Status;
            let request = LocalDaemonRequest::Dictation(DictationRequest { command: status() });
            let command = command(&request);
            let read = self
                .runtime_state
                .dictation_request(&command, owner, status(), false);
            let reply = crate::local::LocalDaemonResponse::Dictation {
                result: read.await?,
            };
            out.insert("dictation".into(), serde_json::json!(reply));
        }
        if matches!(target, VoiceTarget::Voice | VoiceTarget::Both) {
            let status = || VoiceCommand::Status;
            let request = LocalDaemonRequest::Voice(VoiceRequest { command: status() });
            let command = command(&request);
            let read = self.runtime_state.voice_request(&command, owner, status());
            let reply = crate::local::LocalDaemonResponse::Voice {
                result: read.await?,
            };
            out.insert("voice".into(), serde_json::json!(reply));
        }
        Ok(serde_json::Value::Object(out))
    }

    /// The person's current dictation languages, read the way the settings page reads them.
    async fn dictation_languages(
        &self,
        reach: &ReachCaller,
        machine: Option<&str>,
    ) -> Result<Vec<String>, DaemonError> {
        let status = self
            .dispatch_owner_parity_request(
                reach,
                VOICE,
                machine,
                LocalDaemonRequest::Dictation(DictationRequest {
                    command: DictationCommand::Status,
                }),
            )
            .await?;
        Ok(status["Dictation"]["result"]["status"]["languages"]
            .as_array()
            .map(|languages| {
                languages
                    .iter()
                    .filter_map(|code| code.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Merges an agent's live-voice update with the stored choice so switching Live/Standard
    /// preserves the person's chosen provider and voice unless explicitly changed or cleared.
    async fn merge_live_voice(
        &self,
        reach: &ReachCaller,
        machine: Option<&str>,
        is_talk: bool,
        mode: crate::voice_capabilities::LiveVoiceMode,
        provider: Option<Option<String>>,
        voice: Option<Option<String>>,
    ) -> Result<crate::voice_capabilities::LiveVoiceSettings, DaemonError> {
        let current = if provider.is_none() || voice.is_none() {
            let status = self
                .dispatch_owner_parity_request(
                    reach,
                    VOICE,
                    machine,
                    LocalDaemonRequest::Voice(VoiceRequest {
                        command: VoiceCommand::Status,
                    }),
                )
                .await?;
            let field = if is_talk {
                "talk_live_voice"
            } else {
                "live_voice"
            };
            serde_json::from_value::<crate::voice_capabilities::LiveVoiceSettings>(
                status["Voice"]["result"]["status"][field].clone(),
            )
            .unwrap_or_default()
        } else {
            crate::voice_capabilities::LiveVoiceSettings::default()
        };
        let next_provider = match provider {
            Some(explicit) => explicit,
            None => current.provider.clone(),
        };
        let same_provider = match (current.provider.as_deref(), next_provider.as_deref()) {
            (Some(a), Some(b)) => a.trim().eq_ignore_ascii_case(b.trim()),
            (None, None) => true,
            _ => false,
        };
        let next_voice = match voice {
            Some(explicit) => explicit,
            None if same_provider => current.voice,
            None => None,
        };
        Ok(crate::voice_capabilities::LiveVoiceSettings {
            mode,
            provider: next_provider,
            voice: next_voice,
        })
    }

    pub(super) async fn slices_command(
        &self,
        reach: &ReachCaller,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, DaemonError> {
        let args: SlicesCommandArgs =
            serde_json::from_value(arguments).map_err(|e| bad_args(SLICES, e))?;
        let slice = |slice: SliceRef| -> Result<(SliceRefRequest, Option<String>), DaemonError> {
            Ok((
                SliceRefRequest {
                    slice_ref: require_non_empty(SLICES, "slice_ref", Some(slice.slice_ref))?,
                    interactive: false,
                },
                slice.machine,
            ))
        };
        let (request, machine) = match args {
            SlicesCommandArgs::List { machine } => {
                (LocalDaemonRequest::ListSlices(ListSlicesRequest), machine)
            }
            SlicesCommandArgs::Inspect(target) => {
                let (target, machine) = slice(target)?;
                (LocalDaemonRequest::GetSlice(target), machine)
            }
            SlicesCommandArgs::Start(target) => {
                let (target, machine) = slice(target)?;
                (LocalDaemonRequest::StartSlice(target), machine)
            }
            SlicesCommandArgs::Stop(target) => {
                let (target, machine) = slice(target)?;
                (LocalDaemonRequest::StopSlice(target), machine)
            }
            SlicesCommandArgs::Delete(target) => {
                let (target, machine) = slice(target)?;
                (LocalDaemonRequest::DeleteSlice(target), machine)
            }
        };
        self.dispatch_owner_parity_request(reach, SLICES, machine.as_deref(), request)
            .await
    }
}
