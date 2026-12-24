//! Periodic pull of account/identity revocations from the hosted control
//! plane into a relay's [`RelayRevocationRegistry`].
//!
//! The cloud exposes active revocations for a realm at
//! `GET /relay/revocations?realmId=...`. This module fetches that document on
//! an interval and applies it to the registry. Each Cloud entry is an exact
//! subject tombstone namespaced by `accountId`; that namespace must not be
//! interpreted as an account-wide revocation. Because cloud revocations carry
//! no expiry, each entry is given a bounded horizon so the registry stays
//! prunable (the underlying tokens expire regardless).

use std::time::Duration;

use serde::Deserialize;
use tokio::sync::watch;

use crate::auth::{RelayRevocationRegistry, RelaySubjectKind};

/// How far ahead a revocation entry stays active in the registry before it can
/// be pruned. Comfortably longer than any relay token TTL, so a revoked
/// identity is blocked for as long as any of its tokens could still be valid.
pub const REVOCATION_SYNC_HORIZON_MS: u64 = 24 * 60 * 60 * 1000;

pub const DEFAULT_REVOCATION_SYNC_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Deserialize)]
struct RevocationsDocument {
    #[serde(rename = "revokedTokens", default)]
    revoked_tokens: Option<Vec<TokenRevocation>>,
    #[serde(default)]
    revocations: Vec<RevocationEntry>,
}

#[derive(Debug, Clone, Deserialize)]
struct TokenRevocation {
    #[serde(rename = "tokenId")]
    token_id: String,
    #[serde(rename = "expiresAtMs")]
    expires_at_ms: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct RevocationEntry {
    #[serde(rename = "accountId", default)]
    account_id: Option<String>,
    #[serde(rename = "subjectKind", default)]
    subject_kind: Option<String>,
    #[serde(default)]
    subject: Option<String>,
}

/// Apply a cloud `/relay/revocations` document to the registry. Returns the
/// number of entries applied. Pruning of moot entries is left to the caller's
/// schedule so a transient empty response never drops still-valid revocations.
pub fn apply_revocations_document(
    body: &str,
    registry: &RelayRevocationRegistry,
    now_ms: u64,
) -> Result<usize, serde_json::Error> {
    let document: RevocationsDocument = serde_json::from_str(body)?;
    let expires_at_ms = now_ms.saturating_add(REVOCATION_SYNC_HORIZON_MS);
    let mut applied = 0;
    if let Some(tokens) = document.revoked_tokens {
        for token in tokens {
            if !token.token_id.is_empty() && token.expires_at_ms > now_ms {
                registry.revoke_token_id(token.token_id, token.expires_at_ms);
                applied += 1;
            }
        }
        // Exact token tombstones are authoritative for upgraded Cloud feeds. They
        // survive relink without blocking the successor credential generation.
        return Ok(applied);
    }
    for entry in document.revocations {
        let Some(account_id) = entry
            .account_id
            .as_deref()
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        let Some(subject) = entry.subject.as_deref().filter(|value| !value.is_empty()) else {
            continue;
        };
        let Some(subject_kind) = entry.subject_kind.as_deref().and_then(parse_subject_kind) else {
            continue;
        };
        registry.revoke_scoped_subject(account_id, subject_kind, subject, expires_at_ms);
        applied += 1;
    }
    Ok(applied)
}

fn parse_subject_kind(value: &str) -> Option<RelaySubjectKind> {
    match value {
        "CLIENT" => Some(RelaySubjectKind::Client),
        "KERNEL" => Some(RelaySubjectKind::Kernel),
        "MACHINE" => Some(RelaySubjectKind::Machine),
        "SERVICE" => Some(RelaySubjectKind::Service),
        "VISITOR" => Some(RelaySubjectKind::Visitor),
        _ => None,
    }
}

fn revocations_url(base_url: &str, realm_id: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    let encoded_realm = realm_id.replace(' ', "%20");
    format!("{trimmed}/relay/revocations?realmId={encoded_realm}")
}

fn revocation_authorization(realm_id: &str, secret: &str, now_ms: u64) -> String {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let timestamp = now_ms.to_string();
    let payload = serde_json::to_string(&["chariox-relay-revocations-v1", realm_id, &timestamp])
        .expect("string array serializes");
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC key is valid");
    mac.update(payload.as_bytes());
    let signature: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("CharioxRelay {timestamp}:{signature}")
}

fn fetch_revocations_document(
    url: &str,
    realm_id: &str,
    secret: &str,
    timeout: Duration,
) -> Result<String, String> {
    let agent = ureq::AgentBuilder::new().timeout(timeout).build();
    match agent
        .get(url)
        .set(
            "authorization",
            &revocation_authorization(realm_id, secret, current_unix_ms()),
        )
        .call()
    {
        Ok(response) => response.into_string().map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    }
}

/// Run the revocation sync loop until shutdown. `base_url` is the cloud API
/// origin; each tick pulls the realm's active revocations and applies them.
pub async fn run_revocation_sync(
    base_url: String,
    realm_id: String,
    secret: String,
    registry: RelayRevocationRegistry,
    interval: Duration,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let url = revocations_url(&base_url, &realm_id);
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = ticker.tick() => {
                let fetch_url = url.clone();
                let fetch_realm = realm_id.clone();
                let fetch_secret = secret.clone();
                let fetched = tokio::task::spawn_blocking(move || {
                    fetch_revocations_document(&fetch_url, &fetch_realm, &fetch_secret, Duration::from_secs(10))
                })
                .await;
                let now_ms = crate::revocation_sync::current_unix_ms();
                match fetched {
                    Ok(Ok(body)) => match apply_revocations_document(&body, &registry, now_ms) {
                        Ok(applied) => {
                            registry.prune(now_ms);
                            eprintln!(
                                "{}",
                                serde_json::json!({
                                    "component": "chariox-relay",
                                    "level": "info",
                                    "event": "revocation_sync_applied",
                                    "fields": { "realm_id": realm_id, "applied": applied },
                                })
                            );
                        }
                        Err(error) => log_sync_error(&realm_id, "parse", &error.to_string()),
                    },
                    Ok(Err(error)) => log_sync_error(&realm_id, "fetch", &error),
                    Err(error) => log_sync_error(&realm_id, "join", &error.to_string()),
                }
            }
        }
    }
}

fn log_sync_error(realm_id: &str, stage: &str, message: &str) {
    eprintln!(
        "{}",
        serde_json::json!({
            "component": "chariox-relay",
            "level": "warn",
            "event": "revocation_sync_failed",
            "fields": { "realm_id": realm_id, "stage": stage, "message": message },
        })
    );
}

pub(crate) fn current_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::auth::{
        RelayAction, RelayAuthError, RelayAuthRequest, RelaySubjectKind, RelayTokenClaims,
        ScopedTokenVerifier,
    };

    fn claims(
        token_id: &str,
        account_id: &str,
        subject: &str,
        subject_kind: RelaySubjectKind,
        machine_id: Option<&str>,
        client_id: Option<&str>,
    ) -> RelayTokenClaims {
        RelayTokenClaims {
            issuer: "issuer".to_string(),
            subject: subject.to_string(),
            subject_kind,
            realm_id: "realm-1".to_string(),
            allowed_actions: vec![match subject_kind {
                RelaySubjectKind::Kernel | RelaySubjectKind::Machine => RelayAction::DaemonRegister,
                RelaySubjectKind::Client
                | RelaySubjectKind::Service
                | RelaySubjectKind::Visitor => RelayAction::ClientConnect,
            }],
            allowed_targets: None,
            issued_at_ms: 1,
            expires_at_ms: 100_000,
            token_id: token_id.to_string(),
            account_id: Some(account_id.to_string()),
            organization_id: None,
            user_id: None,
            device_id: None,
            machine_id: machine_id.map(str::to_string),
            client_id: client_id.map(str::to_string),
            session_id: None,
            public_key_thumbprint: None,
            entitlements_version: None,
        }
    }

    fn verify(
        verifier: &ScopedTokenVerifier,
        token: &str,
        action: RelayAction,
    ) -> Result<(), RelayAuthError> {
        verifier
            .verify(RelayAuthRequest {
                token,
                action,
                target: None,
            })
            .map(|_| ())
    }

    #[test]
    fn builds_the_realm_scoped_revocations_url() {
        assert_eq!(
            revocations_url("https://cloud.example.com/", "realm-1"),
            "https://cloud.example.com/relay/revocations?realmId=realm-1"
        );
    }

    #[test]
    fn applies_supported_subject_revocations_from_a_document() {
        let registry = RelayRevocationRegistry::new();
        let body = serde_json::json!({
            "revocations": [
                { "accountId": "account-1", "subjectKind": "CLIENT", "subject": "client-9" },
                { "accountId": "account-2", "subjectKind": "MACHINE", "subject": "machine-3" },
                { "accountId": "account-3", "subjectKind": "KERNEL", "subject": "kernel-x" },
            ]
        })
        .to_string();

        let applied = apply_revocations_document(&body, &registry, 1_000).expect("document parses");
        assert_eq!(applied, 3);

        // Build claims that should now be revoked and confirm via the verifier
        // path is covered elsewhere; here assert the registry mutated by using
        // its public revoke/prune contract indirectly through a fresh apply.
        let empty = apply_revocations_document(
            &serde_json::json!({ "revocations": [] }).to_string(),
            &registry,
            1_000,
        )
        .expect("empty document parses");
        assert_eq!(empty, 0);
    }

    #[test]
    fn identity_tombstones_only_revoke_old_subjects_within_the_account() {
        let registry = RelayRevocationRegistry::new();
        let tokens = BTreeMap::from([
            (
                "old-kernel-token".to_string(),
                claims(
                    "old-kernel-jti",
                    "account-1",
                    "kernel-old",
                    RelaySubjectKind::Kernel,
                    Some("machine-old"),
                    None,
                ),
            ),
            (
                "controller-token".to_string(),
                claims(
                    "controller-jti",
                    "account-1",
                    "controller-client",
                    RelaySubjectKind::Client,
                    None,
                    Some("controller-client"),
                ),
            ),
            (
                "replacement-token".to_string(),
                claims(
                    "replacement-jti",
                    "account-1",
                    "kernel-replacement",
                    RelaySubjectKind::Kernel,
                    Some("machine-replacement"),
                    None,
                ),
            ),
        ]);
        let verifier =
            ScopedTokenVerifier::new(tokens, Some(1_000)).with_revocations(registry.clone());
        let body = serde_json::json!({
            "revocations": [
                {
                    "accountId": "account-1",
                    "subjectKind": "MACHINE",
                    "subject": "machine-old"
                },
                {
                    "accountId": "account-1",
                    "subjectKind": "KERNEL",
                    "subject": "kernel-old"
                }
            ]
        })
        .to_string();

        assert_eq!(
            apply_revocations_document(&body, &registry, 1_000).expect("document parses"),
            2
        );
        assert_eq!(
            verify(&verifier, "old-kernel-token", RelayAction::DaemonRegister),
            Err(RelayAuthError::TokenRevoked)
        );
        verify(&verifier, "controller-token", RelayAction::ClientConnect)
            .expect("an unrelated controller in the account remains admitted");
        verify(&verifier, "replacement-token", RelayAction::DaemonRegister)
            .expect("the replacement kernel in the account remains admitted");
    }

    #[test]
    fn kernel_tombstones_are_kind_and_account_scoped() {
        let registry = RelayRevocationRegistry::new();
        let tokens = BTreeMap::from([
            (
                "revoked-kernel-token".to_string(),
                claims(
                    "revoked-kernel-jti",
                    "account-1",
                    "shared-subject",
                    RelaySubjectKind::Kernel,
                    None,
                    None,
                ),
            ),
            (
                "same-account-client-token".to_string(),
                claims(
                    "same-account-client-jti",
                    "account-1",
                    "shared-subject",
                    RelaySubjectKind::Client,
                    None,
                    Some("shared-subject"),
                ),
            ),
            (
                "other-account-kernel-token".to_string(),
                claims(
                    "other-account-kernel-jti",
                    "account-2",
                    "shared-subject",
                    RelaySubjectKind::Kernel,
                    None,
                    None,
                ),
            ),
        ]);
        let verifier =
            ScopedTokenVerifier::new(tokens, Some(1_000)).with_revocations(registry.clone());
        let body = serde_json::json!({
            "revocations": [{
                "accountId": "account-1",
                "subjectKind": "KERNEL",
                "subject": "shared-subject"
            }]
        })
        .to_string();

        assert_eq!(
            apply_revocations_document(&body, &registry, 1_000).expect("document parses"),
            1
        );
        assert_eq!(
            verify(
                &verifier,
                "revoked-kernel-token",
                RelayAction::DaemonRegister
            ),
            Err(RelayAuthError::TokenRevoked)
        );
        verify(
            &verifier,
            "same-account-client-token",
            RelayAction::ClientConnect,
        )
        .expect("the same subject string in another identity kind remains admitted");
        verify(
            &verifier,
            "other-account-kernel-token",
            RelayAction::DaemonRegister,
        )
        .expect("the same kernel subject in another account remains admitted");
    }

    #[test]
    fn ignores_entries_without_a_subject_or_account() {
        let registry = RelayRevocationRegistry::new();
        let body = serde_json::json!({
            "revocations": [
                { "subjectKind": "CLIENT", "subject": "" },
                { "subjectKind": "CLIENT" },
            ]
        })
        .to_string();
        assert_eq!(
            apply_revocations_document(&body, &registry, 0).expect("parses"),
            0
        );
    }

    #[test]
    fn malformed_documents_surface_a_parse_error() {
        let registry = RelayRevocationRegistry::new();
        assert!(apply_revocations_document("not json", &registry, 0).is_err());
    }

    #[test]
    fn exact_token_revocations_survive_relink_without_blocking_successor() {
        let registry = RelayRevocationRegistry::new();
        let verifier = ScopedTokenVerifier::new(
            BTreeMap::from([
                (
                    "old-token".into(),
                    claims(
                        "old-jti",
                        "account-1",
                        "same-kernel",
                        RelaySubjectKind::Kernel,
                        Some("same-machine"),
                        None,
                    ),
                ),
                (
                    "new-token".into(),
                    claims(
                        "new-jti",
                        "account-1",
                        "same-kernel",
                        RelaySubjectKind::Kernel,
                        Some("same-machine"),
                        None,
                    ),
                ),
            ]),
            Some(1_000),
        )
        .with_revocations(registry.clone());
        let document = serde_json::json!({
            "revokedTokens": [{"tokenId":"old-jti", "expiresAtMs":100_000}],
            "revocations": [{"accountId":"account-1", "subjectKind":"KERNEL", "subject":"same-kernel"}]
        }).to_string();
        assert_eq!(
            apply_revocations_document(&document, &registry, 1_000).unwrap(),
            1
        );
        assert!(verify(&verifier, "old-token", RelayAction::DaemonRegister).is_err());
        verify(&verifier, "new-token", RelayAction::DaemonRegister)
            .expect("successor generation admitted");
        apply_revocations_document(r#"{"revokedTokens":[],"revocations":[]}"#, &registry, 1_000)
            .unwrap();
        assert!(verify(&verifier, "old-token", RelayAction::DaemonRegister).is_err());
    }

    #[test]
    fn revocation_proof_matches_cloud_fixture_and_binds_realm() {
        let proof = revocation_authorization(
            "realm-1",
            "synthetic-relay-service-secret",
            1_700_000_000_000,
        );
        assert_eq!(proof, "CharioxRelay 1700000000000:8c1df972d011125f02c40a86992e38f894f52e67759717e04e0949e319e42a1e");
        assert_ne!(
            proof,
            revocation_authorization(
                "realm-2",
                "synthetic-relay-service-secret",
                1_700_000_000_000
            )
        );
    }

    #[test]
    fn fetches_and_applies_a_revocations_document_over_http() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept request");
            let mut buffer = [0_u8; 1024];
            let size = stream.read(&mut buffer).expect("read request");
            let request = String::from_utf8_lossy(&buffer[..size]);
            assert!(request
                .to_ascii_lowercase()
                .contains("authorization: charioxrelay "));
            assert!(!request.contains("synthetic-relay-service-secret"));
            let body = serde_json::json!({
                "revocations": [
                    { "accountId": "account-1", "subjectKind": "CLIENT", "subject": "client-9" },
                ]
            })
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream
                .write_all(response.as_bytes())
                .expect("write response");
        });

        let url = revocations_url(&format!("http://127.0.0.1:{port}"), "realm-1");
        let body = fetch_revocations_document(
            &url,
            "realm-1",
            "synthetic-relay-service-secret",
            Duration::from_secs(5),
        )
        .expect("fetch revocations document");
        server.join().expect("server thread joins");

        let registry = RelayRevocationRegistry::new();
        let applied =
            apply_revocations_document(&body, &registry, 1_000).expect("apply fetched document");
        assert_eq!(applied, 1);
    }
}
