//! One Cloud discovery flight per enrollment. Only the short map lookup is global.
use super::authorization::{cloud_directory_key, DirectoryMembership, VisibleDirectory};
use crate::config::PersistedCloudRelayProfile;
use crate::error::DaemonError;
use crate::runtime::cloud_api_client::issue_cloud_relay_inventory_discovery_token;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Enrollment {
    directory: String,
    relay: String,
    owner: String,
    issuer: String,
    machine: Option<String>,
    kernel: Option<String>,
    pin: Option<String>,
    credential: Option<[u8; 32]>,
    kernel_enrollment: bool,
}

type Flight = Arc<tokio::sync::Mutex<Discovery>>;
static DISCOVERY: Mutex<BTreeMap<Enrollment, Flight>> = Mutex::new(BTreeMap::new());

pub(super) fn shared(profile: &PersistedCloudRelayProfile) -> Flight {
    let key = Enrollment {
        directory: cloud_directory_key(profile),
        relay: profile.relay_url.clone(),
        owner: profile.user_id.clone(),
        issuer: profile.issuer_id.clone(),
        machine: profile.machine_id.clone(),
        kernel: profile.kernel_id.clone(),
        pin: profile.kernel_public_key_thumbprint.clone(),
        credential: profile
            .kernel_credential
            .as_deref()
            .or(profile.machine_credential.as_deref())
            .map(|value| Sha256::digest(value).into()),
        kernel_enrollment: profile.kernel_credential.is_some(),
    };
    DISCOVERY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(key)
        .or_default()
        .clone()
}

pub fn clear_cached_cloud_directory(directory_key: &str) {
    DISCOVERY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|key, _| key.directory != directory_key);
}

// Linked and online queries can share a grant only when they name exactly the same kernels.
// None is a machine credential's scope, distinct from an empty target list.
type Grant = (String, Option<BTreeSet<String>>);

#[derive(Default)]
pub(super) struct Discovery {
    pub directory: Option<(Instant, VisibleDirectory)>,
    pub pending_membership: Option<DirectoryMembership>,
    asked_at: Option<Instant>,
    /// After a failed question the last list still routes until then, so that it is not asked
    /// again with every look.
    pub routes_until: Option<Instant>,
    /// The last question, if it failed: when, and with which message.
    failed: Option<(Instant, String)>,
    /// Extra questions asked for a kernel or machine Cloud does not list online, and since when.
    missing: BTreeMap<String, (Instant, u8)>,
    grants: BTreeMap<Grant, (i64, String)>,
    retry_at: Option<Instant>,
}

/// A machine that stays off costs this many extra questions a minute; between them the ordinary
/// list, renewed every heartbeat, still finds it.
const MISSING_QUESTIONS: u8 = 5;
const MISSING_WINDOW: Duration = Duration::from_secs(60);
const MISSING_QUESTION_GAP: Duration = Duration::from_secs(1);

impl Discovery {
    /// A kept list without `wanted` is no answer: the machine may have connected since. Ask
    /// Cloud again, at most once a second for the whole enrollment and `MISSING_QUESTIONS`
    /// times a minute for `wanted`; never while Cloud's 429 wait runs. The count starts again
    /// when Cloud lists `wanted` online.
    pub fn ask_again_for(&mut self, wanted: &str) -> bool {
        let too_soon = self
            .asked_at
            .is_some_and(|at| at.elapsed() < MISSING_QUESTION_GAP);
        if too_soon || self.admit().is_err() {
            return false;
        }
        if self.missing.len() >= 64 && !self.missing.contains_key(wanted) {
            self.missing.clear();
        }
        let now = Instant::now();
        let (since, asked) = self.missing.entry(wanted.to_owned()).or_insert((now, 0));
        if since.elapsed() >= MISSING_WINDOW {
            (*since, *asked) = (now, 0);
        }
        if *asked >= MISSING_QUESTIONS {
            return false;
        }
        *asked += 1;
        true
    }

    pub fn asking(&mut self) {
        self.asked_at = Some(Instant::now());
    }

    /// The failure of a question that was still running at `waiting_since`. Whoever waited for it
    /// takes its result, as it would take its answer: a Cloud that does not answer then costs all
    /// of them one time limit together, not one after another.
    pub fn failed_while_waiting(&self, waiting_since: Instant) -> Option<DaemonError> {
        self.failed
            .as_ref()
            .filter(|(at, _)| *at >= waiting_since)
            .map(|(_, message)| DaemonError::LocalTransport {
                operation: "cloud relay request",
                message: message.clone(),
            })
    }

    pub fn asked(&mut self, error: Option<&DaemonError>) {
        self.failed = match error {
            Some(DaemonError::LocalTransport {
                operation: "cloud relay request",
                message,
            }) => Some((Instant::now(), message.clone())),
            _ => None,
        };
    }

    pub fn answered(&mut self, until: Instant, directory: VisibleDirectory) {
        self.missing.retain(|wanted, _| !directory.holds(wanted));
        self.directory = Some((until, directory));
        self.routes_until = None;
    }

    pub fn admit(&self) -> Result<(), DaemonError> {
        if let Some(at) = self.retry_at {
            let wait = at.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                return Err(DaemonError::CloudDiscoveryLimited {
                    seconds: wait.as_secs_f64().ceil() as u64,
                });
            }
        }
        Ok(())
    }

    pub fn failure(&mut self, error: DaemonError) -> DaemonError {
        let DaemonError::LocalTransport {
            operation: "cloud relay request",
            message,
        } = &error
        else {
            return error;
        };
        if !message.starts_with("cloud relay request failed with 429") {
            return error;
        }
        let wait = crate::boundary_helpers::cloud_retry_hint(message)
            .unwrap_or(Duration::from_secs(60))
            .max(Duration::from_secs(1));
        self.retry_at = Some(Instant::now() + wait);
        crate::logging::warn_with_fields(
            "daemon.relay_discovery",
            "Cloud rate limited relay discovery (HTTP 429)",
            serde_json::json!({"retry_after_seconds":wait.as_secs()}),
        );
        DaemonError::CloudDiscoveryLimited {
            seconds: wait.as_secs(),
        }
    }

    pub async fn token(
        &mut self,
        profile: &PersistedCloudRelayProfile,
        daemon: &str,
        targets: Option<BTreeSet<String>>,
    ) -> Result<String, DaemonError> {
        let now = chrono::Utc::now().timestamp_millis();
        // Leave one heartbeat for clock skew and admission at the relay.
        let admit_by = now + crate::config::DEFAULT_RELAY_HEARTBEAT_MS as i64;
        self.grants.retain(|_, (until, _)| *until > admit_by);
        let scope = (daemon.to_owned(), targets);
        if let Some((_, token)) = self.grants.get(&scope) {
            return Ok(token.clone());
        }
        self.admit()?;
        let grant = issue_cloud_relay_inventory_discovery_token(
            profile,
            daemon,
            scope.1.as_ref().map(|ids| ids.iter().cloned().collect()),
        )
        .await
        .map_err(|error| self.failure(error))?;
        if let Ok(expiry) = chrono::DateTime::parse_from_rfc3339(&grant.expires_at) {
            self.grants
                .insert(scope, (expiry.timestamp_millis(), grant.token.clone()));
        }
        Ok(grant.token)
    }
}
