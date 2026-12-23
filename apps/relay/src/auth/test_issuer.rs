// SPDX-License-Identifier: AGPL-3.0-only
//! Disposable signing keys for the relay and kernel integration tests only.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};

use super::{
    encode_kernel_issuer_public_key, kernel_issuer::action_name, kernel_issuer_key_id,
    AccountIssuer, RelayAuthError, RelayAuthVerifier, RelayTokenClaims,
};

const AUDIENCE: &str = "wss://relay.example.test/ws";

fn fixture_key(seed: &str) -> SigningKey {
    SigningKey::from_bytes(&Sha256::digest(seed.as_bytes()).into())
}

impl RelayAuthVerifier {
    pub fn test_issuer(issuer: &str, seed: &str, now_ms: Option<u64>) -> Self {
        let public = encode_kernel_issuer_public_key(&fixture_key(seed).verifying_key());
        Self::account(
            AccountIssuer::parse(issuer, &public, AUDIENCE, "*").unwrap(),
            now_ms,
        )
    }
}

pub fn sign_test_payload(mut claims: serde_json::Value, seed: &str) -> String {
    let key = fixture_key(seed);
    let header = serde_json::json!({
        "alg": "EdDSA", "typ": "JWT", "kid": kernel_issuer_key_id(&key.verifying_key())
    });
    claims["aud"] = AUDIENCE.into();
    let input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    format!(
        "{input}.{}",
        URL_SAFE_NO_PAD.encode(key.sign(input.as_bytes()).to_bytes())
    )
}

pub fn encode_test_token(claims: &RelayTokenClaims, seed: &str) -> Result<String, RelayAuthError> {
    let payload = serde_json::json!({
        "iss": claims.issuer, "sub": claims.subject, "realm_id": claims.realm_id,
        "subject_kind": claims.subject_kind,
        "allowed_actions": claims.allowed_actions.iter().copied().map(action_name).collect::<Vec<_>>(),
        "allowed_targets": claims.allowed_targets,
        "iat": claims.issued_at_ms / 1000, "exp": claims.expires_at_ms / 1000,
        "jti": claims.token_id, "account_id": claims.account_id, "organization_id": claims.organization_id,
        "user_id": claims.user_id, "device_id": claims.device_id, "machine_id": claims.machine_id,
        "client_id": claims.client_id, "session_id": claims.session_id,
        "public_key_thumbprint": claims.public_key_thumbprint, "entitlements_version": claims.entitlements_version,
    });
    Ok(sign_test_payload(payload, seed))
}
