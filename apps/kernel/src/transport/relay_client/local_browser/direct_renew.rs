// SPDX-License-Identifier: AGPL-3.0-only

//! An account issuer can extend an admitted screen over its authenticated
//! channel. A signed lease never opens a socket or selects another session.
use super::*;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;

const PURPOSE: &str = "chariox-direct-lease-v1.";
const LIFETIME_MS: u64 = 300_000;

#[derive(Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
enum Request {
    #[serde(rename = "direct_renew")]
    Renew { sequence: u64, proof: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claims {
    account_id: String,
    realm_id: String,
    user_id: String,
    target_id: String,
    subject: String,
    public_key_thumbprint: String,
    token_id: String,
    issued_at_ms: u64,
    expires_at_ms: u64,
}

pub(super) fn issuer() -> Option<VerifyingKey> {
    let pin = std::env::var("CHARIOX_DIRECT_LEASE_PUBLIC_KEY").ok()?;
    VerifyingKey::from_bytes(&URL_SAFE_NO_PAD.decode(pin).ok()?.try_into().ok()?).ok()
}

fn verify(
    proof: &str,
    purpose: &str,
    lifetime: u64,
    authority: &LocalBrowserAuthority,
    target: &str,
    thumbprint: &str,
) -> Option<Claims> {
    let (encoded, signature) = proof.split_once('.')?;
    let signature = Signature::from_slice(&URL_SAFE_NO_PAD.decode(signature).ok()?).ok()?;
    issuer()?
        .verify_strict(format!("{purpose}{encoded}").as_bytes(), &signature)
        .ok()?;
    let claims: Claims = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(encoded).ok()?).ok()?;
    let now = crate::session::unix_epoch_ms();
    if claims.account_id != authority.account_id
        || claims.user_id != authority.user_id
        || claims.realm_id != authority.realm_id
        || claims.target_id != target
        || claims.public_key_thumbprint != thumbprint
        || claims.token_id.is_empty()
        || claims.subject.is_empty()
        || claims.issued_at_ms > now.saturating_add(CLOCK_SKEW_ALLOWANCE_MS)
        || claims.expires_at_ms.checked_sub(claims.issued_at_ms)? != lifetime
        || claims.expires_at_ms <= now
    {
        return None;
    }
    Some(claims)
}

pub(super) fn screen_identity(
    proof: &str,
    authority: &LocalBrowserAuthority,
    target: &str,
    thumbprint: &str,
) -> Option<RelayCallerIdentity> {
    let claims = verify(
        proof,
        "chariox-direct-admit-v1.",
        GRANT_TTL_MS,
        authority,
        target,
        thumbprint,
    )?;
    Some(RelayCallerIdentity {
        realm_id: claims.realm_id,
        subject: claims.subject,
        subject_kind: RelaySubjectKind::Client,
        user_id: Some(claims.user_id),
        token_id: Some(claims.token_id),
        public_key_thumbprint: Some(claims.public_key_thumbprint),
        expires_at_ms: claims.expires_at_ms,
    })
}

impl LocalBrowserDirect {
    pub(super) fn renew_direct(&self, grant: &LocalBrowserGrant, frame: &str) -> Option<Message> {
        if grant.client != LocalDirectClient::Browser || frame.len() > 4096 {
            return None;
        }
        let Request::Renew { sequence, proof } = serde_json::from_str(frame).ok()?;
        let authority = self.refresh_authority()?;
        let claims = verify(
            &proof,
            PURPOSE,
            LIFETIME_MS,
            &authority,
            &self.router.relay_daemon_id(),
            &grant.thumbprint,
        )?;
        if authority != grant.authority
            || grant.identity.user_id.as_ref() != Some(&claims.user_id)
            || claims.subject != grant.identity.subject
        {
            return None;
        }
        let mut leases = self.leases.lock().expect("local browser leases poisoned");
        let lease = leases.get_mut(&grant.lease_id)?;
        let now = crate::session::unix_epoch_ms();
        let previous = lease.expiry.borrow();
        let previous_end = previous.expires_at_ms;
        if sequence < lease.sequence
            || previous_end <= now
            || previous.identity.token_id.as_ref() == Some(&claims.token_id)
            || claims.expires_at_ms <= previous_end
        {
            return None;
        }
        drop(previous);
        // Never extend a lease beyond either the signed end or the local lifetime cap.
        let end = claims.expires_at_ms.min(now.saturating_add(LIFETIME_MS));
        lease.sequence = sequence.checked_add(1)?;
        lease.expiry.send_replace(leases::LocalBrowserLeaseState {
            expires_at_ms: end,
            identity: RelayCallerIdentity {
                expires_at_ms: end,
                token_id: Some(claims.token_id),
                ..grant.identity.clone()
            },
        });
        let reply = serde_json::json!({
            "kind": "direct_renewed",
            "next_sequence": lease.sequence,
            "expires_at_ms": end,
            "expires_in_ms": end - now,
        });
        Some(Message::Text(reply.to_string().into()))
    }
}
