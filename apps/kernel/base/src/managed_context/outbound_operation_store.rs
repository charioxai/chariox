//! MP-08/MP-11: restart-safe status and owner/target operation bindings.
use super::*;

#[path = "outbound_operation_retention.rs"]
mod retention;

impl ManagedContextOutboundOperationStore {
    pub fn get(&self, context_id: &str) -> Option<ManagedContextOutboundOperationStatus> {
        let memory = self
            .state
            .lock()
            .expect("managed-context outbound operation lock")
            .get(context_id)
            .cloned();
        memory.or_else(|| {
            if !valid_artifact_name(context_id) {
                return None;
            }
            let path = self.status_parent()?.join(format!("{context_id}.json"));
            let bytes = read_bounded_regular_file(&path, 256 * 1024).ok()?;
            let status: ManagedContextOutboundOperationStatus =
                serde_json::from_slice(&bytes).ok()?;
            (status.context_id == context_id).then_some(status)
        })
    }

    pub fn status_parent(&self) -> Option<PathBuf> {
        self.artifact_parent
            .as_deref()
            .map(|root| root.join(".operations"))
    }

    pub fn persist_status(
        &self,
        status: &ManagedContextOutboundOperationStatus,
    ) -> Result<(), DaemonError> {
        let Some(parent) = self.status_parent() else {
            return Ok(());
        };
        create_private_directory(&parent)?;
        check_operation_capacity(&parent, &format!("{}.json", status.context_id))?;
        let bytes = serde_json::to_vec(status)
            .map_err(|_| outbound_service_error("serialize transfer status", true))?;
        crate::config::write_private_file(
            &parent.join(format!("{}.json", status.context_id)),
            &bytes,
        )
        .map_err(|error| outbound_service_io_error("persist transfer status", error))
    }

    pub fn prepare_owner_ticket(
        &self,
        config: &DaemonConfig,
        runtime: &dyn crate::managed_context::ManagedContextRuntimePort,
        selection: crate::managed_context::owner_managed::OwnerManagedTransfer,
    ) -> Result<ManagedContextTransferTicket, DaemonError> {
        let candidate =
            crate::managed_context::owner_managed::prepare_ticket(config, runtime, selection)?;
        validate_ticket(config, &candidate)?;
        self.reclaim_operation_metadata(Some(candidate.context_plan.context_id()))?;
        let Some(parent) = self.status_parent() else {
            return Ok(candidate);
        };
        let _guard = self
            .artifact_lock
            .lock()
            .expect("owner operation binding lock");
        create_private_directory(&parent)?;
        let profile = config
            .cloud_relay
            .as_ref()
            .expect("validated source profile");
        let plan = candidate.context_plan.package_binding();
        let index = parent.join(format!(
            "owner-{}.json",
            plan.plan_digest.trim_start_matches("sha256:")
        ));
        if path_entry_exists(&index)? {
            let bytes = read_bounded_regular_file(&index, MAX_OUTBOUND_ARTIFACT_STATE_BYTES)?;
            let saved: PersistedOwnerTicket = serde_json::from_slice(&bytes)
                .map_err(|_| outbound_service_error("invalid owner operation binding", false))?;
            if saved.account_id != profile.account_id || saved.user_id != profile.user_id {
                return Err(crate::managed_context::owner_managed::admission_error(
                    "source context belongs to another account or user",
                ));
            }
            validate_ticket(config, &saved.ticket)?;
            let saved_plan = saved.ticket.context_plan.package_binding();
            let saved_status = self.get(&saved_plan.context_id);
            let settled = saved_status.as_ref().is_some_and(|status| {
                status.phase == ManagedContextOutboundOperationPhase::Completed
                    || (status.phase == ManagedContextOutboundOperationPhase::Failed
                        && !status.retryable)
            });
            if saved_plan.plan_digest != plan.plan_digest
                || (saved.ticket.target != candidate.target && !settled)
            {
                return Err(outbound_service_error(
                    "owner operation destination changed",
                    false,
                ));
            }
            // Reuse a recoverable operation, or an unconsumed binding whose
            // start was refused before status admission (e.g. busy slots).
            if saved_status.map_or(saved.consumption_attempted == Some(false), |status| {
                status.phase != ManagedContextOutboundOperationPhase::Completed
                    && (status.phase != ManagedContextOutboundOperationPhase::Failed
                        || status.retryable)
            }) {
                return Ok(saved.ticket);
            }
            // A settled attempt does not authorize the next Copy. Persist a
            // fresh context for the currently selected peer, retaining the old
            // per-context binding and requiring fresh Cloud admission.
        }
        check_operation_capacity(&parent, &format!("{}-owner.json", plan.context_id))?;
        let saved = PersistedOwnerTicket {
            account_id: profile.account_id.clone(),
            user_id: profile.user_id.clone(),
            ticket: candidate.clone(),
            consumption_attempted: Some(false),
        };
        let bytes = serde_json::to_vec(&saved)
            .map_err(|_| outbound_service_error("serialize owner ticket binding", false))?;
        crate::config::write_private_file(&index, &bytes)
            .map_err(|error| outbound_service_io_error("persist owner ticket binding", error))?;
        crate::config::write_private_file(
            &parent.join(format!("{}-owner.json", plan.context_id)),
            &bytes,
        )
        .map_err(|error| outbound_service_io_error("persist owner context binding", error))?;
        Ok(candidate)
    }

    fn read_owner_authorization_binding(
        &self,
        config: &DaemonConfig,
        ticket: &ManagedContextTransferTicket,
    ) -> Result<Option<PersistedOwnerTicket>, DaemonError> {
        let Some(parent) = self.status_parent() else {
            return Ok(None);
        };
        let context_id = ticket.context_plan.context_id();
        if !valid_artifact_name(context_id) {
            return Err(outbound_service_error("invalid context ID", false));
        }
        let path = parent.join(format!("{context_id}-owner.json"));
        if !path_entry_exists(&path)? {
            return Ok(None);
        }
        let bytes = read_bounded_regular_file(&path, MAX_OUTBOUND_ARTIFACT_STATE_BYTES)?;
        let saved: PersistedOwnerTicket = serde_json::from_slice(&bytes)
            .map_err(|_| outbound_service_error("invalid owner authorization binding", false))?;
        let profile = config
            .cloud_relay
            .as_ref()
            .ok_or_else(|| outbound_service_error("source Cloud owner is unavailable", false))?;
        if saved.account_id != profile.account_id || saved.user_id != profile.user_id {
            return Err(crate::managed_context::owner_managed::admission_error(
                "source context belongs to another account or user",
            ));
        }
        if saved.ticket != *ticket {
            return Err(outbound_service_error(
                "owner authorization binding changed",
                false,
            ));
        }
        validate_ticket(config, &saved.ticket)?;
        Ok(Some(saved))
    }

    pub fn owner_ticket_may_issue(
        &self,
        config: &DaemonConfig,
        ticket: &ManagedContextTransferTicket,
    ) -> Result<bool, DaemonError> {
        let attempted = self
            .read_owner_authorization_binding(config, ticket)?
            .and_then(|saved| saved.consumption_attempted);
        // A Preparing/Failed status alone says nothing about consumption. New
        // bindings explicitly record false; resumed legacy bindings stay conservative.
        Ok(match attempted {
            Some(attempted) => !attempted,
            None => self.get(ticket.context_plan.context_id()).is_none(),
        })
    }

    pub fn record_owner_ticket_consumption_attempt(
        &self,
        config: &DaemonConfig,
        ticket: &ManagedContextTransferTicket,
    ) -> Result<(), DaemonError> {
        self.reclaim_operation_metadata(Some(ticket.context_plan.context_id()))?;
        let Some(parent) = self.status_parent() else {
            return Ok(());
        };
        let _guard = self
            .artifact_lock
            .lock()
            .expect("owner authorization binding lock");
        let mut saved = match self.read_owner_authorization_binding(config, ticket)? {
            Some(saved) => saved,
            None => {
                let profile = config.cloud_relay.as_ref().ok_or_else(|| {
                    outbound_service_error("source Cloud owner is unavailable", false)
                })?;
                PersistedOwnerTicket {
                    account_id: profile.account_id.clone(),
                    user_id: profile.user_id.clone(),
                    ticket: ticket.clone(),
                    consumption_attempted: Some(false),
                }
            }
        };
        if saved.consumption_attempted == Some(true) {
            return Ok(());
        }
        saved.consumption_attempted = Some(true);
        create_private_directory(&parent)?;
        let name = format!("{}-owner.json", ticket.context_plan.context_id());
        check_operation_capacity(&parent, &name)?;
        let bytes = serde_json::to_vec(&saved)
            .map_err(|_| outbound_service_error("serialize owner authorization binding", false))?;
        // Persist before sending consume, including cases where its reply is lost.
        crate::config::write_private_file(&parent.join(name), &bytes)
            .map_err(|error| outbound_service_io_error("persist owner consumption attempt", error))
    }

    pub fn authorize_status_owner(
        &self,
        config: &DaemonConfig,
        context_id: &str,
    ) -> Result<(), DaemonError> {
        if !valid_artifact_name(context_id) {
            return Err(outbound_service_error("invalid context ID", false));
        }
        let Some(parent) = self.status_parent() else {
            return Ok(());
        };
        let path = parent.join(format!("{context_id}-owner.json"));
        if !path_entry_exists(&path)? {
            return Ok(());
        }
        let bytes = read_bounded_regular_file(&path, MAX_OUTBOUND_ARTIFACT_STATE_BYTES)?;
        let saved: PersistedOwnerTicket = serde_json::from_slice(&bytes)
            .map_err(|_| outbound_service_error("invalid owner status binding", false))?;
        let profile = config
            .cloud_relay
            .as_ref()
            .ok_or_else(|| outbound_service_error("source Cloud owner is unavailable", false))?;
        if saved.account_id != profile.account_id || saved.user_id != profile.user_id {
            return Err(crate::managed_context::owner_managed::admission_error(
                "source context belongs to another account or user",
            ));
        }
        validate_ticket(config, &saved.ticket)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PersistedOwnerTicket {
    pub account_id: String,
    pub user_id: String,
    pub ticket: ManagedContextTransferTicket,
    // Kernel-private checkpoint; absent in legacy records means unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumption_attempted: Option<bool>,
}

// MP-08/MP-11: durable metadata is bounded separately from archive retention.
fn check_operation_capacity(parent: &Path, name: &str) -> Result<(), DaemonError> {
    if path_entry_exists(&parent.join(name))? {
        return Ok(());
    }
    let count = fs::read_dir(parent)
        .map_err(|error| outbound_service_io_error("count transfer operations", error))?
        .take(MAX_OUTBOUND_OPERATIONS * 3)
        .count();
    if count >= MAX_OUTBOUND_OPERATIONS * 3 - 2 {
        return Err(outbound_service_error(
            "durable transfer operation capacity reached",
            false,
        ));
    }
    Ok(())
}

