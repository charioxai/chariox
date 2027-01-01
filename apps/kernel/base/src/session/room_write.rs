// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! One writer for each Room. Readers and writers of other Rooms never wait
//! for serialization or disk I/O under the session index lock.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};

use super::{RuntimeSession, SessionService, SessionStateStore};
use crate::agent::AgentServiceStore;
use crate::durable_state::room_records::RoomRecord;
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::provider::ExternalProviderImportMetadata;

#[derive(Debug, Default)]
pub(super) struct RoomWriters(Mutex<BTreeMap<String, Weak<Mutex<bool>>>>);

impl RoomWriters {
    fn writer(&self, id: &str) -> Arc<Mutex<bool>> {
        let mut writers = self.0.lock().expect("Room writer index poisoned");
        if let Some(writer) = writers.get(id).and_then(Weak::upgrade) {
            return writer;
        }
        writers.retain(|_, entry| entry.strong_count() != 0);
        let writer = Arc::new(Mutex::new(false));
        writers.insert(id.to_owned(), Arc::downgrade(&writer));
        writer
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

    fn close_room<T>(
        &self,
        id: &str,
        deleted: bool,
        save: impl FnOnce() -> Result<T, DaemonError>,
    ) -> Result<(ClosingRoom, T), DaemonError> {
        let writer = self.room_writers.writer(id);
        let mut closing = lock_open(id, &writer)?;
        let result = save()?;
        *closing = true;
        drop(closing);
        Ok((
            ClosingRoom {
                rooms: self.clone(),
                id: id.to_owned(),
                writer,
                deleted,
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
            self.write().finish_room(&before, next, saved.is_ok())?;
            saved?;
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
        self.close_room(id, false, || {
            let (ended, mut payload, result) = prepare(self.get_session(id)?)?;
            if ended.id() != id || ended.status() != super::SessionStatus::Ended {
                return Err(DaemonError::InternalInvariant {
                    operation: "end Room",
                    message: "expected the ended Room".into(),
                });
            }
            payload["session"] = serde_json::json!(ended.durable_runtime_snapshot());
            store.append_event("session.ended", Some(id.into()), payload)?;
            Ok(result)
        })
    }

    pub fn save_deleted_room<T>(
        &self,
        store: &DurableKernelStateStore,
        id: &str,
        keep_words: bool,
        prepare: impl FnOnce(RuntimeSession) -> Result<(RuntimeSession, T), DaemonError>,
    ) -> Result<(ClosingRoom, T), DaemonError> {
        self.close_room(id, true, || {
            let (ended, result) = prepare(self.get_session(id)?)?;
            if ended.id() != id || ended.status() != super::SessionStatus::Ended {
                return Err(DaemonError::InternalInvariant {
                    operation: "delete Room",
                    message: "expected the ended Room".into(),
                });
            }
            if keep_words {
                store.persist_session_deleted_keeping_words(&ended, "runtime_delete_session")?;
            } else {
                store.persist_session_deleted(&ended, "runtime_delete_session")?;
            }
            Ok(result)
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
