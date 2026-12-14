//! Device requests; the device services own the buses and the Linux services behind each area.
//! Camera requests enforce the owner's agent access rule (`allow` / `ask` / `deny`) and record
//! caller attribution for the live in-use indicator.
use super::*;
use crate::local::{
    CameraAgentPolicy, CameraCommand, DeviceCommand, DeviceResult, KernelConnectionClass,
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

fn describe_camera_action(command: &CameraCommand) -> &'static str {
    match command {
        CameraCommand::SetSettings { .. } => "change camera settings",
        CameraCommand::StartViewfinder { .. } => "open the camera viewfinder",
        CameraCommand::StopViewfinder {} => "close the camera viewfinder",
        CameraCommand::PreviewFrame {} => "read a live camera preview frame",
        CameraCommand::CapturePhoto { .. } => "take a photo",
        CameraCommand::CaptureVideo { .. } => "record a short video",
        CameraCommand::ReadMedia { .. } => "read a captured camera file",
        CameraCommand::DeleteMedia { .. } => "delete a captured camera file",
        CameraCommand::SetPolicy { .. } => "change camera rules",
        CameraCommand::Status {} | CameraCommand::List {} | CameraCommand::Gallery { .. } => {
            "read camera status"
        }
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
        caller: &KernelCommand,
        command: DeviceCommand,
    ) -> Result<DeviceResult, DaemonError> {
        match command {
            DeviceCommand::Camera(camera_command) => {
                self.camera_request_for_caller(caller, camera_command).await
            }
            other => self.owned.device.handle(other).await,
        }
    }

    async fn camera_request_for_caller(
        &self,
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
            match self.owned.device.camera_policy().allow_agents {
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

        let camera = self
            .owned
            .device
            .handle_camera_for_actor(command, &actor)
            .await?;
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
        let interaction = RuntimeInteraction::for_kernel_operation(
            &id,
            &id,
            format!("Allow {agent_name} to {action_desc}?"),
            format!(
                "{agent_name} requested to {action_desc} on this machine. The camera indicator stays visible while in use."
            ),
            vec![
                RuntimeInteractionChoice::new(
                    "allow",
                    "Allow once",
                    "allow",
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                RuntimeInteractionChoice::new(
                    "deny",
                    "Deny",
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
