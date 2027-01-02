// SPDX-License-Identifier: AGPL-3.0-only

use super::CommandRouter;
use crate::error::DaemonError;
use crate::runtime::cloud_api_client::{
    post_cloud_json_with_timeout, CLOUD_PRESENCE_REQUEST_TIMEOUT,
};
use crate::runtime::cloud_relay_connection_executor::{
    ensure_cloud_relay_connection as ensure_cloud_relay_connection_with_executor,
    ensure_cloud_relay_connection_replacing as ensure_cloud_relay_connection_replacing_with_executor,
};
use crate::runtime::cloud_relay_control::{
    cloud_kernel_presence_body, cloud_kernel_removal_error, cloud_relay_token_refresh_due,
};
use crate::runtime::cloud_relay_profile_store::record_cloud_kernel_removal;

impl CommandRouter {
    pub(crate) fn relay_config_snapshot(&self) -> crate::config::DaemonConfig {
        self.config_projection.snapshot()
    }

    pub(crate) fn config_change_sequence(&self) -> u64 {
        self.config_projection.change_sequence()
    }

    pub(crate) async fn wait_for_config_change_after(&self, sequence: u64) {
        self.config_projection.wait_for_change_after(sequence).await
    }

    pub(crate) fn remote_machines_change_sequence(&self) -> u64 {
        self.remote_relay_inventory_projection.change_sequence()
    }

    pub(crate) async fn wait_for_remote_machines_change_after(&self, sequence: u64) {
        self.remote_relay_inventory_projection
            .wait_for_change_after(sequence)
            .await
    }

    /// See `DaemonConfigProjectionStore::observe_updates`.
    pub(crate) fn observe_relay_config_updates(
        &self,
        observer: impl Fn(&crate::config::DaemonConfig) + Send + Sync + 'static,
    ) {
        self.config_projection.observe_updates(observer);
    }

    pub(crate) fn cloud_relay_token_refresh_due(&self) -> bool {
        let config = self.config_projection.snapshot();
        cloud_relay_token_refresh_due(&config, crate::session::unix_epoch_ms())
    }

    pub(crate) async fn ensure_cloud_relay_connection(&self) -> Result<(), DaemonError> {
        ensure_cloud_relay_connection_with_executor(&self.runtime_state, &self.config_projection)
            .await
    }

    pub(crate) async fn ensure_cloud_relay_connection_replacing(
        &self,
        refused_token: Option<&str>,
    ) -> Result<(), DaemonError> {
        ensure_cloud_relay_connection_replacing_with_executor(
            &self.runtime_state,
            &self.config_projection,
            refused_token,
        )
        .await
    }

    pub(crate) async fn publish_cloud_kernel_presence(
        &self,
        online: bool,
        route: Option<&crate::runtime::cloud_relay_control::DirectScreenRoute>,
        registration: Option<&chariox_relay::protocol::DaemonRegistration>,
    ) -> Result<(), DaemonError> {
        let config = self.config_projection.snapshot();
        let Some(profile) = config.cloud_relay.as_ref() else {
            return Ok(());
        };
        let Some(mut body) = cloud_kernel_presence_body(&config, profile, online, registration)
        else {
            return Ok(());
        };
        if let Some(route) = route.filter(|_| online) {
            body["metadata"]["direct_signal_url"] = route.url.as_str().into();
            body["metadata"]["direct_signal_network"] = route.network.as_str().into();
        }
        if self.runtime_state.device_services().has_own_screen() {
            // Settings in a browser then offers that this phone may sign in other devices.
            body["metadata"]["signs_in_devices"] = true.into();
        }
        if !online {
            let relay = self.relay_state.read().await;
            let url = config.relay_url.as_deref();
            if let Some(refusal) = relay.registration_refusal(url) {
                body["metadata"]["last_relay_refusal"] =
                    serde_json::to_value(refusal).expect("relay registration refusal serializes");
            }
            if relay.reply_queue_closed(url) {
                body["metadata"]["relay_disconnect"] = serde_json::json!("reply_queue_full");
            }
        }
        let result = post_cloud_json_with_timeout::<serde_json::Value>(
            profile.api_url.clone(),
            "/kernels/presence",
            body,
            CLOUD_PRESENCE_REQUEST_TIMEOUT,
        )
        .await;
        match result {
            Ok(answer) => {
                if online && profile.kernel_credential.is_some() {
                    let mark = answer["phoneSignInNotices"].as_str().map(str::to_owned);
                    self.runtime_state
                        .phone_sign_in_notices_marked(profile, mark);
                }
                Ok(())
            }
            Err(DaemonError::LocalTransport { message, .. })
                if message.contains("superseded by a newer periodic Cloud request") =>
            {
                Ok(())
            }
            Err(error) => {
                if let Some(removal) =
                    record_cloud_kernel_removal(&self.runtime_state, profile, &error).await?
                {
                    return Err(cloud_kernel_removal_error(
                        "publish Cloud kernel presence",
                        removal,
                    ));
                }
                Err(error)
            }
        }
    }
}
