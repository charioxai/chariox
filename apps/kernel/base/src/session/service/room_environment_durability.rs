use super::*;
use crate::durable_state::DurableKernelStateStore;

impl SessionService {
    pub fn with_durability(mut self, state: DurableKernelStateStore) -> Self {
        self.durable_state = Some(state);
        self
    }

    pub fn restore_room_environments(&mut self) -> Result<(), DaemonError> {
        let Some(state) = self.durable_state.as_ref() else {
            return Ok(());
        };
        for mut environment in state.load_room_environments_resilient(&self.host_daemon_id)? {
            let session_id = environment.snapshot().session_id;
            // Session deletion/replay and kernel ownership are authoritative over retained records.
            if !self.has_session(&session_id) {
                continue;
            }
            environment.reconcile_after_kernel_restart();
            if !state
                .startup_set_aside()
                .is_room_environment_preserved(&session_id)
            {
                state.save_room_environment(&self.host_daemon_id, &environment)?;
            }
            self.room_environments.restore(environment);
        }
        Ok(())
    }

    pub fn mutate_room_environment<T>(
        &mut self,
        session_id: &str,
        mutate: impl FnOnce(&mut RoomEnvironmentRegistry) -> Result<T, EnvironmentError>,
    ) -> Result<T, EnvironmentError> {
        let previous = self.room_environments.environment(session_id).cloned();
        let result = mutate(&mut self.room_environments);
        let current = self.room_environments.environment(session_id);
        if current != previous.as_ref() {
            if let (Some(state), Some(environment)) = (&self.durable_state, current) {
                if state
                    .save_room_environment(&self.host_daemon_id, environment)
                    .is_err()
                {
                    self.room_environments.remove(session_id);
                    if let Some(previous) = previous {
                        self.room_environments.restore(previous);
                    }
                    return Err(EnvironmentError::DurableStateUnavailable);
                }
            }
        }
        result
    }
}
