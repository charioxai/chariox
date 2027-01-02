//! MP-08 / MP-09 / MP-10 / MP-11: the Room terminal operations that need the gateway, which
//! only the router holds: running a held launch on another kernel, and listing where it could run.
use std::sync::Arc;
use std::time::Duration;

use super::CommandRouter;
use crate::error::DaemonError;
use crate::local::{
    CommandTarget, LocalDaemonResponse, RunCommandOperation, RunCommandRequest, RunCommandResult,
};
use crate::room_exec::origin_grant::OriginGrant;
use crate::room_exec::{destinations, offer_placement, ExecState};
use crate::runtime::command::{KernelCaller, KernelCommand};

/// A list never waits longer than this for the kernels a launch could move to.
const OFFER_WAIT: Duration = Duration::from_secs(2);

impl CommandRouter {
    pub(super) async fn run_command(
        &self,
        command: &KernelCommand,
        request: RunCommandRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let state = &self.runtime_state;
        let caller = &command.caller;
        match (&request.operation, &request.target) {
            (RunCommandOperation::ExecPlace { kernel, .. }, _) => {
                let placer = state.authorize_exec_place(caller, &request)?;
                let grant = Arc::new(OriginGrant::new(self.clone(), placer.origin, kernel));
                let result = state
                    .place_room_exec(
                        request,
                        &placer.requester,
                        &self.kernel_gateway().own_name(),
                        grant,
                    )
                    .await?;
                Ok(LocalDaemonResponse::RunCommand { result })
            }
            (RunCommandOperation::ExecList, CommandTarget::RoomWorkspace { session_id }) => {
                let session_id = session_id.clone();
                let mut response = state.run_command_for_client(caller, None, request).await?;
                self.offer_placement(caller, &session_id, &mut response)
                    .await;
                Ok(response)
            }
            _ => {
                let for_a_guest = state.job_acts_for_a_guest(command);
                state
                    .run_command_for_client(caller, for_a_guest, request)
                    .await
            }
        }
    }

    /// Names the kernels each held launch could run on, for the requester that may place it.
    /// A kernel list that cannot be had leaves the rows as they are: the list itself must not fail.
    async fn offer_placement(
        &self,
        caller: &KernelCaller,
        session_id: &str,
        response: &mut LocalDaemonResponse,
    ) {
        let LocalDaemonResponse::RunCommand {
            result: RunCommandResult::ExecListed { execs },
        } = response
        else {
            return;
        };
        if !execs
            .iter()
            .any(|exec| matches!(exec.state, ExecState::Queued { .. }))
        {
            return;
        }
        let asking = RunCommandRequest {
            target: crate::local::CommandTarget::RoomWorkspace {
                session_id: session_id.to_owned(),
            },
            acting_agent: None,
            operation: RunCommandOperation::ExecPlace {
                exec_id: String::new(),
                kernel: String::new(),
                directory: None,
            },
        };
        let Ok(placer) = self.runtime_state.authorize_exec_place(caller, &asking) else {
            return;
        };
        let own_id = self.config_projection.snapshot().daemon_id;
        let listed = tokio::time::timeout(OFFER_WAIT, self.kernel_gateway().kernels()).await;
        let Ok(Ok(kernels)) = listed else {
            return;
        };
        let names = destinations(kernels, &own_id);
        offer_placement(execs, &placer.requester, &names);
        // A launch already placed elsewhere and held there is not offered a second placement.
        for exec in execs.iter_mut() {
            if self
                .runtime_state
                .room_exec_is_placed(session_id, &exec.exec_id)
            {
                exec.placeable_on.clear();
            }
        }
    }
}
