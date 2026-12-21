// SPDX-License-Identifier: AGPL-3.0-only

//! Only a verified key-bound identity can renew an active lease.
use super::*;

pub(super) struct LocalBrowserLease {
    grant: LocalBrowserGrant,
    pub(super) sequence: u64,
    pub(super) expiry: watch::Sender<LocalBrowserLeaseState>,
}

#[derive(Clone)]
pub(super) struct LocalBrowserLeaseState {
    pub(super) expires_at_ms: u64,
    pub(super) identity: RelayCallerIdentity,
}

/// Register before acknowledging admission. A failed send, an aborted
/// handshake and a closed session must all retire the same lease.
pub(super) struct ActiveLease {
    pub(super) direct: Arc<LocalBrowserDirect>,
    pub(super) grant: LocalBrowserGrant,
    pub(super) expiry: watch::Receiver<LocalBrowserLeaseState>,
}

impl Drop for ActiveLease {
    fn drop(&mut self) {
        self.direct
            .leases
            .lock()
            .expect("local browser leases poisoned")
            .remove(&self.grant.lease_id);
    }
}

impl LocalBrowserDirect {
    pub(super) fn activate_lease(self: &Arc<Self>, grant: LocalBrowserGrant) -> ActiveLease {
        let (expiry, receiver) = watch::channel(LocalBrowserLeaseState {
            expires_at_ms: grant.expires_at_ms,
            identity: grant.identity.clone(),
        });
        self.leases
            .lock()
            .expect("local browser leases poisoned")
            .insert(
                grant.lease_id.clone(),
                LocalBrowserLease {
                    grant: grant.clone(),
                    sequence: 1,
                    expiry,
                },
            );
        ActiveLease {
            direct: Arc::clone(self),
            grant,
            expiry: receiver,
        }
    }

    pub(in crate::transport::relay_client) fn renew_lease(
        &self,
        identity: &RelayCallerIdentity,
        id: &str,
        sequence: u64,
    ) -> Result<serde_json::Value, RelayError> {
        self.renew_client_lease(identity, id, sequence, LocalDirectClient::Browser)
    }

    pub(in crate::transport::relay_client) fn renew_terminal_lease(
        &self,
        identity: &RelayCallerIdentity,
        id: &str,
        sequence: u64,
    ) -> Result<serde_json::Value, RelayError> {
        self.renew_client_lease(identity, id, sequence, LocalDirectClient::Terminal)
    }

    fn renew_client_lease(
        &self,
        identity: &RelayCallerIdentity,
        id: &str,
        sequence: u64,
        client: LocalDirectClient,
    ) -> Result<serde_json::Value, RelayError> {
        let authority = self.refresh_authority();
        let now = crate::session::unix_epoch_ms();
        let mut leases = self.leases.lock().expect("local browser leases poisoned");
        let lease = leases.get_mut(id).ok_or_else(denied)?;
        let original = &lease.grant.identity;
        // Cloud issues every short lease token with a new subject. The same
        // browser key, user and realm must still prove admission over the
        // relay. The latest short identity bounds this connection, never the
        // browser timer.
        if lease.grant.client != client
            || identity.subject_kind != RelaySubjectKind::Client
            || identity.user_id.is_none()
            || identity.user_id != original.user_id
            || identity.realm_id != original.realm_id
            || identity.public_key_thumbprint != original.public_key_thumbprint
            || authority.as_ref() != Some(&lease.grant.authority)
            || lease.expiry.borrow().expires_at_ms <= now
            || identity.expires_at_ms <= now
            // A higher sequence recovers a renewal whose response was lost;
            // every used sequence stays refused.
            || sequence < lease.sequence
        {
            return Err(denied());
        }
        let expires_at_ms = client_identity_deadline(identity, now, client).ok_or_else(|| {
            relay_error(
                "local_browser_lease_clock_skew",
                "local browser relay identity expires more than 40 seconds ahead of the kernel clock; check that the system clock is synchronized",
                false,
            )
        })?;
        lease.sequence = sequence.checked_add(1).ok_or_else(denied)?;
        // The session keeps the subject it was admitted with, as a relay
        // socket does: kernel-browser displays and mirrors belong to the
        // caller that opened them, so a new subject would orphan them.
        lease.expiry.send_replace(LocalBrowserLeaseState {
            expires_at_ms,
            identity: RelayCallerIdentity {
                subject: original.subject.clone(),
                ..identity.clone()
            },
        });
        let name = match client {
            LocalDirectClient::Browser => "LocalBrowserLeaseRenewed",
            LocalDirectClient::Terminal => "LocalTerminalLeaseRenewed",
        };
        Ok(
            serde_json::json!({name: {"expires_at_ms": expires_at_ms, "expires_in_ms": expires_at_ms.saturating_sub(now), "next_sequence": lease.sequence}}),
        )
    }
}

fn denied() -> RelayError {
    relay_error(
        "local_browser_lease_denied",
        "local browser lease is expired, retired, replayed or belongs to another caller",
        false,
    )
}
