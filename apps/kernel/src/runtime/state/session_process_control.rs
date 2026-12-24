//! Kernel-owned process controls share the session's normal collaboration policy.
use super::*;
use crate::runtime::process_resources::{
    ProcessControlResult, ProcessControlTarget, SessionProcessOwner,
};

impl KernelRuntimeState {
    fn authorize_process_control(&self, session_id: &str, caller: &str) -> Result<(), DaemonError> {
        self.authorize_current_external_command()?;
        self.ensure_room_control(session_id, caller)
    }

    /// The room-wide control rule (processes, end, delete, rename, configuration): act for the
    /// room owner, or hold Full collaboration.
    pub(crate) fn ensure_room_control(
        &self,
        session_id: &str,
        caller: &str,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        if !self.acts_for_owner(session_id, caller, session.owner_user_id())
            && !session
                .collaboration_level_for_user(caller)
                .is_some_and(|level| level.can_prompt_agent_directly())
        {
            return Err(DaemonError::SessionAccessDenied {
                session_id: session_id.into(),
                user_id: caller.into(),
            });
        }
        Ok(())
    }

    /// Start now: a command waiting for room starts whatever the room; the
    /// pool's pressure stop stays the safety net.
    pub(crate) async fn start_session_process_now(
        &self,
        session_id: &str,
        caller: &str,
        process_id: &str,
    ) -> Result<(), DaemonError> {
        self.authorize_process_control(session_id, caller)?;
        let key = crate::runtime::process_resources::keys_for_session(
            session_id,
            &self.owned.provider_store,
            &self.owned.room_terminals,
        )
        .into_iter()
        .map(|(_, key)| key)
        .find(|key| {
            crate::runtime::process_resources::samples_for_key(key)
                .iter()
                .any(|row| row.process_id == process_id)
        })
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "start session process now",
            message: "the process has ended or is not owned by this session; refresh Health".into(),
        })?;
        let process_id = process_id.to_string();
        tokio::task::spawn_blocking(move || {
            crate::runtime::process_resources::start_now_for_key(&key, process_id)
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "start session process now",
            message: error.to_string(),
        })?
        .map_err(|message| DaemonError::LocalTransport {
            operation: "start session process now",
            message,
        })?;
        Ok(())
    }

    pub(crate) async fn stop_session_processes(
        &self,
        session_id: &str,
        caller: &str,
        target: ProcessControlTarget,
    ) -> Result<ProcessControlResult, DaemonError> {
        self.authorize_process_control(session_id, caller)?;
        let keys = crate::runtime::process_resources::keys_for_session(
            session_id,
            &self.owned.provider_store,
            &self.owned.room_terminals,
        );
        let jobs: Vec<_> = match target {
            ProcessControlTarget::Agent { agent_id } => keys
                .into_iter()
                .filter(|(owner, _)| *owner == SessionProcessOwner::Agent(agent_id.clone()))
                .filter(|(_, key)| crate::runtime::process_resources::has_key(key))
                .map(|(owner, key)| (key, None, owner))
                .collect(),
            ProcessControlTarget::Process { process_id } => {
                tokio::task::spawn_blocking(move || {
                    keys.into_iter()
                        .filter(|(_, key)| {
                            crate::runtime::process_resources::lists_process(key, &process_id)
                        })
                        .map(|(owner, key)| (key, Some(process_id.clone()), owner))
                        .collect()
                })
                .await
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "stop session process",
                    message: error.to_string(),
                })?
            }
        };
        if jobs.is_empty() {
            return Err(DaemonError::LocalTransport {
                operation: "stop session process",
                message: "the target has ended or is not owned by this session; refresh Health"
                    .into(),
            });
        }
        let mut stopped = Vec::new();
        for (key, process_id, owner) in jobs {
            // Resolve again immediately before dispatch, rather than trusting a
            // client snapshot or a PID that could have changed generations.
            let still_owned = crate::runtime::process_resources::keys_for_session(
                session_id,
                &self.owned.provider_store,
                &self.owned.room_terminals,
            )
            .into_iter()
            .any(|(current_owner, current_key)| current_owner == owner && current_key == key);
            if !still_owned {
                return Err(DaemonError::LocalTransport {
                    operation: "stop session process",
                    message: "process ownership changed; refresh Health".into(),
                });
            }
            let ids = tokio::task::spawn_blocking(move || {
                crate::runtime::process_resources::stop_for_key(&key, process_id)
            })
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "stop session process",
                message: error.to_string(),
            })?
            .map_err(|message| DaemonError::LocalTransport {
                operation: "stop session process",
                message,
            })?;
            if let SessionProcessOwner::Agent(agent_id) = owner {
                self.owned.record_notice_for_agent(
                    session_id,
                    None,
                    Some(&agent_id),
                    self.owned
                        .attachment_store
                        .list_session_attachment_ids(session_id),
                    "Stopped from Machines.".to_string(),
                );
            }
            stopped.extend(ids);
        }
        Ok(ProcessControlResult {
            outcome: crate::runtime::process_resources::ProcessControlOutcome::OutsideEnd,
            process_ids: stopped,
        })
    }
}
