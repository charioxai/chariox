// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

mod reader;

use super::{refused, EventClaimSet, KernelRuntimeState};
use crate::durable_state::workflow_notifications::NotificationOperation;
use crate::session::{unix_epoch_ms, DEFAULT_LOCAL_USER_ID};
use chariox_event_protocol::{event_interest_key, AegsSubscriptionClaim, EventDeliveryEnvelope};
use serde_json::json;
use sha2::{Digest, Sha256};

const GENERATOR: &str = "dev.chariox.upstream-watch";
const SCOPE: &str = "public-upstreams";
pub(super) const EVENTS: [&str; 3] = ["updates.hour", "advisory.published", "advisory.updated"];
const VERSION: u32 = 2;

impl KernelRuntimeState {
    // Pre-enrollment projects can still belong to "local". Neither identity
    // nor the number of local projects or recipients goes into a claim.
    fn feed_owners(&self) -> Result<Vec<String>, String> {
        let owner = self.kernel_owner_user_id();
        let mut owners = vec![owner];
        if owners[0] != DEFAULT_LOCAL_USER_ID {
            owners.push(DEFAULT_LOCAL_USER_ID.to_owned());
        }
        let mut active = Vec::new();
        for user in owners {
            if !self
                .owned
                .followed_software_projects(&user)
                .map_err(|e| e.to_string())?
                .is_empty()
            {
                active.push(user);
            }
        }
        Ok(active)
    }

    pub(super) fn feed_connection(&self) -> Result<Option<(String, String)>, String> {
        let connection = self
            .event_connection_registry()
            .ready_public_connection(DEFAULT_LOCAL_USER_ID, GENERATOR)
            .map_err(|e| e.to_string())?;
        if connection.is_none() || self.feed_owners()?.is_empty() {
            return Ok(None);
        }
        Ok(connection)
    }

    pub(super) fn feed_claims(
        &self,
        kernel: &str,
        environment: &str,
    ) -> Result<Vec<(EventClaimSet, AegsSubscriptionClaim)>, String> {
        let Some((owner_id, connection_id)) = self.feed_connection()? else {
            return Ok(vec![]);
        };
        let mut claims = Vec::new();
        for event in EVENTS {
            let filter = json!({});
            let interest = event_interest_key(GENERATOR, event, VERSION, SCOPE, &filter)
                .map_err(|e| e.to_string())?;
            // The delivery envelope names only a binding. Tie it to the full
            // generator interest, the record owner and this particular machine.
            let identity = (&interest, &connection_id, &owner_id, kernel, environment);
            let digest = Sha256::digest(serde_json::to_vec(&identity).map_err(|e| e.to_string())?);
            claims.push((
                EventClaimSet {
                    generator_id: GENERATOR.into(),
                    owner_id: owner_id.clone(),
                },
                AegsSubscriptionClaim {
                    binding_id: format!("feed-route-{digest:x}"),
                    generator_id: GENERATOR.into(),
                    connection_id: connection_id.clone(),
                    connection_scope: SCOPE.into(),
                    event_interest_key: interest,
                    event_type: event.into(),
                    event_type_version: VERSION,
                    filter,
                    revision: 1,
                    active: true,
                },
            ));
        }
        Ok(claims)
    }

    pub(super) fn accept_feed_delivery(
        &self,
        delivery: EventDeliveryEnvelope,
        kernel: &str,
        environment: &str,
    ) -> Result<(), String> {
        delivery.validate(unix_epoch_ms())?;
        if !self
            .feed_claims(kernel, environment)?
            .iter()
            .any(|(_, claim)| {
                claim.binding_id == delivery.binding_id
                    && claim.event_type == delivery.event_type
                    && claim.event_type_version == delivery.event_type_version
            })
        {
            return refused(&delivery, "no matching active software updates route");
        }
        let Some(data) = delivery.data.as_ref() else {
            return refused(&delivery, "missing software update");
        };
        if delivery.event_type == "updates.hour" {
            let Some(hour) = data["hour"].as_u64() else {
                return refused(&delivery, "invalid software updates hour");
            };
            if hour > unix_epoch_ms() / 3_600_000
                || delivery.occurrence_id != format!("hour:{hour}")
                || data["count"].as_u64().is_none()
                || !data["sha256"]
                    .as_str()
                    .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return refused(&delivery, "invalid software updates file notice");
            }
            // A notice schedules catch-up. Only the reader can advance the
            // completed cursor after matching all the intervening files.
            self.owned
                .durable_state_store
                .notify(NotificationOperation::AnnounceSoftwareHour {
                    owner: self.kernel_owner_user_id(),
                    hour,
                })
                .map_err(|e| e.to_string())?;
            return Ok(());
        }
        if data["kind"] != "advisory"
            || !data["affected"].is_array()
            || !data["id"].as_str().is_some_and(
                crate::durable_state::workflow_notifications::software_updates::advisory_id,
            )
            || !data["modified"].is_string()
        {
            return refused(&delivery, "invalid software security warning");
        }
        for owner in self.feed_owners()? {
            self.owned
                .apply_software_updates(&owner, std::slice::from_ref(data))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

impl KernelRuntimeState {
    /// Start only the public, no-sign-in connection. The normal connection
    /// worker observes it, persists the owner and reconciles across restarts.
    pub async fn ensure_software_updates_connection(&self) -> Result<(), String> {
        use crate::local::{
            InstallEventConnectionRequest, LocalDaemonRequest, LocalDaemonResponse,
        };
        use crate::runtime::event_catalog_control::{
            event_generator_detail, execute_event_catalog_request_with_client,
            AegsManagementHttpClient,
        };

        if let Some(connection) = self.feed_connection()? {
            return self.refresh_software_archive(connection).await;
        }
        let registry = self.event_connection_registry();
        // Never replace a revoked or expired record by silently creating another.
        if !registry
            .list(DEFAULT_LOCAL_USER_ID, Some(GENERATOR))
            .map_err(|e| e.to_string())?
            .is_empty()
            || self.feed_owners()?.is_empty()
        {
            return Ok(());
        }
        let projection = &self.owned.config_projection;
        let detail = event_generator_detail(projection, GENERATOR, None)
            .await
            .map_err(|e| e.to_string())?;
        if detail.summary.generator_id != GENERATOR
            || detail.summary.publisher.id != "dev.chariox"
            || detail.authorization["kind"] != "none"
            || !EVENTS.iter().all(|name| {
                detail.events.iter().any(|e| {
                    e.event_type == *name && e.version == VERSION && e.required_scopes.is_empty()
                })
            })
        {
            return Err(
                "The Software updates catalog does not offer the required public events".into(),
            );
        }
        if registry
            .reconcilable_authorizations()
            .map_err(|e| e.to_string())?
            .iter()
            .any(|(user, auth)| user == DEFAULT_LOCAL_USER_ID && auth.generator_id == GENERATOR)
            || !registry
                .list(DEFAULT_LOCAL_USER_ID, Some(GENERATOR))
                .map_err(|e| e.to_string())?
                .is_empty()
            || self.feed_owners()?.is_empty()
        {
            return Ok(());
        }
        let request = LocalDaemonRequest::InstallEventConnection(InstallEventConnectionRequest {
            generator_id: GENERATOR.into(),
            return_url: None,
        });
        let result = execute_event_catalog_request_with_client(
            self,
            projection,
            &AegsManagementHttpClient::default(),
            DEFAULT_LOCAL_USER_ID,
            request,
        )
        .await
        .map_err(|e| e.to_string())?;
        match result {
            LocalDaemonResponse::EventConnectionAuthorizationStarted { authorization }
                if authorization.generator_id == GENERATOR && authorization.status == "ready" =>
            {
                Ok(())
            }
            _ => Err("The public Software updates connection was not ready".into()),
        }
    }
}
