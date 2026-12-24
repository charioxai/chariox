//! A browser that the person's phone signed in (row 1926) uses the machines like their other
//! browsers, for 30 days or until it is signed out. What would outlast that, or change who may let it
//! in, needs a browser where the person signed in the normal way. The connected service refuses it
//! when the browser asks directly; asked through a machine, that service sees only the machine, so
//! the machine refuses it here. The limit travels with the sign-in: the service
//! signs it into the browser's name, which the relay and a direct connection carry unchanged.
use crate::error::DaemonError;
use crate::local::{
    AccountKernelsRequest, ControlPlaneRequest, LocalDaemonRequest, MachineAcquisitionRequest,
};
use crate::runtime::command::{KernelCaller, KernelCallerKind};
use crate::runtime::state::{
    is_kernel_enrollment_decision, is_machine_acquisition_decision, sudo_arguments, LimitGrant,
};

/// How the connected service begins the name of such a browser.
const LET_IN_BY_PHONE: &str = "phone-browser:";

const ADD: &str = "To add a machine or a terminal, sign in the normal way in this browser.";
const CHANGE: &str = "To change this, sign in the normal way.";

impl KernelCaller {
    /// The name the connection was admitted with decides: `caller_id` can carry the name of the
    /// agent a gateway forwards for, which that agent's machine chooses.
    pub(crate) fn let_in_by_phone(&self) -> bool {
        self.caller_kind == KernelCallerKind::RemoteClient
            && self
                .client_id
                .as_deref()
                .unwrap_or(&self.caller_id)
                .starts_with(LET_IN_BY_PHONE)
    }
}

pub(crate) fn authorize_let_in_by_phone(
    caller: &KernelCaller,
    request: &LocalDaemonRequest,
) -> Result<(), DaemonError> {
    if !caller.let_in_by_phone() {
        return Ok(());
    }
    match needs_normal_sign_in(request) {
        None => Ok(()),
        Some(message) => Err(DaemonError::MachineRequest {
            code: "normal_sign_in_needed".into(),
            message: message.into(),
        }),
    }
}

/// What to tell the person when `request` needs a browser where they signed in the normal way.
fn needs_normal_sign_in(request: &LocalDaemonRequest) -> Option<&'static str> {
    use LocalDaemonRequest as Request;
    Some(match request {
        Request::ControlPlane(
            ControlPlaneRequest::Acquire { .. } | ControlPlaneRequest::AcquireJob { .. },
        )
        | Request::MachineAcquisition(MachineAcquisitionRequest::Acquire { .. }) => ADD,
        Request::RespondToInteraction(answer) => {
            return agreed_to(&answer.interaction_id, &answer.choice_id)
        }
        Request::AnswerUserDomainInteraction(answer) => {
            return agreed_to(&answer.interaction_id, &answer.choice_id)
        }
        Request::IssueOwnMachineEnrollment(_)
        | Request::JoinKernelLink(_)
        | Request::CreatePairingInvite(_)
        | Request::JoinPairingInvite(_)
        | Request::ApproveRemoteMachine(_)
        | Request::CreateTerminalPairingLink(_)
        | Request::JoinTerminalPairingLink(_)
        | Request::RecordPairedClient(_)
        // These give out a connection under another name, which would not carry the limit.
        | Request::ConfigureRelayIssuer(_)
        | Request::IssueRelayClientToken(_)
        | Request::IssueCloudRelayClientToken(_)
        | Request::ResolveKernelClientConnection(_) => ADD,
        Request::ControlPlane(ControlPlaneRequest::SetLimits { .. })
        | Request::MachineAcquisition(MachineAcquisitionRequest::SetLimits { .. })
        | Request::CloudAccountKernels(AccountKernelsRequest::Unlink { .. })
        | Request::StartCloudRelayLogin(_)
        | Request::LogoutCloudRelay(_)
        | Request::CreateSessionInvite(_) => CHANGE,
        // Within these limits an agent gets a machine without asking anybody.
        Request::SetUserConfigValue(change) if is_no_ask_limit(&change.path) => CHANGE,
        Request::UnsetUserConfigValue(change) if is_no_ask_limit(&change.path) => CHANGE,
        Request::SubmitPrompt(prompt) if raises_limits(&prompt.prompt) => CHANGE,
        Request::SubmitPrompts(all) if all.prompts.iter().any(|one| raises_limits(&one.prompt)) => {
            CHANGE
        }
        _ => return None,
    })
}

/// An agent asked for it, and this answer is the person's yes. A no is theirs to give anywhere.
fn agreed_to(interaction_id: &str, choice_id: &str) -> Option<&'static str> {
    if choice_id == "deny" {
        None
    } else if is_machine_acquisition_decision(interaction_id)
        || is_kernel_enrollment_decision(interaction_id)
    {
        Some(ADD)
    } else {
        None
    }
}

fn is_no_ask_limit(path: &str) -> bool {
    matches!(
        path.trim(),
        "agents.offload_without_asking" | "agents.offload_daily_cap_micros"
    )
}

/// `/sudo raise ...` names the person's own yes to higher limits.
fn raises_limits(prompt: &str) -> bool {
    sudo_arguments(prompt).is_some_and(|named| LimitGrant::parse(named).is_some())
}

#[cfg(test)]
#[path = "phone_let_in_tests.rs"]
mod tests;
