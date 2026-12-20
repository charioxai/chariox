//! Device requests. Only the runtime can ask the owner or resolve a Vault entry.
//! NetworkManager selects the exact destination before either happens. Camera requests enforce
//! the owner's agent access rule (`allow` / `ask` / `deny`) and record caller attribution for
//! the live in-use indicator.
use super::*;
use crate::config::vault_kind::VaultKind;
use crate::config::{UserCredentialSourceConfig, VaultUseBinding, VaultUseTarget};
use crate::local::{
    CameraAgentPolicy, CameraCommand, DeviceCommand, DeviceResult, KernelConnectionClass,
    VaultSecretStatus, WifiCommand, WIFI_PASSWORD_WAIT,
};
use crate::runtime::command::KernelCommand;
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle};

const CAMERA_APPROVAL_TIMEOUT_SECS: u64 = 120;

fn refusal(code: &str, message: impl Into<String>) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.into(),
        message: message.into(),
    }
}

fn is_agent_caller(caller: &KernelCommand) -> bool {
    caller.caller.connection_class == Some(KernelConnectionClass::KernelAgent)
        || caller
            .caller
            .metaagent_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
}

fn camera_actor_label(caller: &KernelCommand) -> String {
    if let Some(meta) = caller
        .caller
        .metaagent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return format!("agent:{meta}");
    }
    if caller.caller.connection_class == Some(KernelConnectionClass::KernelAgent) {
        return "agent".into();
    }
    "ui".into()
}

fn camera_command_requires_agent_rule(command: &CameraCommand) -> bool {
    !matches!(
        command,
        CameraCommand::Status {} | CameraCommand::List {} | CameraCommand::Gallery { .. }
    )
}

fn camera_card_copy(key: &str) -> &'static str {
    crate::session::runtime_card_copy("card_action", key)
        .expect("registered card_action camera copy key")
}

fn describe_camera_action(command: &CameraCommand) -> &'static str {
    let key = match command {
        CameraCommand::SetSettings { .. } => "camera_access_action_set_settings",
        CameraCommand::StartViewfinder { .. } => "camera_access_action_start_viewfinder",
        CameraCommand::StopViewfinder {} => "camera_access_action_stop_viewfinder",
        CameraCommand::PreviewFrame {} => "camera_access_action_preview_frame",
        CameraCommand::CapturePhoto { .. } => "camera_access_action_capture_photo",
        CameraCommand::CaptureVideo { .. } => "camera_access_action_capture_video",
        CameraCommand::ReadMedia { .. } => "camera_access_action_read_media",
        CameraCommand::DeleteMedia { .. } => "camera_access_action_delete_media",
        CameraCommand::SetPolicy { .. } => "camera_access_action_set_policy",
        CameraCommand::Status {} | CameraCommand::List {} | CameraCommand::Gallery { .. } => {
            "camera_access_action_status"
        }
    };
    camera_card_copy(key)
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
        if let DeviceCommand::Location(location) = command {
            return self.location_request(services, caller, location).await;
        }
        if let DeviceCommand::Camera(camera) = command {
            return self
                .camera_request_for_caller(services, caller, camera)
                .await;
        }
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
        let is_lock_command = matches!(
            command,
            DeviceCommand::Lock(crate::local::LockCommand::Lock)
        );
        let (replace, selection) = match &command {
            DeviceCommand::Wifi(WifiCommand::Connect {
                request_password,
                selection_id,
                ..
            }) => (*request_password, *selection_id),
            _ => (false, None),
        };
        let result = services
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
            .await;
        if is_lock_command
            && matches!(
                result,
                Ok(DeviceResult::Lock { ref lock }) if lock.locked
            )
        {
            self.on_device_screen_locked().await;
        }
        result
    }

    /// Stops in-flight voice conversations and discards buffered dictation uploads started from
    /// this device's own screen when the screen locks (remote owner clients are unaffected).
    pub(crate) async fn on_device_screen_locked(&self) {
        self.owned.dictation.discard_device_screen_uploads();
        self.owned
            .voice_conversations
            .end_device_screen_conversations("This device was locked.")
            .await;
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
                    extra_targets: Vec::new(),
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

    async fn location_request(
        &self,
        services: &crate::device::DeviceServices,
        caller: &KernelCommand,
        command: crate::local::LocationCommand,
    ) -> Result<DeviceResult, DaemonError> {
        use crate::local::LocationCommand as L;
        let owner = self.kernel_owner_user_id();
        let user = crate::runtime::command::command_caller_user_id(caller);
        let denied = || {
            refusal(
                "location_denied",
                "Use Location from the device or ask an agent on this machine.",
            )
        };
        if user != owner && user != crate::session::DEFAULT_LOCAL_USER_ID {
            return Err(denied());
        }
        if matches!(command, L::Status {}) {
            return services.location_for(command, None).await;
        }
        if caller.is_terminal_caller() {
            if matches!(command, L::Current {} | L::Summary {} | L::Track { .. })
                && !caller.same_computer
            {
                return Err(denied());
            }
            return services.location_for(command, None).await;
        }
        let run = caller.provider_run_id.as_deref().ok_or_else(denied)?;
        let reach = self.reach_caller_for_run(run)?;
        if caller.reach_caller_id().as_deref() != Some(reach.id.as_str())
            || matches!(command, L::SetEnabled { .. } | L::SetAgents { .. })
        {
            return Err(denied());
        }
        services.location_for(command, Some(reach.harness)).await
    }

    async fn camera_request_for_caller(
        &self,
        services: &crate::device::DeviceServices,
        caller: &KernelCommand,
        command: CameraCommand,
    ) -> Result<DeviceResult, DaemonError> {
        let agent = is_agent_caller(caller);
        let owner = self.owned.config_projection.local_owner_user_id();
        let user = crate::runtime::command::command_caller_user_id(caller);
        if matches!(command, CameraCommand::SetPolicy { .. })
            && (agent || (user != crate::session::DEFAULT_LOCAL_USER_ID && user != owner))
        {
            return Err(refusal(
                "camera_policy_owner_only",
                "Only the machine owner can change camera rules.",
            ));
        }

        let actor = camera_actor_label(caller);
        if agent && camera_command_requires_agent_rule(&command) {
            match services.camera_policy().allow_agents {
                CameraAgentPolicy::Allow => {}
                CameraAgentPolicy::Deny => {
                    return Err(refusal(
                        "camera_agent_denied",
                        "Camera access for agents is turned off. Enable it in Settings > Camera.",
                    ));
                }
                CameraAgentPolicy::Ask => {
                    self.request_camera_agent_approval(&owner, &actor, &command)
                        .await?;
                }
            }
        }

        let camera = services.handle_camera_for_actor(command, &actor).await?;
        Ok(DeviceResult::Camera {
            camera: Box::new(camera),
        })
    }

    async fn request_camera_agent_approval(
        &self,
        owner: &str,
        actor: &str,
        command: &CameraCommand,
    ) -> Result<(), DaemonError> {
        let id = format!("camera-access-{:016x}", rand::random::<u64>());
        let action_desc = describe_camera_action(command);
        let agent_name = actor.strip_prefix("agent:").unwrap_or(actor);
        let title = camera_card_copy("camera_access_title")
            .replace("{actor}", agent_name)
            .replace("{action}", action_desc);
        let message = camera_card_copy("camera_access_message")
            .replace("{actor}", agent_name)
            .replace("{action}", action_desc);
        let interaction = RuntimeInteraction::for_kernel_operation(
            &id,
            &id,
            title,
            message,
            vec![
                RuntimeInteractionChoice::new(
                    "allow",
                    camera_card_copy("camera_access_allow_once"),
                    "allow",
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                RuntimeInteractionChoice::new(
                    "deny",
                    camera_card_copy("camera_access_deny"),
                    "deny",
                    Some(RuntimeInteractionChoiceStyle::Danger),
                ),
            ],
        )
        .with_timeout_sec(CAMERA_APPROVAL_TIMEOUT_SECS);
        let receiver = self
            .create_kernel_operation_interaction(
                InteractionSurface::named("card_action"),
                ACCESS_INTERACTION_SCOPE,
                owner,
                interaction,
            )
            .await?;
        match tokio::time::timeout(
            std::time::Duration::from_secs(CAMERA_APPROVAL_TIMEOUT_SECS),
            receiver,
        )
        .await
        {
            Ok(Ok(resolution)) if resolution.explicit_choice() == Some("allow") => Ok(()),
            Ok(Ok(_)) => Err(refusal(
                "camera_agent_denied",
                "Camera access request was denied by the owner.",
            )),
            _ => {
                let _ = self
                    .timeout_runtime_interaction(ACCESS_INTERACTION_SCOPE, &id)
                    .await;
                Err(refusal(
                    "camera_agent_denied",
                    "Camera access request timed out without owner approval.",
                ))
            }
        }
    }

    pub(crate) fn device_services(&self) -> &crate::device::DeviceServices {
        &self.owned.device
    }
}
