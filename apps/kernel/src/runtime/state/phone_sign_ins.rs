//! The person signs in their other devices with this phone (row 1926). Only the person at this
//! device's own screen may ask; approving and taking the permission also need the PIN, which is
//! checked here before anything is asked of the connected service.
use super::device_runtime::refusal;
use super::KernelRuntimeState;
use crate::config::PersistedCloudRelayProfile;
use crate::error::DaemonError;
use crate::local::{DeviceResult, SignInsCommand, SignInsResult};
use crate::runtime::cloud_api_client::{
    decide_phone_code, read_phone_signing_in, set_phone_permission, show_phone_code,
    sign_out_at_the_phone,
};
use crate::runtime::command::KernelCommand;

impl KernelRuntimeState {
    pub(super) async fn sign_ins_request(
        &self,
        services: &crate::device::DeviceServices,
        caller: &KernelCommand,
        from_device_screen: bool,
        command: SignInsCommand,
    ) -> Result<DeviceResult, DaemonError> {
        // A machine without a screen of its own is no phone, whoever asks at its terminal.
        if !from_device_screen || !services.has_own_screen() || caller.caller.is_agent() {
            return Err(refusal(
                "sign_ins_refused",
                "Other devices are signed in on this phone's own screen only.",
            ));
        }
        let profile = self.profile_for_sign_ins().await?;
        let changes = !matches!(
            command,
            SignInsCommand::Status {} | SignInsCommand::ShowCode { .. }
        );
        let asked = profile.clone();
        let sign_ins = match command {
            SignInsCommand::Status {} => {
                let (permission, devices) = read_phone_signing_in(asked).await?;
                SignInsResult::State {
                    permission,
                    pin_configured: services.is_pin_configured(),
                    devices,
                }
            }
            SignInsCommand::ShowCode { code } => SignInsResult::Waiting {
                waiting: show_phone_code(asked, &code).await?,
            },
            SignInsCommand::Approve { code, pin } => {
                services.confirm_pin(pin).await?;
                SignInsResult::Approved {
                    device: decide_phone_code(asked, &code, true).await?,
                }
            }
            SignInsCommand::Refuse { code } => SignInsResult::Refused {
                device: decide_phone_code(asked, &code, false).await?,
            },
            SignInsCommand::Allow { pin } => {
                services.confirm_pin(pin).await?;
                set_phone_permission(asked, true).await?;
                SignInsResult::Done {}
            }
            SignInsCommand::Disallow {} => {
                set_phone_permission(asked, false).await?;
                SignInsResult::Done {}
            }
            SignInsCommand::SignOut { id } => {
                sign_out_at_the_phone(asked, &id).await?;
                SignInsResult::Done {}
            }
        };
        if changes {
            // This phone's own Inbox does not wait for the next check-in.
            self.phone_sign_in_notices_changed(&profile);
        }
        Ok(DeviceResult::SignIns { sign_ins })
    }

    async fn profile_for_sign_ins(&self) -> Result<PersistedCloudRelayProfile, DaemonError> {
        let config = self.config_snapshot().await;
        crate::runtime::cloud_relay_control::active_cloud_profile(&config)
            .filter(|profile| profile.kernel_credential.is_some())
            .cloned()
            .ok_or_else(|| {
                refusal(
                    "sign_ins_not_linked",
                    "This phone is not linked to your account. Link it in Settings, Machines.",
                )
            })
    }
}
