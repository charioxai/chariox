// SPDX-License-Identifier: AGPL-3.0-only

//! What this kernel remembers of the requests other kernels sent it, so that a request sent
//! again after a lost link never runs twice.
//!
//! A finished request keeps its key for the whole [`PEER_REPLAY_TTL`]. Its answer is kept while
//! there is room; without it a repeated request is told that it already ran. A request that may
//! run again without harm is remembered only while it runs.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chariox_relay::protocol::EncryptedRelayPayload;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use super::daemon_requests::RelayRequestOutcome;
use super::request_errors::relay_error;
use crate::transport::relay_peer::RelayPeerRequest;

pub(super) const PEER_REPLAY_TTL: Duration = Duration::from_secs(300);
/// The code of a repeated request that ran before and whose answer is no longer kept.
pub(crate) use chariox_kernel_base::boundary_constants::PEER_ANSWER_DROPPED_CODE;
/// The code of a request that was refused before it ran because no record was free for it.
pub(crate) use chariox_kernel_base::boundary_constants::PEER_REPLAY_FULL_CODE;

/// A record without its answer takes about 200 bytes: at most about 25 MiB for one sender.
const MAX_RECORDS: usize = 131_072;
const MAX_ANSWER_BYTES: usize = 32 * 1024 * 1024;

type Digest32 = [u8; 32];

#[derive(Clone)]
pub(super) struct PeerReplayKey {
    sender: Arc<str>,
    digest: Digest32,
    repeatable: bool,
}

impl PeerReplayKey {
    pub(super) fn new(stable_sender_id: &str, request: &EncryptedRelayPayload) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(stable_sender_id.as_bytes());
        for part in [
            &request.sender_public_key,
            &request.nonce,
            &request.ciphertext,
        ] {
            hasher.update(b"\0");
            hasher.update(part.as_bytes());
        }
        Self {
            sender: stable_sender_id.into(),
            digest: hasher.finalize().into(),
            repeatable: false,
        }
    }

    pub(super) fn for_request(mut self, request: &RelayPeerRequest) -> Self {
        self.repeatable = may_run_again(request);
        self
    }
}

/// Requests that change nothing, so a repeated one may simply run again. Every other kind keeps
/// its record: add one here only after reading its handler.
pub(super) fn may_run_again(request: &RelayPeerRequest) -> bool {
    match request {
        // The worker keeps a drained projection until the home acknowledges its sequence, and
        // hands out the same one again until then.
        RelayPeerRequest::DrainLeasedRuntimeProjection { .. }
        | RelayPeerRequest::GetLeasedTurnAccounting { .. }
        | RelayPeerRequest::GetLeasedPromptReceipt { .. }
        | RelayPeerRequest::Ping { .. }
        | RelayPeerRequest::ReadLeasedAgentFile { .. }
        | RelayPeerRequest::StatMachinePath { .. }
        | RelayPeerRequest::ListMachineDirectory { .. }
        | RelayPeerRequest::ReadMachineFile { .. }
        | RelayPeerRequest::GetFileTransfer { .. } => true,
        _ => false,
    }
}

type Answer = watch::Receiver<Option<RelayRequestOutcome>>;

enum Record {
    Running(Answer),
    /// `None`: it ran, its answer was dropped to make room.
    Done(Option<Box<RelayRequestOutcome>>),
}

#[derive(Default)]
struct Sender {
    records: HashMap<Digest32, Record>,
    /// The kept answers by size, so the largest goes first.
    answers: BTreeSet<(usize, Digest32)>,
    answer_bytes: usize,
}

#[allow(clippy::large_enum_variant)] // Matched at once by its caller, never kept.
pub(super) enum Begin {
    Run(watch::Sender<Option<RelayRequestOutcome>>),
    Wait(Answer),
    Answer(RelayRequestOutcome),
}

pub(super) struct PeerReplayRecords {
    senders: HashMap<Arc<str>, Sender>,
    /// Finished records, oldest first; every one is kept equally long.
    expiry: VecDeque<(Instant, Arc<str>, Digest32)>,
    records: usize,
    answer_bytes: usize,
    max_records: usize,
    max_answer_bytes: usize,
}

impl Default for PeerReplayRecords {
    fn default() -> Self {
        Self::with_limits(MAX_RECORDS, MAX_ANSWER_BYTES)
    }
}

impl PeerReplayRecords {
    pub(super) fn with_limits(max_records: usize, max_answer_bytes: usize) -> Self {
        Self {
            senders: HashMap::new(),
            expiry: VecDeque::new(),
            records: 0,
            answer_bytes: 0,
            max_records,
            max_answer_bytes,
        }
    }

    pub(super) fn begin(&mut self, key: &PeerReplayKey, now: Instant) -> Begin {
        self.expire(now);
        let known = self.senders.get(&key.sender);
        match known.and_then(|sender| sender.records.get(&key.digest)) {
            Some(Record::Running(answer)) => return Begin::Wait(answer.clone()),
            Some(Record::Done(Some(outcome))) => return Begin::Answer((**outcome).clone()),
            Some(Record::Done(None)) => {
                return Begin::Answer(refusal(
                    PEER_ANSWER_DROPPED_CODE,
                    "this request already ran and its answer is no longer kept; check its result before asking again",
                    false,
                ))
            }
            None => {}
        }
        let held = known.map_or(0, |sender| sender.records.len());
        if !key.repeatable && self.records >= self.max_records && held >= self.fair_share(held) {
            return Begin::Answer(refusal(
                PEER_REPLAY_FULL_CODE,
                "this machine has too many recent requests from the other machine; it takes new ones again within five minutes",
                true,
            ));
        }
        let (finished, answer) = watch::channel(None);
        self.senders
            .entry(Arc::clone(&key.sender))
            .or_default()
            .records
            .insert(key.digest, Record::Running(answer));
        self.records += 1;
        Begin::Run(finished)
    }

    /// What one sender may hold once the records are used up: the others keep their part.
    fn fair_share(&self, held: usize) -> usize {
        let senders = self.senders.len() + usize::from(held == 0);
        (self.max_records / senders.max(1)).max(1)
    }

    pub(super) fn finish(
        &mut self,
        key: &PeerReplayKey,
        outcome: &RelayRequestOutcome,
        now: Instant,
    ) {
        if key.repeatable {
            self.forget(&key.sender, &key.digest);
            return;
        }
        let Some(sender) = self.senders.get_mut(&key.sender) else {
            return;
        };
        let bytes = outcome_bytes(outcome);
        sender
            .records
            .insert(key.digest, Record::Done(Some(Box::new(outcome.clone()))));
        sender.answers.insert((bytes, key.digest));
        sender.answer_bytes += bytes;
        self.answer_bytes += bytes;
        self.expiry
            .push_back((now + PEER_REPLAY_TTL, Arc::clone(&key.sender), key.digest));
        self.drop_answers();
    }

    /// The request ended without an outcome, so it may run again.
    pub(super) fn abandon(&mut self, key: &PeerReplayKey) {
        let running = self
            .senders
            .get(&key.sender)
            .and_then(|sender| sender.records.get(&key.digest));
        if matches!(running, Some(Record::Running(_))) {
            self.forget(&key.sender, &key.digest);
        }
    }

    /// Makes room at the sender whose answers take the most, its largest first.
    fn drop_answers(&mut self) {
        while self.answer_bytes > self.max_answer_bytes {
            let Some(sender) = self
                .senders
                .values_mut()
                .max_by_key(|sender| sender.answer_bytes)
            else {
                return;
            };
            let Some((bytes, digest)) = sender.answers.pop_last() else {
                return;
            };
            sender.answer_bytes -= bytes;
            self.answer_bytes -= bytes;
            sender.records.insert(digest, Record::Done(None));
        }
    }

    fn expire(&mut self, now: Instant) {
        while self.expiry.front().is_some_and(|(at, ..)| *at <= now) {
            if let Some((_, sender, digest)) = self.expiry.pop_front() {
                self.forget(&sender, &digest);
            }
        }
    }

    fn forget(&mut self, sender_id: &Arc<str>, digest: &Digest32) {
        let Some(sender) = self.senders.get_mut(sender_id) else {
            return;
        };
        let Some(record) = sender.records.remove(digest) else {
            return;
        };
        self.records -= 1;
        if let Record::Done(Some(outcome)) = record {
            let bytes = outcome_bytes(&outcome);
            sender.answers.remove(&(bytes, *digest));
            sender.answer_bytes -= bytes;
            self.answer_bytes -= bytes;
        }
        if sender.records.is_empty() {
            self.senders.remove(sender_id);
        }
    }
}

fn refusal(code: &str, message: &str, retryable: bool) -> RelayRequestOutcome {
    RelayRequestOutcome {
        display_event: None,
        encrypted_response: None,
        error: Some(relay_error(code, message, retryable)),
    }
}

fn outcome_bytes(outcome: &RelayRequestOutcome) -> usize {
    let payload = |payload: &EncryptedRelayPayload| {
        payload.sender_public_key.len() + payload.nonce.len() + payload.ciphertext.len()
    };
    outcome.encrypted_response.as_ref().map_or(0, payload)
        + outcome
            .display_event
            .as_ref()
            .map_or(0, |(_, _, event)| payload(event))
        + outcome
            .error
            .as_ref()
            .map_or(0, |error| error.code.len() + error.message.len())
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests;
