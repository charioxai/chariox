//! Device requests. Only the runtime can ask the owner or resolve a Vault entry.
//! NetworkManager selects the exact destination before either happens. Camera requests enforce
//! the owner's agent access rule (`allow` / `ask` / `deny`) and record caller attribution for
//! the live in-use indicator.
use super::*;
use crate::config::vault_kind::VaultKind;
use crate::config::{UserCredentialSourceConfig, VaultUseBinding, VaultUseTarget};
use crate::device::{PairingAnswer, PairingAsk, PairingAsker, PairingQuestion};
use crate::local::{
    BluetoothCommand, CameraAgentPolicy, CameraCommand, DeviceCommand, DeviceResult,
    KernelConnectionClass, VaultSecretStatus, WifiCommand, WIFI_PASSWORD_WAIT,
};
use crate::runtime::command::KernelCommand;
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle};

const CAMERA_APPROVAL_TIMEOUT_SECS: u64 = 120;
pub(crate) const BLUETOOTH_PAIR_OPERATION: &str = "bluetooth-pair:";
const BLUETOOTH_PAIR_CARD_PREFIX: &str = "bluetooth-pair-";
const BLUETOOTH_PAIR_CHOICE: &str = "pair";
const BLUETOOTH_DECLINE_CHOICE: &str = "do_not_pair";
const BLUETOOTH_CODE_CHOICE: &str = "code";

/// A pairing card still waiting when BlueZ cancels its question or the pairing ends: it leaves
/// every client.
struct OpenPairingCard<'a> {
    state: &'a KernelRuntimeState,
    id: &'a str,
    waiting: bool,
}

impl Drop for OpenPairingCard<'_> {
    fn drop(&mut self) {
        if !self.waiting {
            return;
        }
        let _ = self.state.owned.settle_card_condition_met(
            ACCESS_INTERACTION_SCOPE,
            self.id,
            "pairing_ended".into(),
        );
    }
}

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
        let pairing = match &command {
            DeviceCommand::Bluetooth(BluetoothCommand::Pair { .. }) => {
                // A person's tap on Pair is their yes. Anyone else's pairing waits for one.
                if !caller.is_terminal_caller() {
                    self.ask_to_pair(services, &command).await?;
                }
                Some(self.bluetooth_pairing_asker())
            }
            _ => None,
        };
        let result = services
            .handle_asking(
                command,
                |ssid, handle| async move {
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
                                    && matches!(
                                        &entry.source,
                                        UserCredentialSourceConfig::Vault { .. }
                                    )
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
                                    format!(
                                        "Choose a Vault password saved for {ssid} and try again."
                                    ),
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
                                    self.ask_wifi_password(
                                        &ssid,
                                        target.clone(),
                                        previous,
                                        selection,
                                    )
                                    .await?
                                }
                            }
                        }
                    };
                    let actor = caller.caller.metaagent_id.as_deref().unwrap_or(&user);
                    self.read_vault_value_for_use(
                        actor,
                        Default::default(),
                        &id,
                        &target,
                        || Ok(()),
                    )
                    .await
                    .map(Some)
                    .map_err(|_| {
                        refusal(
                            "wifi_password_required",
                            format!("Choose a Vault password saved for {ssid} and try again."),
                        )
                    })
                },
                pairing,
            )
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

    /// Asks the person whether to pair before anyone but them starts a pairing.
    async fn ask_to_pair(
        &self,
        services: &crate::device::DeviceServices,
        command: &DeviceCommand,
    ) -> Result<(), DaemonError> {
        let DeviceCommand::Bluetooth(BluetoothCommand::Pair { address }) = command else {
            return Ok(());
        };
        let status = services
            .handle(DeviceCommand::Bluetooth(BluetoothCommand::Status))
            .await?;
        let crate::local::DeviceResult::Bluetooth { bluetooth } = status else {
            return Ok(());
        };
        // An unknown device is refused by the pairing itself, which says to scan.
        let Some(device) = bluetooth
            .devices
            .into_iter()
            .find(|device| device.address.eq_ignore_ascii_case(address))
        else {
            return Ok(());
        };
        let question = PairingQuestion {
            device: device.name,
            ask: PairingAsk::Pair,
        };
        match self.ask_bluetooth_pairing(question).await {
            PairingAnswer::Pair(_) => Ok(()),
            PairingAnswer::DoNotPair => Err(refusal(
                "bluetooth_pairing_declined",
                "The person chose not to pair this device.",
            )),
            PairingAnswer::Unanswered => Err(refusal(
                "bluetooth_pairing_timeout",
                "Nobody answered the pairing card in time.",
            )),
        }
    }

    fn bluetooth_pairing_asker(&self) -> PairingAsker {
        let state = self.clone();
        Arc::new(move |question| {
            let state = state.clone();
            Box::pin(async move { state.ask_bluetooth_pairing(question).await })
        })
    }

    /// One card on every client of the owner; the first answer counts. Dropping the returned
    /// future withdraws the card everywhere.
    async fn ask_bluetooth_pairing(&self, question: PairingQuestion) -> PairingAnswer {
        let copy = |key: &str| {
            crate::session::runtime_card_copy("card_action", key)
                .expect("registered Bluetooth pairing card wording")
                .replace("{device}", &question.device)
        };
        let id = format!("{BLUETOOTH_PAIR_CARD_PREFIX}{:016x}", rand::random::<u64>());
        let message = match &question.ask {
            PairingAsk::Pair => copy("bluetooth_pair_message"),
            PairingAsk::Compare(code) => copy("bluetooth_pair_compare").replace("{code}", code),
            PairingAsk::TypeOnDevice(code) => copy("bluetooth_pair_type").replace("{code}", code),
            PairingAsk::EnterCode => copy("bluetooth_pair_enter"),
        };
        let pair = RuntimeInteractionChoice::new(
            BLUETOOTH_PAIR_CHOICE,
            copy("bluetooth_pair_allow"),
            BLUETOOTH_PAIR_CHOICE,
            Some(RuntimeInteractionChoiceStyle::Primary),
        );
        let decline = RuntimeInteractionChoice::new(
            BLUETOOTH_DECLINE_CHOICE,
            copy("bluetooth_pair_deny"),
            BLUETOOTH_DECLINE_CHOICE,
            Some(RuntimeInteractionChoiceStyle::Danger),
        );
        let choices = match &question.ask {
            // The code is typed into the card: its reply is the yes.
            PairingAsk::EnterCode => vec![decline],
            // The device answers once the code is typed on it; the person can only stop it.
            PairingAsk::TypeOnDevice(_) => vec![decline],
            PairingAsk::Pair | PairingAsk::Compare(_) => vec![pair, decline],
        };
        let mut interaction = RuntimeInteraction::for_kernel_operation(
            &id,
            format!("{BLUETOOTH_PAIR_OPERATION}{id}"),
            copy("bluetooth_pair_title"),
            message,
            choices,
        )
        .with_timeout_sec(crate::device::PAIRING_ANSWER_WAIT.as_secs());
        if question.ask == PairingAsk::EnterCode {
            // The code is the answer: clients take a typed reply on a choice card.
            interaction = interaction.into_choice().with_text_reply(
                crate::session::RuntimeInteractionCustomChoice::new(
                    BLUETOOTH_CODE_CHOICE,
                    copy("bluetooth_pair_code_label"),
                    None,
                    Some(1),
                    Some(16),
                ),
            );
        }
        let owner = self.owned.config_projection.local_owner_user_id();
        let Ok(answer) = self
            .create_kernel_operation_interaction(
                InteractionSurface::named("card_action"),
                ACCESS_INTERACTION_SCOPE,
                &owner,
                interaction,
            )
            .await
        else {
            crate::logging::warn_with_fields(
                "device.bluetooth",
                "the pairing card could not open",
                serde_json::json!({ "card_id": id }),
            );
            return PairingAnswer::DoNotPair;
        };
        let mut open = OpenPairingCard {
            state: self,
            id: &id,
            waiting: true,
        };
        let resolution = answer.await;
        open.waiting = false;
        let Ok(resolution) = resolution else {
            return PairingAnswer::Unanswered;
        };
        match resolution.explicit_choice() {
            Some(BLUETOOTH_PAIR_CHOICE) => PairingAnswer::Pair(None),
            Some(BLUETOOTH_CODE_CHOICE) => PairingAnswer::Pair(resolution.reply.clone()),
            Some(_) => PairingAnswer::DoNotPair,
            None => PairingAnswer::Unanswered,
        }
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
