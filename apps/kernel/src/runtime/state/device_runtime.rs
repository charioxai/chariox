//! Device requests. Only the runtime can ask the owner or resolve a Vault entry.
//! NetworkManager selects the exact destination before either happens.
use super::*;
use crate::config::vault_kind::VaultKind;
use crate::config::{UserCredentialSourceConfig, VaultUseBinding, VaultUseTarget};
use crate::local::{
    DeviceCommand, DeviceResult, VaultSecretStatus, WifiCommand, WIFI_PASSWORD_WAIT,
};
use crate::runtime::command::KernelCommand;
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;

fn refusal(code: &str, message: impl Into<String>) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.into(),
        message: message.into(),
    }
}

impl KernelRuntimeState {
    pub(crate) async fn device_request(
        &self,
        command: DeviceCommand,
    ) -> Result<DeviceResult, DaemonError> {
        self.owned.device.handle(command).await
    }

    pub(crate) async fn device_request_for_caller(
        &self,
        services: &crate::device::DeviceServices,
        caller: &KernelCommand,
        command: DeviceCommand,
    ) -> Result<DeviceResult, DaemonError> {
        let owner = self.kernel_owner_user_id();
        let user = crate::runtime::command::command_caller_user_id(caller);
        if matches!(command, DeviceCommand::Wifi(_))
            && user != crate::session::DEFAULT_LOCAL_USER_ID
            && user != owner
        {
            return Err(refusal(
                "device_permission_denied",
                "Only the machine owner can manage Wi-Fi.",
            ));
        }
        let (replace, selection) = match &command {
            DeviceCommand::Wifi(WifiCommand::Connect {
                request_password,
                selection_id,
                ..
            }) => (*request_password, *selection_id),
            _ => (false, None),
        };
        services
            .handle_with_wifi(command, |ssid, handle| async move {
                let target = VaultUseTarget::Wifi { ssid: ssid.clone() };
                self.require_unlocked_vault().map_err(|_| {
                    refusal(
                        "wifi_vault_locked",
                        "Unlock the Vault and try joining again.",
                    )
                })?;
                let id = match handle {
                    Some(id) if !replace => id,
                    requested => {
                        let entries = crate::credential::load_user_credentials()?;
                        let mut matches = entries.into_iter().filter(|entry| {
                            requested.as_ref().is_none_or(|id| id == &entry.id)
                                && matches!(&entry.source, UserCredentialSourceConfig::Vault { .. })
                                && VaultKind::of(entry) == Some(VaultKind::Password)
                                && entry
                                    .metadata
                                    .as_ref()
                                    .and_then(|m| m.use_binding.as_ref())
                                    .is_some_and(|binding| {
                                        binding.target == target
                                            && binding.value_kind
                                                == crate::config::VaultValueKind::Secret
                                    })
                        });
                        let first = matches.next();
                        // Never turn a stale selection into a new entry or update another one.
                        if requested.is_some() && first.is_none() {
                            return Err(refusal(
                                "wifi_password_required",
                                format!("Choose a Vault password saved for {ssid} and try again."),
                            ));
                        }
                        if matches.next().is_some() {
                            return Err(refusal(
                                "wifi_password_ambiguous",
                                format!("Choose which saved Wi-Fi password to use for {ssid}."),
                            ));
                        }
                        match first {
                            Some(entry) if !replace => entry.id,
                            previous => {
                                self.ask_wifi_password(&ssid, target.clone(), previous, selection)
                                    .await?
                            }
                        }
                    }
                };
                let actor = caller.caller.metaagent_id.as_deref().unwrap_or(&user);
                self.read_vault_value_for_use(actor, Default::default(), &id, &target, || Ok(()))
                    .await
                    .map(Some)
                    .map_err(|_| {
                        refusal(
                            "wifi_password_required",
                            format!("Choose a Vault password saved for {ssid} and try again."),
                        )
                    })
            })
            .await
    }

    async fn ask_wifi_password(
        &self,
        ssid: &str,
        target: VaultUseTarget,
        previous: Option<crate::config::UserCredentialConfig>,
        selection: Option<uuid::Uuid>,
    ) -> Result<String, DaemonError> {
        let owner = self.owned.config_projection.local_owner_user_id();
        let overwrite = previous.is_some();
        let credential = match previous {
            Some(entry) => entry,
            None => super::owner_vault::owner_credential(
                owner.clone(),
                format!("Wi-Fi {ssid}"),
                "Password",
                VaultUseBinding {
                    target,
                    value_kind: Default::default(),
                },
            )?,
        };
        let handle = credential.id.clone();
        let nonce = rand::random::<u64>();
        let id = match selection {
            Some(id) => format!("secret-request-wifi-{id}-{nonce:016x}"),
            None => format!("secret-request-{nonce:016x}"),
        };
        let copy = |key| {
            crate::session::runtime_card_copy("vault_secret_request", key)
                .expect("registered Wi-Fi card wording")
                .replace("{ssid}", ssid)
        };
        let prompt = crate::session::RuntimeInteraction::for_vault_secret(
            &id,
            format!("{VAULT_SECRET_OPERATION}{id}"),
            copy("wifi_title"),
            copy("wifi_message"),
            WIFI_PASSWORD_WAIT.as_secs(),
        );
        let answer = self
            .create_kernel_operation_interaction(
                InteractionSurface::named("vault_secret_request"),
                ACCESS_INTERACTION_SCOPE,
                &owner,
                prompt,
            )
            .await?;
        match self.store_answer(answer, credential, overwrite).await {
            VaultSecretStatus::Stored => Ok(handle),
            _ => Err(refusal(
                "wifi_password_required",
                format!("No password was saved for {ssid}. Try again."),
            )),
        }
    }

    pub(crate) fn device_services(&self) -> &crate::device::DeviceServices {
        &self.owned.device
    }
}
