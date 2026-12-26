// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Device requests. Only the runtime can ask the owner or resolve a Vault entry.
//! NetworkManager selects the exact destination before either happens. Camera requests enforce
//! the owner's agent access rule (`allow` / `ask` / `deny`) and record caller attribution for
//! the live in-use indicator.
use super::*;
use crate::config::vault_kind::VaultKind;
use crate::config::{UserCredentialSourceConfig, VaultUseBinding, VaultUseTarget};
use crate::device::connectivity_guard::{
    ConnectivityChange, CONNECTIVITY_AGENT_APPROVAL_TIMEOUT_SECS, DEVICE_GUARD_OPERATION_PREFIX,
};
use crate::device::{PairingAnswer, PairingAsk, PairingAsker, PairingQuestion};
use crate::durable_state::app_agent_rules::AgentSwitch;
use crate::local::{
    AirplaneCommand, BluetoothCommand, CameraCommand, DeviceCommand, DeviceResult,
    KernelConnectionClass, MobileCommand, VaultSecretStatus, WifiCommand, WIFI_PASSWORD_WAIT,
};
use crate::runtime::command::KernelCommand;
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle};
use std::sync::Arc;

pub const BLUETOOTH_PAIR_OPERATION: &str = "bluetooth-pair:";
pub const BLUETOOTH_PAIR_CARD_PREFIX: &str = "bluetooth-pair-";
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

pub fn refusal(code: &str, message: impl Into<String>) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.into(),
        message: message.into(),
    }
}

pub fn is_agent_caller(caller: &KernelCommand) -> bool {
    caller.is_from_an_agent()
}

fn connectivity_actor_label(caller: &KernelCommand) -> String {
    if let Some(meta) = caller
        .caller
        .metaagent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return meta.to_owned();
    }
    match caller.caller.connection_class {
        Some(KernelConnectionClass::ExternalAgent) => "An external agent".into(),
        Some(KernelConnectionClass::KernelAgent) => "An agent".into(),
        _ => "A remote session".into(),
    }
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
    if is_agent_caller(caller) {
        return "agent".into();
    }
    "ui".into()
}

const CAMERA_APP_ID: &str = "com.chariox.camera";

/// The Camera App's name for what the command does, whose group carries the person's switch.
/// Looking at what cameras there are and which files exist needs none.
fn camera_app_action(command: &CameraCommand) -> Option<&'static str> {
    match command {
        CameraCommand::Status {} | CameraCommand::List {} | CameraCommand::Gallery { .. } => None,
        CameraCommand::SetSettings { .. } => Some("camera_set_settings"),
        CameraCommand::StartViewfinder { .. } => Some("camera_viewfinder_start"),
        CameraCommand::StopViewfinder {} => Some("camera_viewfinder_stop"),
        CameraCommand::PreviewFrame {} => Some("camera_preview_frame"),
        CameraCommand::CapturePhoto { .. } => Some("camera_capture_photo"),
        CameraCommand::CaptureVideo { .. } => Some("camera_capture_video"),
        CameraCommand::ReadMedia { .. } => Some("camera_read_media"),
        CameraCommand::DeleteMedia { .. } => Some("camera_delete_media"),
        CameraCommand::UndoDelete { .. } => Some("camera_undo_delete"),
    }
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
        CameraCommand::UndoDelete { .. } => "camera_access_action_undo_delete",
        CameraCommand::Status {} | CameraCommand::List {} | CameraCommand::Gallery { .. } => {
            "camera_access_action_status"
        }
    };
    camera_card_copy(key)
}

impl KernelRuntimeState {
    pub async fn device_request(
        &self,
        command: DeviceCommand,
    ) -> Result<DeviceResult, DaemonError> {
        self.owned.device.handle(command).await
    }

    /// Whether `caller` is one of this kernel owner's own Chariox agents (locally or forwarded
    /// from another kernel of the owner), and not an outside agent or acting on a guest's turn.
    pub fn is_owners_own_agent(&self, caller: &KernelCommand) -> bool {
        let user = crate::runtime::command::command_caller_user_id(caller);
        if !self.acts_for_kernel_owner(&user) {
            return false;
        }
        match &caller.forwarded_for_agent {
            Some(crate::runtime::command::ForwardedAgent::InChariox { .. }) => true,
            Some(crate::runtime::command::ForwardedAgent::OutsideChariox) => false,
            None => {
                caller.caller.connection_class == Some(KernelConnectionClass::KernelAgent)
                    && !self
                        .agent_behind(caller)
                        .or_else(|| caller.caller.metaagent_id.clone())
                        .is_some_and(|agent_id| self.agent_sends_for_a_guest(&agent_id))
            }
        }
    }

    fn is_owner_terminal_or_own_agent(&self, caller: &KernelCommand) -> bool {
        let user = crate::runtime::command::command_caller_user_id(caller);
        (caller.forwarded_for_agent.is_none()
            && caller.is_terminal_caller()
            && self.acts_for_kernel_owner(&user))
            || self.is_owners_own_agent(caller)
    }

    #[cfg(all(
        any(test, feature = "test-support"),
        target_os = "linux",
        not(chariox_device_unsupported)
    ))]
    pub async fn device_request_for_caller(
        &self,
        services: &crate::device::DeviceServices,
        caller: &KernelCommand,
        command: DeviceCommand,
    ) -> Result<DeviceResult, DaemonError> {
        self.device_request_for_caller_inner(services, None, caller, true, command)
            .await
    }

    pub async fn device_request_for_caller_arc(
        &self,
        services: Arc<crate::device::DeviceServices>,
        caller: &KernelCommand,
        from_device_screen: bool,
        command: DeviceCommand,
    ) -> Result<DeviceResult, DaemonError> {
        let services_ref = Arc::clone(&services);
        self.device_request_for_caller_inner(
            &services_ref,
            Some(services),
            caller,
            from_device_screen,
            command,
        )
        .await
    }

    async fn device_request_for_caller_inner(
        &self,
        services: &crate::device::DeviceServices,
        services_arc: Option<Arc<crate::device::DeviceServices>>,
        caller: &KernelCommand,
        from_device_screen: bool,
        command: DeviceCommand,
    ) -> Result<DeviceResult, DaemonError> {
        if let DeviceCommand::Location(location) = command {
            return self.location_request(services, caller, location).await;
        }
        if let DeviceCommand::SignIns(sign_ins) = command {
            return self
                .sign_ins_request(services, caller, from_device_screen, sign_ins)
                .await;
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
        if let (Some(change), Some(guarded_services)) = (
            ConnectivityChange::classify_disable(&command),
            services_arc.filter(|_| caller.caller.is_agent() || !from_device_screen),
        ) {
            return self
                .guarded_connectivity_disable(guarded_services, caller, change, command)
                .await;
        }
        let restored = ConnectivityChange::classify_restore(&command);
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
                // Row 2248: the owner's tap or the owner's own agent pairs directly with no
                // pre-pair card. Outside agents and guests still wait for the owner's yes.
                if !self.is_owner_terminal_or_own_agent(caller) {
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
        if let (Some(restored), Ok(ref device_result)) = (restored, &result) {
            self.reconcile_restored_connectivity(services, restored, device_result)
                .await;
        }
        result
    }

    async fn reconcile_restored_connectivity(
        &self,
        services: &crate::device::DeviceServices,
        restored: ConnectivityChange,
        result: &DeviceResult,
    ) {
        let mut to_clear = vec![restored];
        if let DeviceResult::Airplane { airplane } = result {
            if !airplane.enabled {
                if airplane.wifi {
                    to_clear.push(ConnectivityChange::WifiOff);
                }
                // AirplaneState.mobile only reflects WwanEnabled, not mobile data autoconnect.
                // Clear a pending MobileDataOff revert only when actual mobile data is enabled.
                if airplane.mobile
                    && services
                        .connectivity_guard()
                        .has_pending(ConnectivityChange::MobileDataOff)
                        .await
                    && matches!(
                        services
                            .handle(DeviceCommand::Mobile(MobileCommand::Status))
                            .await,
                        Ok(DeviceResult::Mobile { mobile }) if mobile.data_enabled
                    )
                {
                    to_clear.push(ConnectivityChange::MobileDataOff);
                }
            }
        }
        for item in to_clear {
            let cleared = services.connectivity_guard().clear_restored(item).await;
            if cleared.changed {
                let _ = services.sync_pending_connectivity_revert().await;
            }
            if let Some(old_id) = cleared.dismissed_interaction_id {
                let _ = self
                    .timeout_runtime_interaction(ACCESS_INTERACTION_SCOPE, &old_id)
                    .await;
            }
        }
    }

    async fn guarded_connectivity_disable(
        &self,
        services: Arc<crate::device::DeviceServices>,
        caller: &KernelCommand,
        change: ConnectivityChange,
        command: DeviceCommand,
    ) -> Result<DeviceResult, DaemonError> {
        match change {
            ConnectivityChange::WifiOff => {
                let current = services
                    .handle(DeviceCommand::Wifi(WifiCommand::Status {}))
                    .await?;
                if matches!(&current, DeviceResult::Wifi { wifi } if !wifi.enabled) {
                    return Ok(current);
                }
            }
            ConnectivityChange::MobileDataOff => {
                let current = services
                    .handle(DeviceCommand::Mobile(MobileCommand::Status))
                    .await?;
                if matches!(&current, DeviceResult::Mobile { mobile } if !mobile.data_enabled) {
                    return Ok(current);
                }
            }
            ConnectivityChange::AirplaneOn => {
                let current = services
                    .handle(DeviceCommand::Airplane(AirplaneCommand::Status))
                    .await?;
                if matches!(&current, DeviceResult::Airplane { airplane } if airplane.enabled) {
                    return Ok(current);
                }
            }
        }

        let owner = self.owned.config_projection.local_owner_user_id();
        let revert_wait = services.connectivity_revert_wait();
        let revert_secs = revert_wait.as_secs().max(1);
        let agent = caller.caller.is_agent();
        let actor = connectivity_actor_label(caller);

        if agent {
            self.request_connectivity_agent_approval(&owner, &actor, change, revert_secs)
                .await?;
        }

        let revert_at_ms = crate::session::unix_epoch_ms()
            .saturating_add(revert_wait.as_millis().min(u64::MAX as u128) as u64);
        let preview = services
            .connectivity_guard()
            .preview_disable(change, revert_at_ms)
            .await;
        services
            .save_pending_connectivity_revert(Some(&preview))
            .await?;

        let result = match services.handle(command).await {
            Ok(result) => result,
            Err(error) => {
                // A failing disable call can still have flipped the radio off before a later
                // status read failed. Attempt immediate restoration; if that succeeds, sync disk
                // from the current in-memory guard (never stale pre-call state). If immediate
                // restoration fails, keep the durable restore point and run bounded retries.
                let mut rollback =
                    crate::device::connectivity_guard::PendingConnectivityRevert::default();
                rollback.record(change);
                match services.revert_steps(rollback).await {
                    Ok(()) => {
                        let _ = services.sync_pending_connectivity_revert().await;
                    }
                    Err((_unrestored, _revert_error)) => {
                        let recovery_id =
                            format!("connectivity-recover-{:016x}", rand::random::<u64>());
                        let committed = services
                            .connectivity_guard()
                            .commit_disable(change, revert_at_ms, recovery_id)
                            .await;
                        if let Some(old_id) = committed.superseded_interaction_id {
                            let _ = self
                                .timeout_runtime_interaction(ACCESS_INTERACTION_SCOPE, &old_id)
                                .await;
                        }
                        let _ = services.sync_pending_connectivity_revert().await;
                        let bg_services = Arc::clone(&services);
                        let generation = committed.generation;
                        let cancel_rx = committed.cancel_rx;
                        tokio::spawn(async move {
                            tokio::select! {
                                _ = cancel_rx => {}
                                _ = tokio::time::sleep(revert_wait) => {
                                    if let Some((snapshot, recovery_cancel)) = bg_services
                                        .connectivity_guard()
                                        .begin_recovery(generation)
                                        .await
                                    {
                                        bg_services
                                            .drive_connectivity_recovery(
                                                generation,
                                                snapshot,
                                                recovery_cancel,
                                            )
                                            .await;
                                    }
                                }
                            }
                        });
                    }
                }
                return Err(error);
            }
        };

        let interaction_id = format!("connectivity-revert-{:016x}", rand::random::<u64>());
        let committed = services
            .connectivity_guard()
            .commit_disable(change, revert_at_ms, interaction_id.clone())
            .await;
        if let Some(old_id) = committed.superseded_interaction_id {
            let _ = self
                .timeout_runtime_interaction(ACCESS_INTERACTION_SCOPE, &old_id)
                .await;
        }
        let _ = services.sync_pending_connectivity_revert().await;

        let state_label = camera_card_copy(committed.snapshot.state_copy_key());
        let summary = if agent {
            camera_card_copy("connectivity_summary_agent").replace("{actor}", &actor)
        } else {
            camera_card_copy("connectivity_summary_remote").to_owned()
        };
        let title = camera_card_copy("connectivity_revert_title").replace("{state}", state_label);
        let message = camera_card_copy("connectivity_revert_message")
            .replace("{summary}", &summary)
            .replace("{seconds}", &revert_secs.to_string());
        let interaction = RuntimeInteraction::for_kernel_operation(
            &interaction_id,
            format!("{DEVICE_GUARD_OPERATION_PREFIX}{interaction_id}"),
            title,
            message,
            vec![
                RuntimeInteractionChoice::new(
                    "keep",
                    camera_card_copy("connectivity_revert_keep"),
                    "keep",
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                RuntimeInteractionChoice::new(
                    "revert",
                    camera_card_copy("connectivity_revert_now"),
                    "revert",
                    Some(RuntimeInteractionChoiceStyle::Danger),
                ),
            ],
        )
        .with_timeout_sec(revert_secs);

        let receiver = match self
            .create_kernel_operation_interaction(
                InteractionSurface::named("card_action"),
                ACCESS_INTERACTION_SCOPE,
                &owner,
                interaction,
            )
            .await
        {
            Ok(receiver) => receiver,
            Err(error) => {
                // Fail safe: never leave a remote/agent connectivity cut active without a guard.
                if let Some((snapshot, recovery_cancel)) = services
                    .connectivity_guard()
                    .begin_recovery(committed.generation)
                    .await
                {
                    let bg_services = Arc::clone(&services);
                    let generation = committed.generation;
                    tokio::spawn(async move {
                        bg_services
                            .drive_connectivity_recovery(generation, snapshot, recovery_cancel)
                            .await;
                    });
                }
                return Err(error);
            }
        };

        let state = self.clone();
        let generation = committed.generation;
        let cancel_rx = committed.cancel_rx;
        tokio::spawn(async move {
            enum Outcome {
                Cancelled,
                Keep,
                RevertNow,
                TimedOut,
            }
            let outcome = tokio::select! {
                _ = cancel_rx => Outcome::Cancelled,
                answer = receiver => match answer {
                    Ok(resolution) if resolution.explicit_choice() == Some("keep") => Outcome::Keep,
                    _ => Outcome::RevertNow,
                },
                _ = tokio::time::sleep(revert_wait) => Outcome::TimedOut,
            };
            match outcome {
                Outcome::Cancelled => {}
                Outcome::Keep => {
                    if services
                        .connectivity_guard()
                        .confirm_generation(generation)
                        .await
                    {
                        let _ = services.sync_pending_connectivity_revert().await;
                    }
                }
                Outcome::RevertNow => {
                    if let Some((snapshot, recovery_cancel)) = services
                        .connectivity_guard()
                        .begin_recovery(generation)
                        .await
                    {
                        services
                            .drive_connectivity_recovery(generation, snapshot, recovery_cancel)
                            .await;
                    }
                }
                Outcome::TimedOut => {
                    let _ = state
                        .timeout_runtime_interaction(ACCESS_INTERACTION_SCOPE, &interaction_id)
                        .await;
                    if let Some((snapshot, recovery_cancel)) = services
                        .connectivity_guard()
                        .begin_recovery(generation)
                        .await
                    {
                        services
                            .drive_connectivity_recovery(generation, snapshot, recovery_cancel)
                            .await;
                    }
                }
            }
        });

        Ok(result)
    }

    async fn request_connectivity_agent_approval(
        &self,
        owner: &str,
        actor: &str,
        change: ConnectivityChange,
        revert_secs: u64,
    ) -> Result<(), DaemonError> {
        let id = format!("connectivity-approve-{:016x}", rand::random::<u64>());
        let action = camera_card_copy(change.action_copy_key());
        let title = camera_card_copy("connectivity_agent_title")
            .replace("{actor}", actor)
            .replace("{action}", action);
        let message = camera_card_copy("connectivity_agent_message")
            .replace("{actor}", actor)
            .replace("{action}", action)
            .replace("{seconds}", &revert_secs.to_string());
        let interaction = RuntimeInteraction::for_kernel_operation(
            &id,
            format!("{DEVICE_GUARD_OPERATION_PREFIX}{id}"),
            title,
            message,
            vec![
                RuntimeInteractionChoice::new(
                    "allow",
                    camera_card_copy("connectivity_agent_allow"),
                    "allow",
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                RuntimeInteractionChoice::new(
                    "deny",
                    camera_card_copy("connectivity_agent_deny"),
                    "deny",
                    Some(RuntimeInteractionChoiceStyle::Danger),
                ),
            ],
        )
        .with_timeout_sec(CONNECTIVITY_AGENT_APPROVAL_TIMEOUT_SECS);
        let receiver = self
            .create_kernel_operation_interaction(
                InteractionSurface::named("card_action"),
                ACCESS_INTERACTION_SCOPE,
                owner,
                interaction,
            )
            .await?;
        match tokio::time::timeout(
            std::time::Duration::from_secs(CONNECTIVITY_AGENT_APPROVAL_TIMEOUT_SECS),
            receiver,
        )
        .await
        {
            Ok(Ok(resolution)) if resolution.explicit_choice() == Some("allow") => Ok(()),
            Ok(Ok(_)) => Err(refusal(
                "connectivity_change_denied",
                "Connectivity change was denied by the owner.",
            )),
            _ => {
                let _ = self
                    .timeout_runtime_interaction(ACCESS_INTERACTION_SCOPE, &id)
                    .await;
                Err(refusal(
                    "connectivity_change_denied",
                    "Connectivity change timed out without owner approval.",
                ))
            }
        }
    }

    /// Stops in-flight voice conversations and discards buffered dictation uploads started from
    /// this device's own screen when the screen locks (remote owner clients are unaffected).
    pub async fn on_device_screen_locked(&self) {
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
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            PairingAsk::Compare(code) => copy("bluetooth_pair_compare").replace("{code}", code),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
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
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            PairingAsk::TypeOnDevice(_) => vec![decline],
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            PairingAsk::Compare(_) => vec![pair, decline],
            PairingAsk::Pair => vec![pair, decline],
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

    /// The agent behind a call: a tool call names its run, and only some commands the agent too.
    /// Empty when no agent of this machine is behind it, so nobody's exception covers it.
    pub fn calling_agent(&self, caller: &KernelCommand) -> String {
        let named = caller.caller.metaagent_id.clone();
        named
            .or_else(|| {
                let run = caller.provider_run_id.as_deref()?;
                Some(self.reach_caller_for_run(run).ok()?.agent_id)
            })
            .unwrap_or_default()
    }

    /// The owner's live `/sudo` for this work is their yes to what asks, never to what is off.
    pub async fn sudo_covers_call(&self, caller: &KernelCommand, agent_id: &str) -> bool {
        if caller.is_sudo_command() || caller.is_forwarded_sudo() {
            return true;
        }
        match self.owned.agent_store.get_agent(agent_id) {
            Ok(agent) => {
                self.sudo_task_authorizes_agent(agent.session_id(), agent_id)
                    .await
            }
            Err(_) => false,
        }
    }

    async fn camera_request_for_caller(
        &self,
        services: &crate::device::DeviceServices,
        caller: &KernelCommand,
        command: CameraCommand,
    ) -> Result<DeviceResult, DaemonError> {
        let agent = caller.caller.is_agent();
        let owner = self.owned.config_projection.local_owner_user_id();

        let actor = camera_actor_label(caller);
        if let Some(action) = camera_app_action(&command).filter(|_| agent) {
            let agent_id = self.calling_agent(caller);
            // The Camera App is one way to the camera and this is the other: one switch for both.
            match self
                .agent_switch_of_app(&owner, CAMERA_APP_ID, &agent_id, action)
                .await?
            {
                (AgentSwitch::Allow, _) => {}
                (AgentSwitch::Off, group) => {
                    return Err(refusal(
                        "TURNED_OFF",
                        super::app_agent_rules_runtime::turned_off_text(&group),
                    ));
                }
                (AgentSwitch::Ask, _) => {
                    if !self.sudo_covers_call(caller, &agent_id).await {
                        self.request_camera_agent_approval(&owner, &actor, &command)
                            .await?;
                    }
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
            format!("{DEVICE_GUARD_OPERATION_PREFIX}{id}"),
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
        .with_timeout_sec(crate::local::CAMERA_CARD_WAIT.as_secs());
        let receiver = self
            .create_kernel_operation_interaction(
                InteractionSurface::named("card_action"),
                ACCESS_INTERACTION_SCOPE,
                owner,
                interaction,
            )
            .await?;
        match tokio::time::timeout(crate::local::CAMERA_CARD_WAIT, receiver).await {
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

    pub fn device_services(&self) -> &crate::device::DeviceServices {
        &self.owned.device
    }

    /// True when `caller` comes from this device's own screen (loopback/local direct transport or
    /// a persisted screen browser thumbprint).
    pub fn is_device_screen_caller(
        &self,
        caller: &crate::runtime::command::KernelCaller,
        same_computer: bool,
    ) -> bool {
        matches!(
            caller.connection_class,
            None | Some(crate::local::KernelConnectionClass::Terminal)
        ) && (same_computer
            || caller
                .public_key_thumbprint
                .as_deref()
                .is_some_and(|thumbprint| {
                    self.device_services()
                        .is_device_screen_thumbprint(thumbprint)
                }))
    }

    pub fn device_services_arc(&self) -> Arc<crate::device::DeviceServices> {
        Arc::clone(&self.owned.device)
    }
}
