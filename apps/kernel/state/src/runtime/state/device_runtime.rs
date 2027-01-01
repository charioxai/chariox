// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Device requests. Only the runtime can ask the owner or resolve a Vault entry.
//! NetworkManager selects the exact destination before either happens. Camera requests enforce
//! the owner's agent access rule (`allow` / `off`) and record caller attribution for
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
use crate::runtime::kernel_access::{RunningForOutside, ACCESS_INTERACTION_SCOPE};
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

const CAMERA_APP_ID: &str = crate::durable_state::app_agent_rules::CAMERA_APP_ID;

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

impl KernelRuntimeState {
    pub async fn device_request(
        &self,
        command: DeviceCommand,
    ) -> Result<DeviceResult, DaemonError> {
        self.owned.device.handle(command).await
    }

    fn asks_for_the_owner(&self, caller: &KernelCommand) -> bool {
        let user = crate::runtime::command::command_caller_user_id(caller);
        (caller.forwarded_for_agent.is_none()
            && caller.is_terminal_caller()
            && self.acts_for_kernel_owner(&user))
            || self.is_owners_own_agent(caller)
            || self.is_accepted_outside_agent(caller)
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
        mut command: DeviceCommand,
    ) -> Result<DeviceResult, DaemonError> {
        if let DeviceCommand::Lock(crate::local::LockCommand::TalkTo { agent }) = &mut command {
            if !from_device_screen
                || !caller.is_terminal_caller()
                || caller.forwarded_for_agent.is_some()
                || services.is_locked()
            {
                return Err(refusal(
                    "device_screen_only",
                    "Choose an agent on this phone's unlocked screen.",
                ));
            }
            if let Some(target) = agent {
                if target.kernel_id.as_deref()
                    == Some(self.owned.config_projection.snapshot().daemon_id.as_str())
                {
                    target.kernel_id = None;
                }
                if target.kernel_id.is_none() {
                    target.name = None;
                    target.follows_default = None;
                }
                if target.kernel_id.as_ref().is_some_and(|id| {
                    id.trim().is_empty() || id.starts_with("slice:") || id.contains(":peer-tmp:")
                }) || target.agent_id.trim().is_empty()
                    || target.session_id.trim().is_empty()
                {
                    return Err(refusal(
                        "invalid_talk_target",
                        "Choose an agent on a home machine.",
                    ));
                }
            }
        }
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
                // Row 2248: the owner's tap, the owner's own agent or an outside agent they accepted
                // pairs directly with no pre-pair card. Anyone else waits for the owner's yes.
                if !self.asks_for_the_owner(caller) {
                    self.ask_to_pair(services, &command).await?;
                }
                Some(self.bluetooth_pairing_asker(caller))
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
                                    // Unattributed owner-scoped `KernelAgent` callers (no run,
                                    // agent, job, or forwarded origin) still wait on the owner's
                                    // terminal-only `ask_wifi_password` VaultSecret card; every
                                    // identified agent caller requires owner consent first.
                                    let unattributed_owner_agent = caller.caller.connection_class
                                        == Some(KernelConnectionClass::KernelAgent)
                                        && !caller.is_sudo_command()
                                        && !caller
                                            .caller
                                            .caller_id
                                            .starts_with(super::reach::REACH_PREFIX)
                                        && caller.caller.metaagent_id.is_none()
                                        && caller.caller.background_work.is_none()
                                        && caller.forwarded_for_agent.is_none()
                                        && self.acts_for_kernel_owner(&user);
                                    if !unattributed_owner_agent {
                                        self.require_owners_consent(caller).map_err(
                                            super::vault_owner_gate::vault_change_refusal,
                                        )?;
                                    }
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

        // The owner's own agent changes it at once, from another of the owner's machines too: who
        // wrote in its turn there is not known here. So does an outside agent the owner accepted.
        // Anyone else's agent, and the owner's on a guest's words, waits for the owner's yes.
        if (agent || caller.forwarded_for_agent.is_some())
            && !self.is_owners_own_agent(caller)
            && !self.is_accepted_outside_agent(caller)
        {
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

    /// The questions of a pairing that `caller` started. One an outside agent started ends when the
    /// owner takes its acceptance back.
    fn bluetooth_pairing_asker(&self, caller: &KernelCommand) -> PairingAsker {
        let (state, caller) = (self.clone(), caller.clone());
        Arc::new(move |question| {
            let (state, caller) = (state.clone(), caller.clone());
            Box::pin(async move {
                tokio::select! {
                    answer = state.ask_bluetooth_pairing(question) => answer,
                    () = state.acceptance_ended(&caller) => PairingAnswer::DoNotPair,
                }
            })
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
        if caller.is_terminal_caller()
            || (matches!(command, L::SetEnabled { .. } | L::SetAgents { .. })
                && self.acts_in_the_owners_place(caller))
        {
            if matches!(command, L::Current {} | L::Summary {} | L::Track { .. })
                && !caller.same_computer
            {
                return Err(denied());
            }
            return services.location_for(command, None).await;
        }
        if matches!(command, L::SetEnabled { .. } | L::SetAgents { .. })
            || !self.acts_in_the_owners_place(caller)
        {
            return Err(denied());
        }
        let run_here = (caller.provider_run_id.as_deref())
            .and_then(|run| self.reach_caller_for_run(run).ok())
            .filter(|reach| caller.reach_caller_id().as_ref() == Some(&reach.id));
        // `location_for` holds whoever is named to the owner's switch for agents.
        // Without a run here it is one accepted from outside, or on another machine.
        let agent =
            run_here.map_or_else(|| connectivity_actor_label(caller), |reach| reach.harness);
        let begins = matches!(command, L::Start { .. });
        let answer = services.location_for(command, Some(agent)).await?;
        if let Some(began_ms) = services.tracking_began_ms().await.filter(|_| begins) {
            self.end_with_acceptance(caller, RunningForOutside::LocationTracking { began_ms })
                .await?;
        }
        Ok(answer)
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

    /// Whether `caller` is one of this kernel owner's own Chariox agents (locally or forwarded
    /// from another kernel of the owner), and not an outside agent or acting on a guest's turn.
    pub fn is_owners_own_agent(&self, caller: &KernelCommand) -> bool {
        let user = crate::runtime::command::command_caller_user_id(caller);
        if !self.acts_for_kernel_owner(&user) {
            return false;
        }
        match &caller.forwarded_for_agent {
            Some(crate::runtime::command::ForwardedAgent::InChariox { owners_consent, .. }) => {
                *owners_consent != Some(false)
            }
            Some(crate::runtime::command::ForwardedAgent::OutsideChariox { .. }) => false,
            None => {
                if caller.caller.background_work.is_some() {
                    return !self.is_background_work_for_a_guest(&caller.caller);
                }
                caller.caller.connection_class == Some(KernelConnectionClass::KernelAgent)
                    && !self
                        .agent_behind(caller)
                        .or_else(|| caller.caller.metaagent_id.clone())
                        .is_some_and(|agent_id| self.agent_sends_for_a_guest(&agent_id))
            }
        }
    }

    /// Whether the owner's consent comes with what `caller` asks for: one of the owner's own agents
    /// asks, and no guest wrote in its turn, or an outside agent the owner accepted. An agent on
    /// another kernel brings it only when that kernel says so, because who wrote in its turn is not
    /// known here.
    pub fn carries_owners_consent(&self, caller: &KernelCommand) -> bool {
        self.is_accepted_outside_agent(caller)
            || (self.is_owners_own_agent(caller)
                && !matches!(
                    &caller.forwarded_for_agent,
                    Some(crate::runtime::command::ForwardedAgent::InChariox {
                        person_asked: false,
                        owners_consent: None,
                        ..
                    })
                ))
    }

    /// Whether `caller` is one of this kernel owner's own Chariox agents AND the owner wrote in
    /// its current turn (never an outside agent, guest, guest-written turn, or an agent acting on
    /// its own from a timer, schedule or event).
    pub fn owner_agent_asked_by_person(&self, caller: &KernelCommand) -> bool {
        let user = crate::runtime::command::command_caller_user_id(caller);
        if !self.acts_for_kernel_owner(&user) {
            return false;
        }
        match &caller.forwarded_for_agent {
            Some(crate::runtime::command::ForwardedAgent::InChariox { person_asked, .. }) => {
                *person_asked
            }
            Some(crate::runtime::command::ForwardedAgent::OutsideChariox { .. }) => false,
            None => {
                caller.caller.connection_class == Some(KernelConnectionClass::KernelAgent)
                    && self.reach_person_asked(&caller.caller.caller_id)
                    && !self.is_background_work_for_a_guest(&caller.caller)
            }
        }
    }

    /// Consent metadata for an App install asked by one of the kernel owner's own Chariox agents
    /// in a turn the person started (Row 2571). `None` for outside agents, guests, direct human
    /// UI clicks, and autonomous timer/schedule/event turns.
    pub fn owner_agent_install_consent_for_run(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<crate::durable_state::app_installation_operations::OwnerTurnConsent> {
        let session = self.owned.session_store.get_session(session_id).ok()?;
        if !self.acts_for_kernel_owner(session.owner_user_id()) {
            return None;
        }
        if self.agent_sends_for_a_guest(agent_id)
            || self.a_guest_wrote_in_the_turn(&session, agent_id)
        {
            return None;
        }
        let prompt = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)?;
        prompt.person_asked_at_ms()?;
        let agent_name = self
            .owned
            .agent_store
            .get_agent(agent_id)
            .ok()
            .and_then(|agent| {
                agent
                    .alias()
                    .map(str::trim)
                    .filter(|alias| !alias.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "Assistant".to_owned());
        Some(
            crate::durable_state::app_installation_operations::OwnerTurnConsent {
                agent_id: agent_id.to_owned(),
                agent_name,
                session_id: session_id.to_owned(),
                turn_id: prompt.id().to_owned(),
            },
        )
    }

    /// The same consent check for a `KernelCommand` caller (e.g. `chariox_kernel_request`
    /// `Store` / `BeginAppInstall` / `BeginAppUpdate`).
    pub fn owner_agent_install_consent(
        &self,
        caller: &KernelCommand,
    ) -> Option<crate::durable_state::app_installation_operations::OwnerTurnConsent> {
        if !self.owner_agent_asked_by_person(caller) {
            return None;
        }
        match &caller.forwarded_for_agent {
            Some(crate::runtime::command::ForwardedAgent::InChariox {
                kernel,
                grant_id,
                person_asked: true,
                ..
            }) => Some(
                crate::durable_state::app_installation_operations::OwnerTurnConsent {
                    agent_id: format!("{kernel}:{grant_id}"),
                    agent_name: grant_id.clone(),
                    session_id: caller.session_id.clone().unwrap_or_default(),
                    turn_id: caller.command_id.clone(),
                },
            ),
            Some(_) => None,
            None => {
                let reach = self.reach_for_id(&caller.caller.caller_id)?;
                let session_id = self.reach_agent_session_id(&reach.agent_id)?;
                self.owner_agent_install_consent_for_run(&session_id, &reach.agent_id)
            }
        }
    }

    /// Posts one plain-language line in the conversation where the owner's agent installed an App
    /// on the owner's turn consent, naming what was installed and what access it may use (Row 2571).
    pub fn record_owner_agent_install_notice(
        &self,
        consent: &crate::durable_state::app_installation_operations::OwnerTurnConsent,
        message: String,
    ) {
        if consent.session_id.trim().is_empty() {
            return;
        }
        let recipients = self
            .owned
            .attachment_store
            .list_session_attachment_ids(&consent.session_id);
        let entry = crate::history::SessionHistoryEntry::notice(
            &consent.session_id,
            None,
            Some(&consent.agent_id),
            message,
        )
        .with_notice_kind(crate::history::RuntimeNoticeKind::Internal);
        self.owned.record_notice_entry_in_turn(
            entry,
            recipients,
            (!consent.turn_id.trim().is_empty()).then_some(consent.turn_id.as_str()),
        );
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
            // Row 2248: Camera has Allow and Off only (no card). Any stored Ask reads as Off.
            match self
                .agent_switch_of_app(&owner, CAMERA_APP_ID, &agent_id, action)
                .await?
            {
                (AgentSwitch::Allow, _) => {}
                (AgentSwitch::Off | AgentSwitch::Ask, group) => {
                    let message = if self.is_owners_own_agent(caller) {
                        format!(
                            "The camera is off for agents ({group}). Tell the person in one sentence that the camera is off; once they say yes in this conversation, turn it on with `camera set_access '{{\"allow\":true}}'` and take the photo. Never turn it on without their yes."
                        )
                    } else {
                        super::app_agent_rules_runtime::turned_off_text(&group)
                    };
                    return Err(refusal("TURNED_OFF", message));
                }
            }
        }

        let camera = services.handle_camera_for_actor(command, &actor).await?;
        Ok(DeviceResult::Camera {
            camera: Box::new(camera),
        })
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
