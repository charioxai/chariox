//! A Move requested while the agent's turn runs waits for the turn instead of interrupting it.
//! The kernel owns the wait: it is not journaled, so a restart ends it, and a client that is gone does not.
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

pub(crate) fn wait_key(session_id: &str, agent_id: &str) -> String {
    format!("{session_id}:{agent_id}")
}

#[derive(Clone, Default)]
pub(crate) struct WaitingMoves(Arc<Mutex<Waits>>);

#[derive(Default)]
struct Waits {
    next: u64,
    by_key: BTreeMap<String, WaitEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MoveClaimKind {
    Deferred,
    Immediate,
}

enum WaitKind {
    Deferred { status_generation: u64 },
    Immediate,
}

impl WaitKind {
    fn claim_kind(&self) -> MoveClaimKind {
        match self {
            Self::Deferred { .. } => MoveClaimKind::Deferred,
            Self::Immediate => MoveClaimKind::Immediate,
        }
    }
}

struct WaitEntry {
    id: u64,
    kind: WaitKind,
}

/// Held by the task that waits; dropping it ends the wait.
pub(crate) struct MoveWait {
    moves: WaitingMoves,
    key: String,
    id: u64,
    status_generation: u64,
}

/// Held by an immediate Move from admission through settlement so deferred admission and
/// immediate admission share one atomic per-agent claim.
pub(crate) struct ImmediateMoveClaim {
    moves: WaitingMoves,
    key: String,
    id: u64,
}

impl WaitingMoves {
    fn lock(&self) -> std::sync::MutexGuard<'_, Waits> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Err(existing_kind) when this agent already has a Move waiting or in progress.
    pub(crate) fn begin(
        &self,
        key: String,
        status_generation: u64,
    ) -> Result<MoveWait, MoveClaimKind> {
        let mut waits = self.lock();
        if let Some(existing) = waits.by_key.get(&key) {
            return Err(existing.kind.claim_kind());
        }
        waits.next += 1;
        let id = waits.next;
        waits.by_key.insert(
            key.clone(),
            WaitEntry {
                id,
                kind: WaitKind::Deferred { status_generation },
            },
        );
        Ok(MoveWait {
            moves: self.clone(),
            key,
            id,
            status_generation,
        })
    }

    /// Atomically claims the agent for an immediate Move; fails (`Err(existing_kind)`) if a
    /// deferred Move wait or another immediate Move already owns the agent.
    pub(crate) fn begin_immediate(&self, key: String) -> Result<ImmediateMoveClaim, MoveClaimKind> {
        let mut waits = self.lock();
        if let Some(existing) = waits.by_key.get(&key) {
            return Err(existing.kind.claim_kind());
        }
        waits.next += 1;
        let id = waits.next;
        waits.by_key.insert(
            key.clone(),
            WaitEntry {
                id,
                kind: WaitKind::Immediate,
            },
        );
        Ok(ImmediateMoveClaim {
            moves: self.clone(),
            key,
            id,
        })
    }

    /// True when this agent has an active deferred Move wait fencing prompt dispatch.
    pub(crate) fn contains(&self, key: &str) -> bool {
        self.lock()
            .by_key
            .get(key)
            .is_some_and(|entry| matches!(entry.kind, WaitKind::Deferred { .. }))
    }

    /// Returns the kind of active Move claim on this agent, if any.
    pub(crate) fn active_claim_kind(&self, key: &str) -> Option<MoveClaimKind> {
        self.lock()
            .by_key
            .get(key)
            .map(|entry| entry.kind.claim_kind())
    }

    /// True when this agent has any active Move claim (deferred wait or immediate Move).
    pub(crate) fn has_active_claim(&self, key: &str) -> bool {
        self.active_claim_kind(key).is_some()
    }

    /// True when a waiting Move was cancelled.
    #[cfg(test)]
    pub(crate) fn cancel(&self, key: &str) -> bool {
        self.cancel_with_generation(key).is_some()
    }

    /// Returns the cancelled wait's status generation when a waiting Move was cancelled.
    /// Never cancels an active immediate Move claim (those are serialized under the operation lock).
    pub(crate) fn cancel_with_generation(&self, key: &str) -> Option<u64> {
        let mut waits = self.lock();
        if !waits
            .by_key
            .get(key)
            .is_some_and(|entry| matches!(entry.kind, WaitKind::Deferred { .. }))
        {
            return None;
        }
        waits.by_key.remove(key).and_then(|entry| match entry.kind {
            WaitKind::Deferred { status_generation } => Some(status_generation),
            WaitKind::Immediate => None,
        })
    }
}

impl Drop for ImmediateMoveClaim {
    fn drop(&mut self) {
        let mut waits = self.moves.lock();
        if waits.by_key.get(&self.key).map(|entry| entry.id) == Some(self.id) {
            waits.by_key.remove(&self.key);
        }
    }
}

impl MoveWait {
    pub(crate) fn status_generation(&self) -> u64 {
        self.status_generation
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.moves
            .lock()
            .by_key
            .get(&self.key)
            .map(|entry| entry.id)
            != Some(self.id)
    }

    /// Ends the wait so the Move can start; false when it was cancelled first.
    pub(crate) fn finish(&self) -> bool {
        let mut waits = self.moves.lock();
        if waits.by_key.get(&self.key).map(|entry| entry.id) == Some(self.id) {
            waits.by_key.remove(&self.key);
            return true;
        }
        false
    }
}

impl Drop for MoveWait {
    fn drop(&mut self) {
        // A newer wait for the same agent keeps its own entry.
        let mut waits = self.moves.lock();
        if waits.by_key.get(&self.key).map(|entry| entry.id) == Some(self.id) {
            waits.by_key.remove(&self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_is_unique_cancellable_and_ends_with_its_request() {
        let waiting = WaitingMoves::default();
        let wait = waiting.begin("home:room:agent".into(), 11).unwrap();
        assert_eq!(wait.status_generation(), 11);
        assert_eq!(
            waiting.begin("home:room:agent".into(), 12).err(),
            Some(MoveClaimKind::Deferred)
        );
        assert!(!wait.cancelled());
        assert_eq!(waiting.cancel_with_generation("home:room:agent"), Some(11));
        assert!(wait.cancelled());
        assert_eq!(waiting.cancel_with_generation("home:room:agent"), None);
        let newer = waiting.begin("home:room:agent".into(), 13).unwrap();
        drop(wait);
        assert!(
            !newer.cancelled(),
            "an ended wait must not cancel the one that replaced it"
        );
        drop(newer);
        assert!(waiting.begin("home:room:agent".into(), 14).is_ok());
    }
}
