use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::local::{
    GetPromptSettingRequest, ListPromptSettingsRequest, LocalDaemonRequest, LocalDaemonResponse,
    PreviewPromptSettingRequest, ResetAllPromptSettingsRequest, ResetPromptSettingRequest,
    UpdatePromptSettingRequest,
};
use crate::prompt_assembly::PromptTemplateRegistry;
use crate::runtime::command::{KernelCallerKind, KernelCommand, KernelCommandSource};
use crate::runtime::projection::DaemonConfigProjectionStore;
use std::collections::BTreeMap;

pub async fn execute_prompt_settings_request(
    config_projection: &DaemonConfigProjectionStore,
    command: &KernelCommand,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    ensure_prompt_settings_read_authorized(command)?;
    let config = config_projection.snapshot();
    let registry = PromptTemplateRegistry::from_env();
    match request {
        LocalDaemonRequest::ListPromptSettings(ListPromptSettingsRequest) => {
            Ok(LocalDaemonResponse::PromptSettingsListed {
                settings: registry
                    .list_settings()?
                    .into_iter()
                    .filter(|setting| !setting.id.contains("workspace-live-sync"))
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
            ensure_prompt_settings_mutation_authorized(&config, command)?;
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
            ensure_prompt_settings_mutation_authorized(&config, command)?;
            Ok(LocalDaemonResponse::PromptSetting {
                setting: registry.reset_setting_if_version(
                    &id,
                    expected_revision,
                    &expected_sha256,
                )?,
            })
        }
        LocalDaemonRequest::ResetAllPromptSettings(ResetAllPromptSettingsRequest { expected }) => {
            ensure_prompt_settings_mutation_authorized(&config, command)?;
            Ok(LocalDaemonResponse::PromptSettingsReset {
                settings: registry.reset_all_settings_if_versions(&expected)?,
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
    let authenticated_owner = matches!(command.source, KernelCommandSource::RelayClient)
        && crate::runtime::cloud_relay_authorization::relay_caller_acts_for_owner(
            config,
            &command.caller,
        );
    let authenticated_admin = command
        .caller
        .user_id
        .as_deref()
        .is_some_and(|id| configured_admins.iter().any(|admin| admin == id));
    if trusted_local || authenticated_owner || authenticated_admin {
        return Ok(());
    }
    Err(DaemonError::LocalTransport {
        operation: "prompt settings authorization",
        message: "prompt settings require a local caller or configured kernel administrator"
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
    fn row_2421_relay_owner_can_mutate_prompt_settings_while_collaborator_stays_refused() {
        let self_hosted = DaemonConfig::for_tests();
        let source = KernelCommandSource::RelayClient;
        let mut local_owner = KernelCaller::for_source(&source);
        local_owner.user_id = Some(crate::session::DEFAULT_LOCAL_USER_ID.to_string());
        assert!(ensure_prompt_settings_mutation_authorized_with_admins(
            &self_hosted,
            &command(source.clone(), local_owner.clone()),
            &[],
        )
        .is_ok());
        assert!(ensure_prompt_settings_mutation_authorized_with_admins(
            &self_hosted,
            &command(
                KernelCommandSource::RelayPeer,
                KernelCaller {
                    user_id: Some(crate::session::DEFAULT_LOCAL_USER_ID.to_string()),
                    ..KernelCaller::for_source(&KernelCommandSource::RelayPeer)
                },
            ),
            &[],
        )
        .is_err());

        let mut cloud = DaemonConfig::for_tests();
        cloud.relay_url = Some("wss://cloud-relay".to_string());
        cloud.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            relay_url: "wss://cloud-relay".to_string(),
            user_id: "cloud-owner".to_string(),
            realm_id: "cloud-realm".to_string(),
            ..Default::default()
        });
        let cloud_owner = KernelCaller {
            user_id: Some("cloud-owner".to_string()),
            realm_id: Some("cloud-realm".to_string()),
            ..KernelCaller::for_source(&source)
        };
        assert!(ensure_prompt_settings_mutation_authorized_with_admins(
            &cloud,
            &command(source.clone(), cloud_owner.clone()),
            &[],
        )
        .is_ok());
        assert!(ensure_prompt_settings_mutation_authorized_with_admins(
            &cloud,
            &command(
                source.clone(),
                KernelCaller {
                    realm_id: Some("other-realm".to_string()),
                    ..cloud_owner.clone()
                },
            ),
            &[],
        )
        .is_err());
        assert!(ensure_prompt_settings_mutation_authorized_with_admins(
            &cloud,
            &command(
                source,
                KernelCaller {
                    user_id: Some("collaborator".to_string()),
                    ..cloud_owner
                },
            ),
            &[],
        )
        .is_err());
    }
}
