// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::local::{
    GetPromptSettingRequest, ListPromptSettingsRequest, LocalDaemonRequest, LocalDaemonResponse,
    PreviewPromptSettingRequest, PromptSettingVersion, ResetAllPromptSettingsRequest,
    ResetPromptSettingRequest, UpdatePromptSettingRequest,
};
use crate::prompt_assembly::PromptTemplateRegistry;
use crate::runtime::command::{KernelCallerKind, KernelCommand, KernelCommandSource};
use crate::runtime::projection::DaemonConfigProjectionStore;
use std::collections::BTreeMap;

fn is_hidden_prompt_setting(id: &str) -> bool {
    id.contains("workspace-live-sync")
}

pub async fn execute_prompt_settings_request(
    config_projection: &DaemonConfigProjectionStore,
    command: &KernelCommand,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    ensure_prompt_settings_read_authorized(command)?;
    let registry = PromptTemplateRegistry::from_env();
    match request {
        LocalDaemonRequest::ListPromptSettings(ListPromptSettingsRequest) => {
            Ok(LocalDaemonResponse::PromptSettingsListed {
                settings: registry
                    .list_settings()?
                    .into_iter()
                    .filter(|setting| !is_hidden_prompt_setting(&setting.id))
                    .collect(),
            })
        }
        LocalDaemonRequest::GetPromptSetting(GetPromptSettingRequest { id }) => {
            Ok(LocalDaemonResponse::PromptSetting {
                setting: registry.read_setting(&id)?,
            })
        }
        LocalDaemonRequest::UpdatePromptSetting(UpdatePromptSettingRequest {
            id,
            markdown,
            expected_revision,
            expected_sha256,
        }) => {
            ensure_prompt_settings_mutation_authorized(&config_projection.snapshot(), command)?;
            Ok(LocalDaemonResponse::PromptSetting {
                setting: registry.update_setting_if_version(
                    &id,
                    &markdown,
                    expected_revision,
                    &expected_sha256,
                )?,
            })
        }
        LocalDaemonRequest::PreviewPromptSetting(PreviewPromptSettingRequest { id, variables }) => {
            let setting = registry.read_setting(&id)?;
            Ok(LocalDaemonResponse::PromptSettingPreview {
                id,
                markdown: render_preview(&setting.current, &variables),
                variables,
            })
        }
        LocalDaemonRequest::ResetPromptSetting(ResetPromptSettingRequest {
            id,
            expected_revision,
            expected_sha256,
        }) => {
            ensure_prompt_settings_mutation_authorized(&config_projection.snapshot(), command)?;
            Ok(LocalDaemonResponse::PromptSetting {
                setting: registry.reset_setting_if_version(
                    &id,
                    expected_revision,
                    &expected_sha256,
                )?,
            })
        }
        LocalDaemonRequest::ResetAllPromptSettings(ResetAllPromptSettingsRequest {
            mut expected,
        }) => {
            ensure_prompt_settings_mutation_authorized(&config_projection.snapshot(), command)?;
            // `ListPromptSettings` hides internal `workspace-live-sync` templates, so callers
            // building the optimistic-concurrency map from the listed catalog cannot supply them.
            for setting in registry.list_settings()? {
                if is_hidden_prompt_setting(&setting.id) {
                    expected.entry(setting.id).or_insert(PromptSettingVersion {
                        revision: setting.revision,
                        sha256: setting.current_sha256,
                    });
                }
            }
            Ok(LocalDaemonResponse::PromptSettingsReset {
                settings: registry
                    .reset_all_settings_if_versions(&expected)?
                    .into_iter()
                    .filter(|setting| !is_hidden_prompt_setting(&setting.id))
                    .collect(),
            })
        }
        _ => Err(DaemonError::LocalTransport {
            operation: "prompt settings request",
            message: "unsupported prompt settings request".to_string(),
        }),
    }
}

fn configured_prompt_settings_admins() -> Vec<String> {
    let configured_admins = std::env::var("CHARIOX_PROMPT_SETTINGS_ADMIN_USER_IDS")
        .ok()
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    configured_admins
}

fn ensure_prompt_settings_read_authorized(command: &KernelCommand) -> Result<(), DaemonError> {
    let trusted_local = matches!(
        command.source,
        KernelCommandSource::LocalCli
            | KernelCommandSource::LocalIpc
            | KernelCommandSource::DaemonBackground
    ) && matches!(command.caller.caller_kind, KernelCallerKind::LocalClient);
    if trusted_local
        || command
            .caller
            .user_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
    {
        return Ok(());
    }
    Err(DaemonError::LocalTransport {
        operation: "prompt settings authorization",
        message: "prompt settings require an authenticated kernel caller".to_string(),
    })
}

fn ensure_prompt_settings_mutation_authorized(
    config: &DaemonConfig,
    command: &KernelCommand,
) -> Result<(), DaemonError> {
    let configured_admins = configured_prompt_settings_admins();
    ensure_prompt_settings_mutation_authorized_with_admins(config, command, &configured_admins)
}

fn ensure_prompt_settings_mutation_authorized_with_admins(
    config: &DaemonConfig,
    command: &KernelCommand,
    configured_admins: &[String],
) -> Result<(), DaemonError> {
    let trusted_local = matches!(
        command.source,
        KernelCommandSource::LocalCli
            | KernelCommandSource::LocalIpc
            | KernelCommandSource::DaemonBackground
    ) && matches!(command.caller.caller_kind, KernelCallerKind::LocalClient);
    let remote_owner = command.source == KernelCommandSource::RelayClient
        && crate::runtime::cloud_relay_authorization::relay_caller_acts_for_owner(
            config,
            &command.caller,
        );
    let authenticated_admin = command.caller.caller_kind == KernelCallerKind::RemoteClient
        && crate::runtime::cloud_relay_control::active_cloud_profile(config).is_none_or(
            |profile| command.caller.realm_id.as_deref() == Some(profile.realm_id.as_str()),
        )
        && command
            .caller
            .user_id
            .as_deref()
            .is_some_and(|id| configured_admins.iter().any(|admin| admin == id));
    if trusted_local || remote_owner || authenticated_admin {
        return Ok(());
    }
    Err(DaemonError::LocalTransport {
        operation: "prompt settings authorization",
        message:
            "prompt settings require a local caller, kernel owner, or configured kernel administrator"
                .to_string(),
    })
}

fn render_preview(markdown: &str, variables: &BTreeMap<String, String>) -> String {
    variables
        .iter()
        .fold(markdown.to_string(), |body, (key, value)| {
            body.replace(&format!("{{{{{key}}}}}"), value)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PersistedCloudRelayProfile;
    use crate::local::ListPromptSettingsRequest;
    use crate::runtime::command::{KernelCaller, KernelCommandSource};

    fn command(source: KernelCommandSource, caller: KernelCaller) -> KernelCommand {
        KernelCommand::from_local_request_with_caller(
            "prompt-settings-test",
            source,
            caller,
            None,
            None,
            &LocalDaemonRequest::ListPromptSettings(ListPromptSettingsRequest),
        )
    }

    #[test]
    fn local_prompt_settings_access_is_trusted() {
        let config = DaemonConfig::for_tests();
        let command = command(
            KernelCommandSource::LocalCli,
            KernelCaller::for_source(&KernelCommandSource::LocalCli),
        );
        assert!(ensure_prompt_settings_read_authorized(&command).is_ok());
        assert!(
            ensure_prompt_settings_mutation_authorized_with_admins(&config, &command, &[]).is_ok()
        );
    }

    #[test]
    fn remote_prompt_settings_access_requires_user_identity() {
        let config = DaemonConfig::for_tests();
        let source = KernelCommandSource::RelayClient;
        let anonymous = command(source.clone(), KernelCaller::for_source(&source));
        assert!(ensure_prompt_settings_read_authorized(&anonymous).is_err());

        let mut caller = KernelCaller::for_source(&source);
        caller.user_id = Some("user-1".to_string());
        assert!(
            ensure_prompt_settings_read_authorized(&command(source.clone(), caller.clone()))
                .is_ok()
        );
        assert!(ensure_prompt_settings_mutation_authorized_with_admins(
            &config,
            &command(source.clone(), caller.clone()),
            &[],
        )
        .is_err());
        assert!(ensure_prompt_settings_mutation_authorized_with_admins(
            &config,
            &command(source, caller.clone()),
            &["user-1".to_string()],
        )
        .is_ok());
        assert!(ensure_prompt_settings_mutation_authorized_with_admins(
            &config,
            &command(
                KernelCommandSource::RelayClient,
                KernelCaller {
                    user_id: Some("user-2".to_string()),
                    ..caller
                },
            ),
            &["user-1".to_string()],
        )
        .is_err());
    }

    #[test]
    fn remote_kernel_owner_may_mutate_prompt_settings_without_admin_list() {
        let config = DaemonConfig::for_tests();
        let source = KernelCommandSource::RelayClient;
        let mut owner = KernelCaller::for_source(&source);
        owner.user_id = Some("local".to_string());
        assert!(ensure_prompt_settings_mutation_authorized_with_admins(
            &config,
            &command(source.clone(), owner.clone()),
            &[],
        )
        .is_ok());

        for disallowed_kind in [
            KernelCallerKind::RemoteKernel,
            KernelCallerKind::HostedService,
            KernelCallerKind::LocalClient,
            KernelCallerKind::Metaagent,
        ] {
            assert!(
                ensure_prompt_settings_mutation_authorized_with_admins(
                    &config,
                    &command(
                        source.clone(),
                        KernelCaller {
                            caller_kind: disallowed_kind.clone(),
                            ..owner.clone()
                        },
                    ),
                    &[],
                )
                .is_err(),
                "non-RemoteClient relay caller kind {disallowed_kind:?} must be refused"
            );
        }
    }

    #[test]
    fn cloud_kernel_owner_requires_matching_user_and_realm() {
        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some("wss://cloud-relay.example".into());
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            relay_url: "wss://cloud-relay.example".into(),
            user_id: "cloud-owner".into(),
            realm_id: "cloud-realm".into(),
            ..Default::default()
        });
        let source = KernelCommandSource::RelayClient;
        let base = KernelCaller::for_source(&source);

        let cloud_owner = KernelCaller {
            user_id: Some("cloud-owner".into()),
            realm_id: Some("cloud-realm".into()),
            ..base.clone()
        };
        assert!(ensure_prompt_settings_mutation_authorized_with_admins(
            &config,
            &command(source.clone(), cloud_owner),
            &[],
        )
        .is_ok());

        for (user, realm, kind, admins) in [
            (
                "cloud-owner",
                Some("wrong-realm"),
                KernelCallerKind::RemoteClient,
                &[][..],
            ),
            ("cloud-owner", None, KernelCallerKind::RemoteClient, &[][..]),
            (
                "local",
                Some("cloud-realm"),
                KernelCallerKind::RemoteClient,
                &[][..],
            ),
            (
                "collaborator",
                Some("cloud-realm"),
                KernelCallerKind::RemoteClient,
                &[][..],
            ),
            (
                "cloud-owner",
                Some("cloud-realm"),
                KernelCallerKind::RemoteKernel,
                &[][..],
            ),
            (
                "cloud-owner",
                Some("cloud-realm"),
                KernelCallerKind::HostedService,
                &[][..],
            ),
            (
                "admin-1",
                Some("wrong-realm"),
                KernelCallerKind::RemoteClient,
                &["admin-1"][..],
            ),
        ] {
            let caller = KernelCaller {
                caller_kind: kind.clone(),
                user_id: Some(user.into()),
                realm_id: realm.map(str::to_owned),
                ..base.clone()
            };
            let admin_list: Vec<String> = admins.iter().map(|s| (*s).to_string()).collect();
            assert!(
                ensure_prompt_settings_mutation_authorized_with_admins(
                    &config,
                    &command(source.clone(), caller),
                    &admin_list,
                )
                .is_err(),
                "expected refusal for user={user} realm={realm:?} kind={kind:?}"
            );
        }
    }

    #[test]
    fn retained_cloud_profile_on_private_relay_uses_self_host_owner() {
        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some("ws://operator-relay".into());
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            relay_url: "wss://cloud-relay.example".into(),
            user_id: "cloud-owner".into(),
            realm_id: "cloud-realm".into(),
            ..Default::default()
        });
        let source = KernelCommandSource::RelayClient;
        let mut caller = KernelCaller::for_source(&source);
        caller.user_id = Some("cloud-owner".into());
        assert!(ensure_prompt_settings_mutation_authorized_with_admins(
            &config,
            &command(source.clone(), caller.clone()),
            &[],
        )
        .is_ok());

        caller.user_id = Some("collaborator".into());
        assert!(ensure_prompt_settings_mutation_authorized_with_admins(
            &config,
            &command(source, caller),
            &[],
        )
        .is_err());
    }
}
