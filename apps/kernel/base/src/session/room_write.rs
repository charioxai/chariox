// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! One writer for each Room. Readers and writers of other Rooms never wait
//! for serialization or disk I/O under the session index lock.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, Weak};

use super::{RuntimeSession, SessionService, SessionStateStore};
use crate::agent::AgentServiceStore;
use crate::durable_state::room_records::RoomRecord;
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::provider::ExternalProviderImportMetadata;

#[derive(Debug, Default)]
struct RoomPublicationState {
    next_token: u64,
    /// Synchronous commit-to-publish sections (`write_room`, `enroll_owners`,
    /// and the durable commit step of `close_room`), mapped to the highest
    /// committed sequence observed before submission. Every event committed by
    /// the section has `event_sequence > pre_commit_sequence`.
    publishing: BTreeMap<u64, u64>,
    /// Asynchronous post-commit teardown (`ClosingRoom` for End/Delete),
    /// mapped to the exact sequence strictly before `session.ended` / `session.deleted`.
    closing: BTreeMap<u64, u64>,
}

#[derive(Debug, Default)]
pub(super) struct RoomWriters {
    writers: Mutex<BTreeMap<String, Weak<Mutex<bool>>>>,
    publications: Mutex<RoomPublicationState>,
    published: Condvar,
}

impl RoomWriters {
    fn writer(&self, id: &str) -> Arc<Mutex<bool>> {
        let mut writers = self.writers.lock().expect("Room writer index poisoned");
        if let Some(writer) = writers.get(id).and_then(Weak::upgrade) {
            return writer;
        }
        writers.retain(|_, entry| entry.strong_count() != 0);
        let writer = Arc::new(Mutex::new(false));
        writers.insert(id.to_owned(), Arc::downgrade(&writer));
        writer
    }
}

pub(crate) struct RoomPublicationGuard {
    writers: Arc<RoomWriters>,
    token: Option<u64>,
}

impl RoomPublicationGuard {
    fn into_closing(mut self, committed_sequence: u64) -> ClosingPublicationGuard {
        let token = self.token.take().expect("Room publication guard active");
        let safe_before = committed_sequence.saturating_sub(1);
        let mut state = self
            .writers
            .publications
            .lock()
            .expect("Room publication tracker poisoned");
        state.publishing.remove(&token);
        state.closing.insert(token, safe_before);
        self.writers.published.notify_all();
        ClosingPublicationGuard {
            writers: Arc::clone(&self.writers),
            token,
        }
    }
}

impl Drop for RoomPublicationGuard {
    fn drop(&mut self) {
        let Some(token) = self.token.take() else {
            return;
        };
        let mut state = self
            .writers
            .publications
            .lock()
            .expect("Room publication tracker poisoned");
        state.publishing.remove(&token);
        self.writers.published.notify_all();
    }
}

struct ClosingPublicationGuard {
    writers: Arc<RoomWriters>,
    token: u64,
}

impl Drop for ClosingPublicationGuard {
    fn drop(&mut self) {
        let mut state = self
            .writers
            .publications
            .lock()
            .expect("Room publication tracker poisoned");
        state.closing.remove(&self.token);
        self.writers.published.notify_all();
    }
}

/// End and Delete do asynchronous cleanup after their durable commit.
/// Fence new writes without keeping a thread lock across an await.
#[must_use]
pub struct ClosingRoom {
    rooms: SessionStateStore,
    id: String,
    writer: Arc<Mutex<bool>>,
    deleted: bool,
    publication: Option<ClosingPublicationGuard>,
}

impl Drop for ClosingRoom {
    fn drop(&mut self) {
        let mut closing = self.writer.lock().expect("Room writer poisoned");
        // Even cancellation during cleanup cannot make the active copy
        // authoritative again. A closed Room reads from its archived record.
        if self
            .rooms
            .with_live_session(&self.id, |room| {
                self.deleted || room.status() != super::SessionStatus::Ended
            })
            .unwrap_or(false)
        {
            self.rooms.remove_restored_session(&self.id);
        }
        *closing = false;
        drop(closing);
        drop(self.publication.take());
    }
}

fn lock_open<'a>(
    id: &str,
    writer: &'a Mutex<bool>,
) -> Result<std::sync::MutexGuard<'a, bool>, DaemonError> {
    let guard = crate::runtime::checked_lock::lock_watched("room_write", writer)
        .expect("Room writer poisoned");
    if *guard {
        return Err(DaemonError::SessionOperationNotAllowed {
            session_id: id.to_owned(),
            status: super::SessionStatus::Ended,
            operation: "change a closing Room",
        });
    }
    Ok(guard)
}

pub enum RoomUpdate<'a> {
    Change(&'a str),
    Restore(&'a str, &'a AgentServiceStore),
    Import(
        &'a AgentServiceStore,
        &'a str,
        &'a ExternalProviderImportMetadata,
    ),
    Task(&'a str),
    SettledFiring(&'a str),
}

#[derive(serde::Serialize)]
struct RoomPayload<'a> {
    session: &'a RuntimeSession,
    reason: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_private_states: Option<Vec<super::DurablePromptPrivateState>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    settled_trigger_prompt_id: Option<&'a str>,
}

impl SessionStateStore {
    /// Acquire before reading the Room or taking the session index lock.
    /// No async work or nested Room writes inside this critical section.
    pub fn with_room_writer<T>(
        &self,
        id: &str,
        write: impl FnOnce() -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        let writer = self.room_writers.writer(id);
        let _guard = lock_open(id, &writer)?;
        write()
    }

    /// The owner change is a single transaction spanning several Rooms.
    /// Always acquire its locks in Room ID order before taking the index.
    pub(crate) fn with_room_writers<T>(
        &self,
        ids: &std::collections::BTreeSet<String>,
        write: impl FnOnce() -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        let writers = ids
            .iter()
            .map(|id| self.room_writers.writer(id))
            .collect::<Vec<_>>();
        let _guards = ids
            .iter()
            .zip(&writers)
            .map(|(id, writer)| lock_open(id, writer))
            .collect::<Result<Vec<_>, _>>()?;
        write()
    }

    /// Records that a Room commit is in flight so checkpoint capture waits
    /// until the Room and any companion agents are published in memory, without
    /// blocking other Rooms.
    pub(crate) fn begin_room_publication(
        &self,
        store: &DurableKernelStateStore,
    ) -> RoomPublicationGuard {
        let pre_commit_sequence = store.committed_event_sequence();
        let mut state = self
            .room_writers
            .publications
            .lock()
            .expect("Room publication tracker poisoned");
        state.next_token = state.next_token.wrapping_add(1);
        let token = state.next_token;
        state.publishing.insert(token, pre_commit_sequence);
        RoomPublicationGuard {
            writers: Arc::clone(&self.room_writers),
            token: Some(token),
        }
    }

    /// Waits for synchronous Room commits that may be included in `sequence`
    /// to finish publishing their in-memory Room and companion-agent state.
    /// Returns the highest sequence `<= sequence` safe to checkpoint (capped
    /// below any asynchronously closing Room whose teardown is still in flight).
    pub(crate) fn wait_for_room_publications_through(&self, sequence: u64) -> u64 {
        let mut state = self
            .room_writers
            .publications
            .lock()
            .expect("Room publication tracker poisoned");
        loop {
            let safe_sequence = state
                .closing
                .values()
                .copied()
                .min()
                .map_or(sequence, |closing_cap| sequence.min(closing_cap));
            let pending = state
                .publishing
                .values()
                .any(|&pre_commit_seq| pre_commit_seq < safe_sequence);
            if !pending {
                return safe_sequence;
            }
            state = self
                .room_writers
                .published
                .wait(state)
                .expect("Room publication tracker poisoned");
        }
    }

    fn close_room<T>(
        &self,
        store: &DurableKernelStateStore,
        id: &str,
        deleted: bool,
        save: impl FnOnce() -> Result<(T, u64), DaemonError>,
    ) -> Result<(ClosingRoom, T), DaemonError> {
        let writer = self.room_writers.writer(id);
        let mut closing = lock_open(id, &writer)?;
        let publication = self.begin_room_publication(store);
        let (result, committed_sequence) = save()?;
        *closing = true;
        let publication = publication.into_closing(committed_sequence);
        drop(closing);
        Ok((
            ClosingRoom {
                rooms: self.clone(),
                id: id.to_owned(),
                writer,
                deleted,
                publication: Some(publication),
            },
            result,
        ))
    }

    pub fn change_room<T>(
        &self,
        store: &DurableKernelStateStore,
        id: &str,
        reason: &str,
        change: impl FnOnce(&mut SessionService) -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        self.write_room(
            store,
            id,
            RoomUpdate::Change(reason),
            |sessions| change(sessions).map(Some),
            |_| Ok(()),
        )
        .map(|result| result.expect("a required Room change always produces a result"))
    }

    /// Keep a private candidate until the writer confirms it. The caller can
    /// enrich the durable snapshot, but cannot supply an old Room to save.
    pub fn write_room<T>(
        &self,
        store: &DurableKernelStateStore,
        id: &str,
        update: RoomUpdate<'_>,
        change: impl FnOnce(&mut SessionService) -> Result<Option<T>, DaemonError>,
        project: impl FnOnce(&mut RuntimeSession) -> Result<(), DaemonError>,
    ) -> Result<Option<T>, DaemonError> {
        self.with_room_writer(id, || {
            let Some((before, next, result)) = self.write().stage_room(id, change)? else {
                return Ok(None);
            };
            let _publication = self.begin_room_publication(store);
            let saved = (|| {
                if before.status() == super::SessionStatus::Ended
                    && !matches!(update, RoomUpdate::Restore(..))
                {
                    return Err(DaemonError::SessionOperationNotAllowed {
                        session_id: id.into(),
                        status: before.status(),
                        operation: "change an ended Room",
                    });
                }
                let mut session = next.durable_runtime_snapshot();
                project(&mut session)?;
                let payload = RoomPayload {
                    session: &session,
                    reason: match update {
                        RoomUpdate::Change(reason)
                        | RoomUpdate::Task(reason)
                        | RoomUpdate::Restore(reason, _) => reason,
                        RoomUpdate::SettledFiring(_) => "agent_trigger_fired",
                        RoomUpdate::Import(..) => "external_provider_import",
                    },
                    prompt_private_states: matches!(update, RoomUpdate::Task(_))
                        .then(|| session.durable_prompt_private_states()),
                    settled_trigger_prompt_id: match update {
                        RoomUpdate::SettledFiring(id) => Some(id),
                        _ => None,
                    },
                };
                let mut records = vec![RoomRecord::new("session.updated", id, &payload)?];
                match update {
                    RoomUpdate::Restore(source, _) => {
                        for agent in session.agents() {
                            records.push(RoomRecord::new(
                                "agent.updated",
                                agent.id(),
                                &serde_json::json!({"agent":agent,"source":source}),
                            )?);
                        }
                    }
                    RoomUpdate::Import(agents, agent_id, import) => {
                        let mut agent = agents.get_agent(agent_id)?;
                        if agent.session_id() != id {
                            return Err(DaemonError::AgentNotFound {
                                agent_id: agent_id.to_owned(),
                            });
                        }
                        agent.set_external_provider_import(Some(import.clone()));
                        records.push(RoomRecord::new(
                            "agent.updated",
                            agent_id,
                            &serde_json::json!({"agent":agent}),
                        )?);
                    }
                    _ => {}
                }
                store.append_room_records(records)
            })();
            #[cfg(any(test, feature = "test-support"))]
            if saved.is_ok() {
                room_write_hook::run_after_commit(id);
            }
            self.write().finish_room(&before, next, saved.is_ok())?;
            saved?;
            #[cfg(any(test, feature = "test-support"))]
            if matches!(update, RoomUpdate::Restore(..) | RoomUpdate::Import(..)) {
                room_write_hook::run_before_companion_publish(id);
            }
            match update {
                RoomUpdate::Restore(_, agents) => {
                    for agent in before.agents() {
                        agents.restore_agent(agent.clone());
                    }
                }
                RoomUpdate::Import(agents, agent_id, import) => {
                    agents.set_external_provider_import(agent_id, Some(import.clone()))?;
                }
                _ => {}
            }
            Ok(Some(result))
        })
    }
}

impl SessionStateStore {
    pub fn save_created_room(
        &self,
        store: &DurableKernelStateStore,
        id: &str,
        agents: &AgentServiceStore,
        default_agent: Option<&str>,
        project: Option<&super::RuntimeProject>,
    ) -> Result<RuntimeSession, DaemonError> {
        self.with_room_writer(id, || {
            let mut session = self.get_session(id)?;
            if session.status() == super::SessionStatus::Ended {
                return Err(DaemonError::SessionOperationNotAllowed {
                    session_id: id.into(),
                    status: session.status(),
                    operation: "publish a new Room",
                });
            }
            session.set_agents(agents.get_session_agents(id));
            let mut payload = serde_json::json!({"session":&session});
            if let Some(agent) = default_agent {
                payload["default_agent"] = serde_json::json!(agents.get_agent(agent)?);
            }
            if let Some(project) = project {
                payload["project"] = serde_json::json!(project);
            }
            store.append_event("session.created", Some(id.to_owned()), payload)?;
            Ok(session)
        })
    }

    pub fn save_ended_room<T>(
        &self,
        store: &DurableKernelStateStore,
        id: &str,
        prepare: impl FnOnce(
            RuntimeSession,
        ) -> Result<(RuntimeSession, serde_json::Value, T), DaemonError>,
    ) -> Result<(ClosingRoom, T), DaemonError> {
        self.close_room(store, id, false, || {
            let (ended, mut payload, result) = prepare(self.get_session(id)?)?;
            if ended.id() != id || ended.status() != super::SessionStatus::Ended {
                return Err(DaemonError::InternalInvariant {
                    operation: "end Room",
                    message: "expected the ended Room".into(),
                });
            }
            payload["session"] = serde_json::json!(ended.durable_runtime_snapshot());
            let event = store.append_event("session.ended", Some(id.into()), payload)?;
            Ok((result, event.sequence))
        })
    }

    pub fn save_deleted_room<T>(
        &self,
        store: &DurableKernelStateStore,
        id: &str,
        keep_words: bool,
        prepare: impl FnOnce(RuntimeSession) -> Result<(RuntimeSession, T), DaemonError>,
    ) -> Result<(ClosingRoom, T), DaemonError> {
        self.close_room(store, id, true, || {
            let (ended, result) = prepare(self.get_session(id)?)?;
            if ended.id() != id || ended.status() != super::SessionStatus::Ended {
                return Err(DaemonError::InternalInvariant {
                    operation: "delete Room",
                    message: "expected the ended Room".into(),
                });
            }
            let sequence = if keep_words {
                store.persist_session_deleted_keeping_words(&ended, "runtime_delete_session")?
            } else {
                store.persist_session_deleted(&ended, "runtime_delete_session")?
            };
            Ok((result, sequence))
        })
    }

    pub fn save_materialized_room(
        &self,
        store: &DurableKernelStateStore,
        id: &str,
        project: impl FnOnce() -> Result<RuntimeSession, DaemonError>,
    ) -> Result<RuntimeSession, DaemonError> {
        self.with_room_writer(id, || {
            let session = project()?;
            if session.status() == super::SessionStatus::Ended || session.id() != id {
                return Err(DaemonError::SessionOperationNotAllowed {
                    session_id: id.into(),
                    status: session.status(),
                    operation: "materialize publication",
                });
            }
            store.append_event(
                "workflow.publication.materialized",
                Some(id.to_owned()),
                serde_json::json!({"session":&session}),
            )?;
            Ok(session)
        })
    }

    pub(crate) fn save_migrated_room(
        &self,
        store: &DurableKernelStateStore,
        id: &str,
    ) -> Result<RuntimeSession, DaemonError> {
        self.with_room_writer(id, || {
            let session = self.get_session(id)?;
            let payload = serde_json::json!({
                "session": &session,
                "reason": "canonical_workspace_project_migration",
            });
            store.append_event("session.updated", Some(id.into()), payload)?;
            Ok(session)
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod room_write_hook {
    //! Deterministic test hooks between a Room's durable commit and its
    //! in-memory Room and companion-agent publication.
    use std::sync::Mutex;

    type Hook = (String, Box<dyn FnOnce() + Send>);
    static AFTER_COMMIT: Mutex<Vec<Hook>> = Mutex::new(Vec::new());
    static BEFORE_COMPANION_PUBLISH: Mutex<Vec<Hook>> = Mutex::new(Vec::new());

    pub fn after_next_commit(session_id: &str, step: impl FnOnce() + Send + 'static) {
        AFTER_COMMIT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((session_id.to_string(), Box::new(step)));
    }

    pub fn before_next_companion_publish(session_id: &str, step: impl FnOnce() + Send + 'static) {
        BEFORE_COMPANION_PUBLISH
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((session_id.to_string(), Box::new(step)));
    }

    pub(super) fn run_after_commit(session_id: &str) {
        run_hook(&AFTER_COMMIT, session_id);
    }

    pub(super) fn run_before_companion_publish(session_id: &str) {
        run_hook(&BEFORE_COMPANION_PUBLISH, session_id);
    }

    fn run_hook(hooks: &Mutex<Vec<Hook>>, session_id: &str) {
        let step = {
            let mut hooks = hooks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            hooks
                .iter()
                .position(|(hooked, _)| hooked == session_id)
                .map(|index| hooks.remove(index).1)
        };
        if let Some(step) = step {
            step();
        }
    }
}
