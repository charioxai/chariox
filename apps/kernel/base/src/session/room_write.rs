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
pub(super) struct RoomWriters(Mutex<BTreeMap<String, Weak<Mutex<()>>>>);

impl RoomWriters {
    fn writer(&self, id: &str) -> Arc<Mutex<()>> {
        let mut writers = self.0.lock().expect("Room writer index poisoned");
        if let Some(writer) = writers.get(id).and_then(Weak::upgrade) {
            return writer;
        }
        writers.retain(|_, entry| entry.strong_count() != 0);
        let writer = Arc::new(Mutex::new(()));
        writers.insert(id.to_owned(), Arc::downgrade(&writer));
        writer
    }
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
        let _guard = crate::runtime::checked_lock::lock_watched("room_write", &writer)
            .expect("Room writer poisoned");
        write()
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
