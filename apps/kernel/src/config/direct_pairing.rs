// SPDX-License-Identifier: AGPL-3.0-only

//! An operator transfers public identities across an already trusted path.
//! Neither possession of a file nor knowledge of an address is a grant.
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::persisted_daemon::{update_persisted_daemon_config, upsert_machine_registration};
use super::{DaemonConfig, KernelRuntimeRole};
use crate::error::DaemonError;
use crate::runtime::terminal_pairings::public_key_thumbprint;
use crate::session::unix_epoch_ms;
use crate::transport::relay_crypto;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PublicIdentity {
    kernel_id: String,
    machine_id: String,
    public_key: String,
}

fn refused(reason: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "pair direct machine",
        message: reason.to_owned(),
    }
}

impl PublicIdentity {
    fn validate(&self) -> Result<(), DaemonError> {
        for id in [&self.kernel_id, &self.machine_id] {
            if id.is_empty()
                || id.len() > 128
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            {
                return Err(refused("invalid machine or kernel identifier"));
            }
        }
        relay_crypto::decode_public_key(&self.public_key)
            .map_err(|_| refused("invalid public pairing identity"))?;
        Ok(())
    }
}

impl DaemonConfig {
    fn direct_identity(&self) -> Result<PublicIdentity, DaemonError> {
        if self.kernel_runtime_role != KernelRuntimeRole::General
            || self.managed_slice_relay_owner_public_key.is_some()
            || self.room_environment_worker_binding.is_some()
        {
            return Err(refused("managed workers cannot approve private pairings"));
        }
        let identity = PublicIdentity {
            kernel_id: self.daemon_id.clone(),
            machine_id: self.host_machine_id.clone(),
            public_key: self.relay_public_key.clone(),
        };
        identity.validate()?;
        Ok(identity)
    }

    pub fn export_direct_identity(&self, path: &Path) -> Result<(), DaemonError> {
        let bytes = serde_json::to_vec(&self.direct_identity()?)
            .map_err(|_| refused("could not encode public pairing identity"))?;
        File::create_new(path)
            .and_then(|mut file| file.write_all(&bytes))
            .map_err(|_| refused("choose a new writable path for the public identity"))
    }

    pub fn approve_direct_peer(&self, path: &Path) -> Result<String, DaemonError> {
        let own = self.direct_identity()?;
        let file = File::open(path).map_err(|_| refused("cannot open the peer identity file"))?;
        if !file
            .metadata()
            .is_ok_and(|info| info.is_file() && info.len() <= 4096)
        {
            return Err(refused("expected a small public identity file"));
        }
        let peer: PublicIdentity = serde_json::from_reader(file.take(4097))
            .map_err(|_| refused("expected an exported public pairing identity"))?;
        peer.validate()?;
        if peer.kernel_id == own.kernel_id
            || peer.machine_id == own.machine_id
            || peer.public_key == own.public_key
        {
            return Err(refused("choose the other machine's public identity"));
        }
        let thumbprint = public_key_thumbprint(&peer.public_key);
        // Bind the pin and owner approval in the same locked write. Reject a
        // new name for a known key as well as a changed key under a known name.
        update_persisted_daemon_config("approve direct machine", |saved| {
            if saved
                .relay_peer_public_keys
                .iter()
                .any(|(id, key)| (id == &peer.kernel_id) != (key == &peer.public_key))
                || saved.machines.iter().any(|entry| {
                    if entry.machine_id == peer.machine_id {
                        entry.directory.is_some()
                            || entry
                                .public_key_thumbprint
                                .as_ref()
                                .is_some_and(|pin| pin != &thumbprint)
                    } else {
                        entry.public_key_thumbprint.as_ref() == Some(&thumbprint)
                    }
                })
            {
                return Err(refused(
                    "the identity conflicts with an existing machine or peer pin",
                ));
            }
            let entry = upsert_machine_registration(&mut saved.machines, &peer.machine_id);
            entry.public_key_thumbprint = Some(thumbprint);
            if !entry.approved || entry.paired_at_ms.is_none() {
                entry.paired_at_ms = Some(unix_epoch_ms());
            }
            entry.approved = true;
            saved
                .revoked_worker_machines
                .retain(|id| id != &peer.machine_id);
            saved
                .relay_peer_public_keys
                .insert(peer.kernel_id.clone(), peer.public_key);
            Ok(peer.kernel_id)
        })
    }
}
