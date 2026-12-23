use super::{
    normalized_optional,
    persisted_daemon::{
        load_persisted_daemon_config, normalized_terminal_type, update_persisted_daemon_config,
        update_persisted_daemon_config_then, upsert_client_pairing, upsert_machine_registration,
    },
    validate_non_empty, DaemonConfig, PersistedClientPairing, PersistedMachineRegistration,
};
use crate::error::DaemonError;

impl DaemonConfig {
    pub fn machine_registry_entries() -> Vec<PersistedMachineRegistration> {
        load_persisted_daemon_config().machines
    }

    pub fn client_pairing_entries() -> Vec<PersistedClientPairing> {
        load_persisted_daemon_config().clients
    }

    pub fn approve_remote_machine(
        machine_id: impl Into<String>,
    ) -> Result<PersistedMachineRegistration, DaemonError> {
        let machine_id = machine_id.into();
        validate_non_empty("machine_id", &machine_id)?;
        update_persisted_daemon_config("persist machine approval", |persisted| {
            let entry = upsert_machine_registration(&mut persisted.machines, &machine_id);
            entry.approved = true;
            let saved = entry.clone();
            persisted
                .revoked_worker_machines
                .retain(|revoked| revoked != &machine_id);
            Ok(saved)
        })
    }

    pub fn pair_remote_machine(
        machine_id: impl Into<String>,
        public_key_thumbprint: impl Into<String>,
        paired_at_ms: u64,
    ) -> Result<PersistedMachineRegistration, DaemonError> {
        let machine_id = machine_id.into();
        let public_key_thumbprint = public_key_thumbprint.into().trim().to_string();
        validate_non_empty("machine_id", &machine_id)?;
        validate_non_empty("public_key_thumbprint", &public_key_thumbprint)?;
        update_persisted_daemon_config("persist machine pairing", |persisted| {
            let entry = upsert_machine_registration(&mut persisted.machines, &machine_id);
            entry.public_key_thumbprint = Some(public_key_thumbprint);
            entry.paired_at_ms = Some(paired_at_ms);
            // A paired machine is the pairing's, not a Cloud directory's: no directory read forgets it.
            entry.directory = None;
            let saved = entry.clone();
            persisted
                .revoked_worker_machines
                .retain(|revoked| revoked != &machine_id);
            Ok(saved)
        })
    }

    pub fn record_paired_client(
        client_id: impl Into<String>,
        public_key_thumbprint: impl Into<String>,
        alias: Option<String>,
        paired_at_ms: u64,
    ) -> Result<PersistedClientPairing, DaemonError> {
        Self::record_paired_terminal(client_id, public_key_thumbprint, alias, paired_at_ms, "cli")
    }

    pub fn record_paired_terminal(
        client_id: impl Into<String>,
        public_key_thumbprint: impl Into<String>,
        alias: Option<String>,
        paired_at_ms: u64,
        terminal_type: impl Into<String>,
    ) -> Result<PersistedClientPairing, DaemonError> {
        Self::record_paired_terminal_with_origin(
            client_id,
            public_key_thumbprint,
            alias,
            paired_at_ms,
            terminal_type,
            None,
        )
    }

    pub fn record_paired_terminal_with_origin(
        client_id: impl Into<String>,
        public_key_thumbprint: impl Into<String>,
        alias: Option<String>,
        paired_at_ms: u64,
        terminal_type: impl Into<String>,
        approved_by: Option<String>,
    ) -> Result<PersistedClientPairing, DaemonError> {
        let client_id = client_id.into();
        let public_key_thumbprint = public_key_thumbprint.into().trim().to_string();
        let terminal_type = normalized_terminal_type(&terminal_type.into());
        validate_non_empty("client_id", &client_id)?;
        validate_non_empty("public_key_thumbprint", &public_key_thumbprint)?;
        update_persisted_daemon_config("persist client pairing", |persisted| {
            let entry = upsert_client_pairing(&mut persisted.clients, &client_id);
            entry.alias = normalized_optional(alias).or_else(|| entry.alias.clone());
            entry.public_key_thumbprint = public_key_thumbprint;
            entry.terminal_type = terminal_type;
            entry.paired_at_ms = paired_at_ms;
            entry.revoked = false;
            entry.approved_by =
                normalized_optional(approved_by).or_else(|| entry.approved_by.clone());
            Ok(entry.clone())
        })
    }

    pub fn revoke_paired_client(
        client_id: impl Into<String>,
    ) -> Result<PersistedClientPairing, DaemonError> {
        let client_id = client_id.into();
        validate_non_empty("client_id", &client_id)?;
        update_persisted_daemon_config("persist client revocation", |persisted| {
            let entry = upsert_client_pairing(&mut persisted.clients, &client_id);
            entry.revoked = true;
            Ok(entry.clone())
        })
    }

    /// Removes the machine from the registry: its trust is gone and it is listed again, as
    /// pending, if it ever connects again. The name it had is returned for the answer.
    /// `on_removed` runs once the removal is saved, while the registry is still held, so what it
    /// writes (the machine list without the machine) cannot be overtaken by a pass that read the
    /// registry before.
    pub fn forget_remote_machine(
        machine_id: impl Into<String>,
        on_removed: impl FnOnce(&str),
    ) -> Result<Option<PersistedMachineRegistration>, DaemonError> {
        let machine_id = machine_id.into();
        validate_non_empty("machine_id", &machine_id)?;
        let forgotten = machine_id.clone();
        update_persisted_daemon_config_then(
            "persist forgotten machine",
            |persisted| {
                let removed = persisted
                    .machines
                    .iter()
                    .position(|entry| entry.machine_id == machine_id)
                    .map(|index| persisted.machines.remove(index));
                if !persisted.revoked_worker_machines.contains(&machine_id) {
                    persisted.revoked_worker_machines.push(machine_id);
                }
                Ok(removed)
            },
            |_| on_removed(&forgotten),
        )
    }

    /// Restores a previously forgotten machine registration (undo-forget) and clears its lease revocation.
    pub fn restore_remote_machine(
        entry: PersistedMachineRegistration,
        on_restored: impl FnOnce(&PersistedMachineRegistration),
    ) -> Result<PersistedMachineRegistration, DaemonError> {
        validate_non_empty("machine_id", &entry.machine_id)?;
        let restored = entry.clone();
        update_persisted_daemon_config_then(
            "restore forgotten machine",
            |persisted| {
                if let Some(existing) = persisted
                    .machines
                    .iter_mut()
                    .find(|item| item.machine_id == entry.machine_id)
                {
                    *existing = entry.clone();
                } else {
                    persisted.machines.push(entry.clone());
                }
                persisted
                    .revoked_worker_machines
                    .retain(|revoked| revoked != &entry.machine_id);
                Ok(entry)
            },
            |_| on_restored(&restored),
        )
    }

    /// The owner removed this machine and has not approved it again: its worker leases are revoked.
    pub fn worker_machine_revoked(machine_id: &str) -> bool {
        load_persisted_daemon_config()
            .revoked_worker_machines
            .iter()
            .any(|revoked| revoked == machine_id)
    }

    /// Lets `update` change the machine registry and saves it only when it changed.
    pub fn update_machine_registry<T>(
        update: impl FnOnce(&mut Vec<PersistedMachineRegistration>) -> T,
    ) -> Result<T, DaemonError> {
        update_persisted_daemon_config("persist machine presence", |persisted| {
            Ok(update(&mut persisted.machines))
        })
    }

    pub fn resolve_registered_machine_ref(machine_ref: &str) -> Option<String> {
        let machine_ref = machine_ref.trim();
        if machine_ref.is_empty() {
            return None;
        }
        Self::machine_registry_entries()
            .into_iter()
            .find(|entry| entry.machine_id == machine_ref)
            .map(|entry| entry.machine_id)
    }
}
