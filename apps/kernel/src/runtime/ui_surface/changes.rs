//! C1: what changed on a surface, built in the kernel. The client pushes its whole state with a rising revision; each
//! newer state is compared with the one before it, key by key at the top level. Bounds as for App views
//! (docs/APPS_V2_CONTRACTS.md §8): 16 KiB per change, 256 kept.

use std::collections::VecDeque;
use std::future::Future;
use std::time::Duration;

use serde_json::{json, Map, Value};

use super::{gone, refusal, Surface, UiSurfaceError, UiSurfaces};

const CHANGE_LIMIT: usize = 16 * 1024;
const KEPT: usize = 256;
/// The longest `ui changes` waits for the next change, in ms.
pub(crate) const MAX_WAIT_MS: u64 = 30_000;

#[derive(Default)]
pub(super) struct ChangeLog {
    changes: VecDeque<(u64, Value)>,
    /// The newest revision whose change is no longer kept (evicted, or over the limit): a read from before it is
    /// answered with the whole state.
    floor: u64,
}

impl ChangeLog {
    /// Records the change from `before` to `after`, the state at `revision`. Whether anything changed.
    pub(super) fn record(&mut self, revision: u64, before: &Value, after: &Value) -> bool {
        let (Some(before), Some(after)) = (before.as_object(), after.as_object()) else {
            return false;
        };
        let changed: Map<String, Value> = after
            .iter()
            .filter(|(key, value)| before.get(*key) != Some(*value))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let removed: Vec<&String> = before
            .keys()
            .filter(|key| !after.contains_key(*key))
            .collect();
        if changed.is_empty() && removed.is_empty() {
            return false;
        }
        let change = json!({"revision": revision, "changed": changed, "removed": removed});
        if serde_json::to_vec(&change).map_or(usize::MAX, |bytes| bytes.len()) > CHANGE_LIMIT {
            self.changes.clear();
            self.floor = revision;
            return true;
        }
        self.changes.push_back((revision, change));
        if self.changes.len() > KEPT {
            if let Some((evicted, _)) = self.changes.pop_front() {
                self.floor = evicted;
            }
        }
        true
    }

    /// The changes after `since`, or none when they are not all kept or `since` is past the surface's `revision`
    /// (a revision of another tab, or of an earlier registration).
    fn since(&self, since: u64, revision: u64) -> Option<Vec<Value>> {
        if since < self.floor || since > revision {
            return None;
        }
        Some(
            self.changes
                .iter()
                .filter(|(at, _)| *at > since)
                .map(|(_, change)| change.clone())
                .collect(),
        )
    }
}

fn answer(surface: &Surface, changes: Option<Vec<Value>>) -> Value {
    let mut answer = json!({
        "client": surface.client.id,
        "name": surface.name,
        "kind": surface.kind,
        "revision": surface.revision,
    });
    match changes {
        Some(changes) => {
            answer["reset"] = json!(false);
            answer["changes"] = json!(changes);
        }
        None => {
            answer["reset"] = json!(true);
            answer["state"] = surface.state.clone();
        }
    }
    answer
}

impl UiSurfaces {
    /// `ui changes`: the surface's changes after `since`, else its whole state with `reset: true`. With none
    /// yet, waits up to `wait` (at most `MAX_WAIT_MS`) for the next, ending early if `cancelled` resolves.
    /// It runs nothing on the screen, so it waits outside the surface's queue.
    pub(crate) async fn changes(
        &self,
        surface_id: &str,
        since: u64,
        wait: Duration,
        cancelled: impl Future<Output = ()>,
    ) -> Result<Value, UiSurfaceError> {
        let until = tokio::time::Instant::now() + wait.min(Duration::from_millis(MAX_WAIT_MS));
        tokio::pin!(cancelled);
        // Subscribed before the first look, so a change between the look and the wait still wakes it.
        let mut changed = {
            let registry = self.lock();
            let (_, surface) = registry.surface(surface_id).ok_or_else(gone)?;
            surface.changed.subscribe()
        };
        loop {
            {
                let registry = self.lock();
                let (_, surface) = registry.surface(surface_id).ok_or_else(gone)?;
                let changes = surface.changes.since(since, surface.revision);
                if changes.as_ref().is_none_or(|changes| !changes.is_empty())
                    || tokio::time::Instant::now() >= until
                {
                    return Ok(answer(surface, changes));
                }
            }
            // The sender ends with its surface (closed, reloaded, registered again).
            tokio::select! {
                biased;
                _ = &mut cancelled => {
                    return Err(refusal(
                        "CANCELLED",
                        "your turn was stopped; this wait was cancelled",
                    ));
                }
                result = tokio::time::timeout_at(until, changed.changed()) => {
                    if let Ok(Err(_)) = result {
                        return Err(gone());
                    }
                }
            }
        }
    }
}
