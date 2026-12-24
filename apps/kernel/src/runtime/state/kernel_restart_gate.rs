//! Row 551: who may restart a kernel (a hot reload of it). One gate, checked where the request enters the router.
use super::*;
use crate::local::{KernelConnectionClass, LocalDaemonRequest};
use crate::runtime::command::{KernelCommand, KernelCommandSource};

const OWNER_ONLY: &str = "kernel_restart_owner_only";
const WORDS: &str = "Only the owner of this kernel or its agents can restart it.";
const JOIN_OWNER_ONLY: &str = "account_join_owner_only";
const JOIN_WORDS: &str =
    "Only the owner of this kernel or its agents can bring the accounts on it together.";

impl KernelRuntimeState {
    /// `Ok` for every request that is not a kernel restart. A restart is allowed for the owner's own client, for an agent acting
    /// for the owner, and for another kernel of the same owner asking as a relay peer.
    pub(crate) fn ensure_kernel_restart_allowed(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        let (code, message) = match request {
            LocalDaemonRequest::RestartKernel(_) => (OWNER_ONLY, WORDS),
            // Row 1900: it ends with a restart, and even the look is the owner's.
            LocalDaemonRequest::AccountJoin(_) => (JOIN_OWNER_ONLY, JOIN_WORDS),
            _ => return Ok(()),
        };
        let class = command.caller.connection_class;
        let owner = self.owned.config_projection.local_owner_user_id();
        let caller_user = crate::runtime::command::command_caller_user_id(command);
        // An agent's connection class says it is an agent, not whose: the person it acts for must be this kernel's owner.
        let agent = (command.caller.metaagent_id.is_some()
            || matches!(
                class,
                Some(KernelConnectionClass::KernelAgent | KernelConnectionClass::ExternalAgent)
            ))
            && [crate::session::DEFAULT_LOCAL_USER_ID, owner.as_str()]
                .contains(&caller_user.as_str());
        let same_owner_peer =
            command.source == KernelCommandSource::RelayPeer && caller_user == owner;
        if class == Some(KernelConnectionClass::Host)
            || agent
            || same_owner_peer
            || self.owner_client_user_id(command).is_ok()
        {
            Ok(())
        } else {
            Err(DaemonError::MachineRequest {
                code: code.into(),
                message: message.into(),
            })
        }
    }
}

/// The refusal of a restart whose hot reload could not be prepared: the reason, and that the kernel keeps running.
pub(crate) fn restart_refused(reason: &str) -> DaemonError {
    DaemonError::MachineRequest {
        code: "kernel_restart_refused".into(),
        message: format!(
            "The kernel was not restarted: hot reload refused ({reason}). It keeps running."
        ),
    }
}
