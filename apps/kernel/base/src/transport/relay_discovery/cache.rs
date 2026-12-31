// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! One Cloud flight per enrollment for the kernel list and one for the grants. Only the short map
//! lookup is global.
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

type Flight = Arc<Shared>;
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

/// The list and the grants each have their own flight: whoever only looks at the kept list must
/// not wait out a grant question, and then find the list too old. No caller holds both at once.
#[derive(Default)]
pub(super) struct Shared {
    pub list: tokio::sync::Mutex<Discovery>,
    pub grants: tokio::sync::Mutex<Grants>,
    pub common: Common,
}

/// What a list question and a grant question tell each other. Never held over a wait.
#[derive(Default)]
pub(super) struct Common(Mutex<Known>);

#[derive(Default)]
struct Known {
    retry_at: Option<Instant>,
    linked: Option<BTreeSet<String>>,
    /// Until when Cloud counts as silent: a question for the list or for a grant went unanswered
    /// for a while, and none was answered since.
    silent_until: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Discovery {
    pub directory: Option<(Instant, VisibleDirectory)>,
    pub pending_membership: Option<DirectoryMembership>,
    asked_at: Option<Instant>,
    /// When the question was asked that brought the kept list.
    listed_at: Option<Instant>,
    /// After a failed question the last list still routes until then, so that it is not asked
    /// again with every look.
    routes_until: Option<Instant>,
    /// That question failed only after a while. Another one could hold its caller up as long, so
    /// there is no extra question until then.
    silent: bool,
    /// The last question, if it failed: when, and with which message.
    failed: Option<(Instant, String)>,
    /// Extra questions asked for a kernel or machine Cloud does not list online, and since when.
    missing: BTreeMap<String, (Instant, u8)>,
    /// Questions asked from the ordered starts' own share, and since when.
    starts: Option<(Instant, u8)>,
}

#[derive(Default)]
pub(super) struct Grants {
    grants: BTreeMap<Grant, (i64, String)>,
    /// Grant questions that failed: when, and with which message. `None` is a Cloud that did not
    /// answer; a refusal it did answer belongs to the grant it refused.
    failed: BTreeMap<Option<Grant>, (Instant, String)>,
}

/// A machine that stays off costs this many extra questions a minute; between them the ordinary
/// list, renewed every heartbeat, still finds it.
const MISSING_QUESTIONS: u8 = 5;
const MISSING_WINDOW: Duration = Duration::from_secs(60);
const MISSING_QUESTION_GAP: Duration = Duration::from_secs(1);
/// What all ordered starts of the enrollment together may ask in such a minute besides.
const START_QUESTIONS: u8 = 6;

impl Discovery {
    /// A kept list without `wanted` is no answer: the machine may have connected since. Ask
    /// Cloud again, at most once a second for the whole enrollment and `MISSING_QUESTIONS`
    /// times a minute for `wanted`; never while Cloud's 429 wait runs. The count starts again
    /// when Cloud lists `wanted` online.
    pub fn ask_again_for(&mut self, wanted: &str, common: &Common) -> bool {
        let too_soon = self
            .asked_at
            .is_some_and(|at| at.elapsed() < MISSING_QUESTION_GAP);
        if too_soon || self.after_silence() || common.admit().is_err() {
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

    /// How long until a look for `wanted` asks Cloud again: with an extra question if one is left,
    /// else when the kept list ends. `None` while a silent Cloud or its 429 keeps everyone from
    /// asking.
    pub fn next_question_for(&self, wanted: &str, common: &Common) -> Option<Duration> {
        if self.after_silence() || common.admit().is_err() {
            return None;
        }
        let listed = self.directory.as_ref()?.0;
        let ends = self.routes_until.map_or(listed, |until| until.max(listed));
        let kept = ends.saturating_duration_since(Instant::now());
        Some(kept.min(self.extra_question_for(wanted, common).unwrap_or(kept)))
    }

    /// How long until a look for `wanted` may ask an extra question, at most the gap of one
    /// second. `None` if there is none now: used up, a silent Cloud or its 429.
    pub fn extra_question_for(&self, wanted: &str, common: &Common) -> Option<Duration> {
        let used_up = self.missing.get(wanted).is_some_and(|(since, asked)| {
            since.elapsed() < MISSING_WINDOW && *asked >= MISSING_QUESTIONS
        });
        if used_up || self.after_silence() || common.admit().is_err() {
            return None;
        }
        Some(MISSING_QUESTION_GAP.saturating_sub(self.asked_at?.elapsed()))
    }

    /// How long until a start ordered at `since` may ask for `wanted` from the starts' own share,
    /// which agents that keep trying cannot use up. `None` if it needs no question of its own (the
    /// list has `wanted`, or was listed since `since`: starts that wait together share one
    /// question) or may not ask: the share is used up, Cloud stayed silent, or Cloud's 429.
    pub fn start_question_in(
        &self,
        wanted: &str,
        since: Instant,
        common: &Common,
    ) -> Option<Duration> {
        let used_up = self.starts.is_some_and(|(from, asked)| {
            from.elapsed() < MISSING_WINDOW && asked >= START_QUESTIONS
        });
        if used_up
            || self.after_silence()
            || common.silent()
            || self.listed_since(since)
            || self.holds(wanted)
            || common.admit().is_err()
        {
            return None;
        }
        Some(MISSING_QUESTION_GAP.saturating_sub(self.asked_at?.elapsed()))
    }

    /// Takes one question from the starts' own share, if `start_question_in` allows one now.
    pub fn ask_for_start(&mut self, wanted: &str, since: Instant, common: &Common) -> bool {
        if self.start_question_in(wanted, since, common) != Some(Duration::ZERO) {
            return false;
        }
        let now = Instant::now();
        let (from, asked) = self.starts.get_or_insert((now, 0));
        if from.elapsed() >= MISSING_WINDOW {
            (*from, *asked) = (now, 0);
        }
        *asked += 1;
        true
    }

    /// Whether the last list still routes because of a failed question.
    pub fn after_failure(&self) -> bool {
        self.routes_until
            .is_some_and(|until| until > Instant::now())
    }

    fn after_silence(&self) -> bool {
        self.silent && self.after_failure()
    }

    /// Whether the kept list is the answer to a question from after `since`.
    pub fn listed_since(&self, since: Instant) -> bool {
        self.listed_at.is_some_and(|at| at >= since)
    }

    /// Whether a question from after `since` failed and none was answered since then.
    pub fn failed_since(&self, since: Instant) -> bool {
        self.after_failure() && self.asked_at.is_some_and(|at| at >= since)
    }

    pub fn holds(&self, wanted: &str) -> bool {
        self.directory
            .as_ref()
            .is_some_and(|(_, directory)| directory.holds(wanted))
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
        self.listed_at = self.asked_at;
        self.routes_until = None;
    }

    /// The last question failed: the last list routes until `until`.
    pub fn route_on(&mut self, until: Instant) {
        self.routes_until = Some(until);
        self.silent = self
            .asked_at
            .is_some_and(|at| at.elapsed() >= MISSING_QUESTION_GAP);
    }
}

/// Cloud gave no answer for so long that another question could hold its caller up as long again.
pub(super) fn went_unanswered(error: &DaemonError, took: Duration) -> bool {
    took >= MISSING_QUESTION_GAP
        && matches!(
            error,
            DaemonError::LocalTransport {
                operation: "cloud relay request",
                message,
            } if !message.starts_with("cloud relay request failed with ")
        )
}

impl Common {
    fn known(&self) -> std::sync::MutexGuard<'_, Known> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn listed(&self, linked: BTreeSet<String>) {
        let mut known = self.known();
        known.linked = Some(linked);
        known.silent_until = None;
    }

    /// Whoever looks for a kernel that Cloud does not list online need not ask a silent Cloud
    /// again for each step. It holds nobody else's question back.
    pub fn silent(&self) -> bool {
        self.known()
            .silent_until
            .is_some_and(|until| until > Instant::now())
    }

    /// A question asked at `asked_at` failed with `error`.
    pub fn unanswered(&self, asked_at: Instant, error: &DaemonError) {
        if went_unanswered(error, asked_at.elapsed()) {
            self.known().silent_until = Some(Instant::now() + super::authorization::KEPT);
        }
    }

    /// `targets` without the kernels that a newer list no longer links: that list may have come
    /// while the caller waited for its grant.
    fn still_linked(&self, mut targets: BTreeSet<String>) -> BTreeSet<String> {
        if let Some(linked) = &self.known().linked {
            targets.retain(|target| linked.contains(target));
        }
        targets
    }

    pub fn admit(&self) -> Result<(), DaemonError> {
        let retry_at = self.known().retry_at;
        if let Some(at) = retry_at {
            let wait = at.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                return Err(DaemonError::CloudDiscoveryLimited {
                    seconds: wait.as_secs_f64().ceil() as u64,
                });
            }
        }
        Ok(())
    }

    pub fn failure(&self, error: DaemonError) -> DaemonError {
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
        let until = Instant::now() + wait;
        let mut known = self.known();
        // A list question and a grant question can be out together; the longer wait counts.
        known.retry_at = known.retry_at.max(Some(until));
        drop(known);
        crate::logging::warn_with_fields(
            "daemon.relay_discovery",
            "Cloud rate limited relay discovery (HTTP 429)",
            serde_json::json!({"retry_after_seconds":wait.as_secs()}),
        );
        DaemonError::CloudDiscoveryLimited {
            seconds: wait.as_secs(),
        }
    }
}

impl Grants {
    /// The failure of a grant question that was still running at `waiting_since`. It never says
    /// that anything is allowed: a Cloud that did not answer fails everyone who waited, a refusal
    /// only those who waited for exactly the refused grant. Whoever comes later asks Cloud.
    fn failed_while_waiting(&self, scope: &Grant, waiting_since: Instant) -> Option<DaemonError> {
        [None, Some(scope.clone())]
            .iter()
            .filter_map(|refused| self.failed.get(refused))
            .find(|(at, _)| *at >= waiting_since)
            .map(|(_, message)| DaemonError::LocalTransport {
                operation: "cloud relay request",
                message: message.clone(),
            })
    }

    fn refused(&mut self, scope: Grant, error: &DaemonError) {
        // Cloud's 429 is `CloudDiscoveryLimited` by now; `admit` answers everyone with it.
        let DaemonError::LocalTransport {
            operation: "cloud relay request",
            message,
        } = error
        else {
            return;
        };
        let of = message
            .starts_with("cloud relay request failed with ")
            .then_some(scope);
        if self.failed.len() >= 64 {
            self.failed.clear();
        }
        self.failed.insert(of, (Instant::now(), message.clone()));
    }

    /// The grant for `targets` that is still good, without a question to Cloud.
    pub fn kept(
        &mut self,
        daemon: &str,
        targets: Option<BTreeSet<String>>,
        common: &Common,
    ) -> Result<String, Grant> {
        let now = chrono::Utc::now().timestamp_millis();
        // Leave one heartbeat for clock skew and admission at the relay.
        let admit_by = now + crate::config::DEFAULT_RELAY_HEARTBEAT_MS as i64;
        self.grants.retain(|_, (until, _)| *until > admit_by);
        let targets = targets.map(|targets| common.still_linked(targets));
        let scope = (daemon.to_owned(), targets);
        match self.grants.get(&scope) {
            Some((_, token)) => Ok(token.clone()),
            None => Err(scope),
        }
    }

    pub async fn token(
        &mut self,
        profile: &PersistedCloudRelayProfile,
        daemon: &str,
        targets: Option<BTreeSet<String>>,
        common: &Common,
        waiting_since: Instant,
    ) -> Result<String, DaemonError> {
        let scope = match self.kept(daemon, targets, common) {
            Ok(token) => return Ok(token),
            Err(scope) => scope,
        };
        common.admit()?;
        if let Some(error) = self.failed_while_waiting(&scope, waiting_since) {
            return Err(error);
        }
        let asked_at = Instant::now();
        let grant = match issue_cloud_relay_inventory_discovery_token(
            profile,
            daemon,
            scope.1.as_ref().map(|ids| ids.iter().cloned().collect()),
        )
        .await
        {
            Ok(grant) => grant,
            Err(error) => {
                common.unanswered(asked_at, &error);
                let error = common.failure(error);
                self.refused(scope, &error);
                return Err(error);
            }
        };
        common.known().silent_until = None;
        if let Ok(expiry) = chrono::DateTime::parse_from_rfc3339(&grant.expires_at) {
            self.grants
                .insert(scope, (expiry.timestamp_millis(), grant.token.clone()));
        }
        Ok(grant.token)
    }
}
