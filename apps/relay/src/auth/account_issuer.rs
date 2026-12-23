// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Account grants are signed by the account service. The relay has only
//! verification keys and a local policy for its public address and realms.
use std::collections::{BTreeMap, BTreeSet};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ed25519_dalek::VerifyingKey;

use super::{
    kernel_issuer::verify_signed_grant, kernel_issuer_key_id, RelayAuthError, RelayTokenClaims,
};

#[derive(Debug, Clone)]
pub struct AccountIssuer {
    issuer: String,
    keys: BTreeMap<String, VerifyingKey>,
    audience: String,
    realms: BTreeSet<String>,
}

impl AccountIssuer {
    /// Clients and relays use the same address rules for an account grant.
    pub fn parse_audience(audience: &str) -> Result<url::Url, String> {
        let has_explicit_authority = audience
            .strip_prefix("wss://")
            .or_else(|| audience.strip_prefix("ws://"))
            .is_some_and(|rest| !rest.is_empty() && !rest.starts_with(['/', '\\']));
        let url = url::Url::parse(audience).map_err(|_| "Invalid relay public URL")?;
        let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if !has_explicit_authority
            || !(url.scheme() == "wss" || (loopback && url.scheme() == "ws"))
            || url.cannot_be_a_base()
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err("Set a public wss URL without credentials, query or fragment".into());
        }
        Ok(url)
    }

    pub fn parse(issuer: &str, keys: &str, audience: &str, realms: &str) -> Result<Self, String> {
        if issuer.trim().is_empty() || issuer.trim() != issuer {
            return Err("A scoped relay requires an issuer".into());
        }
        let url = Self::parse_audience(audience)?;
        let realms: BTreeSet<_> = realms.split(',').map(|s| s.trim().to_owned()).collect();
        if realms.contains("") || (realms.contains("*") && realms.len() != 1) {
            return Err("List allowed realm IDs or use * for all realms of the issuer".into());
        }
        let mut trusted = BTreeMap::new();
        for encoded in keys.split(',') {
            let bytes: [u8; 32] = URL_SAFE_NO_PAD
                .decode(encoded.trim())
                .ok()
                .and_then(|b| b.try_into().ok())
                .ok_or("Expected base64url Ed25519 public keys")?;
            let key = VerifyingKey::from_bytes(&bytes).map_err(|_| "Invalid Ed25519 public key")?;
            if trusted.insert(kernel_issuer_key_id(&key), key).is_some() {
                return Err("Duplicate relay issuer key ID".into());
            }
        }
        Ok(Self {
            issuer: issuer.to_owned(),
            keys: trusted,
            audience: url.to_string(),
            realms,
        })
    }

    pub(super) fn verify(&self, token: &str) -> Result<RelayTokenClaims, RelayAuthError> {
        verify_signed_grant(token, |issuer, kid, audience, realm| {
            if issuer != self.issuer
                || audience != Some(self.audience.as_str())
                || realm.is_empty()
                || !(self.realms.contains(realm) || self.realms.contains("*"))
            {
                return None;
            }
            self.keys.get(kid)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{
        encode_kernel_issuer_public_key, RelayAction, RelayAuthRequest, RelayAuthVerifier,
    };
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    const URL: &str = "wss://relay.example.test/ws";
    const ISSUER: &str = "chariox-cloud-conformance";

    fn sign(key: &SigningKey, audience: Option<&str>, realm: &str) -> String {
        let header = json!({
            "alg": "EdDSA", "typ": "JWT", "kid": kernel_issuer_key_id(&key.verifying_key())
        });
        let claims = json!({
            "iss": ISSUER, "aud": audience, "sub": "client-1", "subject_kind": "client",
            "realm_id": realm, "allowed_actions": ["client.connect", "client.metadata.read","packet.route"],
            "allowed_targets": ["daemon-1"], "iat": 1000000000, "exp": 1000000300,
            "jti": "conformance-token-1", "account_id": "account-1", "user_id": "user-1",
            "client_id": "client-1", "session_id": "session-1", "public_key_thumbprint": "thumb-1"
        });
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

    #[test]
    fn verifies_the_account_service_wire_vector() {
        // Generated once by the account service with an ephemeral key.
        let vector: serde_json::Value =
            serde_json::from_str(include_str!("account-grant-vector.json")).unwrap();
        let key = vector["publicKey"].as_str().unwrap();
        let issuer = AccountIssuer::parse(ISSUER, key, URL, "realm-1").unwrap();
        let token = vector["token"].as_str().unwrap();
        let claims = issuer.verify(token).unwrap();
        let identity = RelayAuthVerifier::account(issuer, Some(1_000_000_100_000))
            .verify(RelayAuthRequest {
                token,
                action: RelayAction::ClientConnect,
                target: Some("daemon-1"),
            })
            .unwrap();
        assert_eq!(identity.realm_id, claims.realm_id);
        assert_eq!(identity.subject, claims.subject);
        assert_eq!(identity.subject_kind, claims.subject_kind);
        assert_eq!(identity.token_id.as_deref(), Some(claims.token_id.as_str()));
        assert_eq!(identity.user_id, claims.user_id);
        assert_eq!(identity.public_key_thumbprint, claims.public_key_thumbprint);
        assert_eq!(
            claims,
            RelayTokenClaims {
                issuer: ISSUER.into(),
                subject: "client-1".into(),
                subject_kind: crate::auth::RelaySubjectKind::Client,
                realm_id: "realm-1".into(),
                allowed_actions: vec![
                    RelayAction::ClientConnect,
                    RelayAction::ClientMetadataRead,
                    RelayAction::PacketRoute,
                ],
                allowed_targets: Some(vec!["daemon-1".into()]),
                issued_at_ms: 1_000_000_000_000,
                expires_at_ms: 1_000_000_300_000,
                token_id: "conformance-token-1".into(),
                account_id: Some("account-1".into()),
                organization_id: None,
                user_id: Some("user-1".into()),
                device_id: None,
                machine_id: None,
                client_id: Some("client-1".into()),
                session_id: Some("session-1".into()),
                public_key_thumbprint: Some("thumb-1".into()),
                entitlements_version: None,
            }
        );
    }

    /// Before signed grants, the account service and the relay shared an HMAC secret. The relay now holds
    /// only public values, so a token keyed with one of them must not pass either.
    #[test]
    fn shared_secret_tokens_from_before_signed_grants_are_refused() {
        use hmac::{Hmac, Mac};

        let key = SigningKey::from_bytes(&[1; 32]);
        let public_key = encode_kernel_issuer_public_key(&key.verifying_key());
        let trust = AccountIssuer::parse(ISSUER, &public_key, URL, "realm-1").unwrap();
        let signed = sign(&key, Some(URL), "realm-1");
        let claims = trust.verify(&signed).unwrap();
        let relay = RelayAuthVerifier::account(trust, Some(1_000_000_100_000));
        let verify = |token: &str| {
            relay.verify(RelayAuthRequest {
                token,
                action: RelayAction::ClientConnect,
                target: Some("daemon-1"),
            })
        };
        verify(&signed).unwrap();

        let hmac = |secret: &[u8], input: &str| {
            let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret).unwrap();
            mac.update(input.as_bytes());
            URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
        };
        let scoped_claims = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
        let jwt_claims = signed.split('.').nth(1).unwrap();
        let kid = kernel_issuer_key_id(&key.verifying_key());
        for secret in [
            b"the shared secret of the old relay".as_slice(),
            public_key.as_bytes(),
            key.verifying_key().as_bytes(),
        ] {
            let scoped = format!(
                "chariox-scoped-v1.{scoped_claims}.{}",
                hmac(secret, &scoped_claims)
            );
            assert_eq!(verify(&scoped), Err(RelayAuthError::InvalidToken));
            for header in [
                json!({"alg": "HS256", "typ": "JWT"}),
                json!({"alg": "HS256", "typ": "JWT", "kid": kid}),
            ] {
                let input = format!(
                    "{}.{jwt_claims}",
                    URL_SAFE_NO_PAD.encode(header.to_string())
                );
                let jwt = format!("{input}.{}", hmac(secret, &input));
                assert_eq!(verify(&jwt), Err(RelayAuthError::InvalidToken));
            }
        }
    }

    #[test]
    fn only_the_configured_issuer_audience_realm_and_keys_are_accepted() {
        let keys = [
            SigningKey::from_bytes(&[1; 32]),
            SigningKey::from_bytes(&[2; 32]),
        ];
        let pinned = keys
            .iter()
            .map(|k| encode_kernel_issuer_public_key(&k.verifying_key()))
            .collect::<Vec<_>>()
            .join(",");
        let verify = |issuer, token: &str, action, target, time| {
            let trust = AccountIssuer::parse(issuer, &pinned, URL, "realm-1,realm-2").unwrap();
            RelayAuthVerifier::account(trust, Some(time)).verify(RelayAuthRequest {
                token,
                action,
                target,
            })
        };
        let now = 1_000_000_100_000;
        let target = Some("daemon-1");
        let connect = RelayAction::ClientConnect;
        for key in &keys {
            let token = sign(key, Some(URL), "realm-1");
            let identity = verify(ISSUER, &token, connect, target, now).unwrap();
            assert_eq!(identity.user_id.as_deref(), Some("user-1"));
            assert_eq!(identity.realm_id, "realm-1");
            assert_eq!(
                verify("other", &token, connect, target, now),
                Err(RelayAuthError::InvalidToken)
            );
            assert_eq!(
                verify(ISSUER, &token, connect, Some("other"), now),
                Err(RelayAuthError::TargetNotAllowed)
            );
            assert_eq!(
                verify(ISSUER, &token, RelayAction::DaemonRegister, target, now),
                Err(RelayAuthError::ActionNotAllowed)
            );
            assert_eq!(
                verify(ISSUER, &token, connect, target, 1_000_000_300_000),
                Err(RelayAuthError::TokenExpired)
            );
        }
        for token in [
            sign(&keys[0], None, "realm-1"),
            sign(&keys[0], Some("wss://relay.example.test/other"), "realm-1"),
            sign(&keys[0], Some(URL), "realm-3"),
            sign(&SigningKey::from_bytes(&[3; 32]), Some(URL), "realm-1"),
        ] {
            assert_eq!(
                verify(ISSUER, &token, connect, target, now),
                Err(RelayAuthError::InvalidToken)
            );
        }
    }

    #[test]
    fn trust_configuration_requires_an_address_keys_and_explicit_realms() {
        let public =
            encode_kernel_issuer_public_key(&SigningKey::from_bytes(&[1; 32]).verifying_key());
        for url in [
            "ws://relay.example.test",
            "wss://user@relay.example.test",
            "https://example.test",
            "wss://example.test?test",
            "wss:relay.example.test",
            "wss:///ws",
        ] {
            assert!(
                AccountIssuer::parse(ISSUER, &public, url, "realm-1").is_err(),
                "expected invalid relay URL to be refused: {url}"
            );
        }
        assert!(AccountIssuer::parse(ISSUER, "", URL, "realm-1").is_err());
        assert!(AccountIssuer::parse(ISSUER, &public, URL, "").is_err());
    }
}
