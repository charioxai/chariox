//! The CLI inside a provider process speaks for that provider's agent; the CLI
//! inside a job speaks for whoever placed the job, in the job's own Room.
use base64::Engine as _;
use hmac::Mac;

use crate::local::{KernelConnectionClass, LocalDaemonRequest};
use crate::provider::RuntimeProviderRun;
use crate::room_exec::LaunchIntent;
use crate::runtime::command::{KernelCaller, KernelCallerKind, KernelCommandSource};
use crate::runtime::kernel_access::Refusal;
use crate::runtime::router::CommandRouter;
use crate::transport::kernel_protocol::{KernelOutgoingFrame, KernelTransportError};

const PREFIX: &str = "chx_act_";

pub(crate) use crate::runtime::state::job_kernel_access::{job_authenticator, JOB_PREFIX};

/// Who an admitted credential speaks for.
#[derive(Clone)]
pub(super) enum Holder {
    Run(String),
    Job(String),
}

/// A holder whose run or job is still running. Both payloads are boxed to keep the enum compact.
pub(super) enum Live {
    Run(Box<RuntimeProviderRun>),
    Job {
        job: Box<LaunchIntent>,
        agent: String,
    },
}

pub(super) fn admit(router: &CommandRouter, authorization: &str) -> Option<Holder> {
    let presented = authorization.strip_prefix("Bearer ")?;
    if let Some(credential) = presented.strip_prefix(JOB_PREFIX) {
        let (exec_id, signature) = signed(credential)?;
        let state = router.runtime_state();
        let job = state.running_job(exec_id)?;
        job_authenticator(&state.job_cli_key()?, &job)?
            .verify_slice(&signature)
            .ok()?;
        state.job_room_agent(&job.session_id)?;
        return Some(Holder::Job(exec_id.to_string()));
    }
    let (run_id, signature) = signed(presented.strip_prefix(PREFIX)?)?;
    let run = router.active_agent_cli_run(run_id)?;
    authenticator(&run)?.verify_slice(&signature).ok()?;
    Some(Holder::Run(run_id.to_string()))
}

fn signed(credential: &str) -> Option<(&str, Vec<u8>)> {
    let (id, signature) = credential.split_once('.')?;
    let signature = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(signature)
        .ok()?;
    Some((id, signature))
}

impl Holder {
    pub(super) fn live(&self, router: &CommandRouter) -> Option<Live> {
        match self {
            Self::Run(run_id) => router
                .active_agent_cli_run(run_id)
                .map(|run| Live::Run(Box::new(run))),
            Self::Job(exec_id) => {
                let state = router.runtime_state();
                let job = state.running_job(exec_id)?;
                let agent = state.job_room_agent(&job.session_id)?;
                Some(Live::Job {
                    job: Box::new(job),
                    agent,
                })
            }
        }
    }
}

impl Live {
    /// The one Room the credential speaks in.
    pub(super) fn session_id(&self) -> &str {
        match self {
            Self::Run(run) => run.session_id(),
            Self::Job { job, .. } => &job.session_id,
        }
    }

    /// Whether the request reaches outside a job's Room. A job's credential names its
    /// Room, so whatever Rooms the request addresses must be that one, whatever the
    /// Room agent tools setting, and it reads no list of every Room. An agent run's
    /// Room fences stay those of its agent.
    pub(super) async fn outside_job_room(
        &self,
        router: &CommandRouter,
        request: &LocalDaemonRequest,
    ) -> bool {
        use crate::runtime::session_membership::scope::{
            request_session_scope, SessionMembershipScope,
        };
        let Self::Job { job, .. } = self else {
            return false;
        };
        // Every form of the Room list (the plain list, its pages and its first inventory)
        // shows the owner's other Rooms; a recall that names no Room searches their history.
        if request_session_scope(request) == Some(SessionMembershipScope::AllSessions)
            || matches!(
                request,
                LocalDaemonRequest::ListRoomListSessions(_)
                    | LocalDaemonRequest::GetRoomListSnapshot(_)
            )
            || crate::runtime::history_executor::recall_across_rooms(request)
        {
            return true;
        }
        router
            .runtime_state()
            .rooms_addressed(request)
            .await
            .iter()
            .any(|room| *room != job.session_id)
    }

    pub(super) fn run(&self) -> Option<&RuntimeProviderRun> {
        match self {
            Self::Run(run) => Some(run.as_ref()),
            Self::Job { .. } => None,
        }
    }

    /// Separates the command ids of different holders in the receipt cache.
    pub(super) fn cache_scope(&self) -> String {
        match self {
            Self::Run(run) => format!("agent:{}", run.id()),
            Self::Job { job, .. } => format!("job:{}", job.exec_id),
        }
    }

    pub(super) fn caller(&self) -> KernelCaller {
        match self {
            Self::Run(run) => caller(run),
            // The Room's owner placed the job here (through the owner's gateway). It acts
            // for the owner as its Room's agent, so the same fences keep it in that Room.
            Self::Job { job, agent } => {
                let mut caller = KernelCaller::for_source(&KernelCommandSource::LocalCli)
                    .with_connection_class(KernelConnectionClass::KernelAgent);
                caller.caller_id = format!("job-cli:{}", job.exec_id);
                caller.caller_kind = KernelCallerKind::Metaagent;
                caller.user_id = Some(job.owner_user_id.clone());
                caller.metaagent_id = Some(agent.clone());
                caller
            }
        }
    }

    /// Row 994: admits a live owner's agent run (`reach:<run_id>`) or locally opened owner
    /// Room background job (`reach:job:<exec_id>`) to route through this kernel's gateway,
    /// matching MCP `chariox_kernel_request` and Unix-socket reach. Remote placed jobs stay
    /// confined to their own Room.
    pub(super) async fn gateway_caller(
        &self,
        router: &CommandRouter,
        request: Option<&LocalDaemonRequest>,
    ) -> Result<KernelCaller, KernelTransportError> {
        let state = router.runtime_state();
        let reach = match self {
            Self::Run(run) => state.reach_caller_for_run(run.id()),
            Self::Job { job, .. } => {
                if !job.owner_gateway_reach {
                    return Err(KernelTransportError {
                        code: "kernel_access_denied".into(),
                        message: "This agent CLI credential is scoped to its own Room.".into(),
                        retryable: false,
                    });
                }
                state.reach_caller_for_owner_job(&job.exec_id)
            }
        }
        .map_err(|error| {
            let message = match &error {
                crate::error::DaemonError::LocalTransport { message, .. } => message.clone(),
                _ => error.to_string(),
            };
            if message.contains("reach revoked") {
                Refusal::EndedRevoked.transport_error()
            } else if message.contains("has ended") {
                Refusal::Ended.transport_error()
            } else {
                KernelTransportError {
                    code: "kernel_access_denied".into(),
                    message,
                    retryable: false,
                }
            }
        })?;
        // Row 3317: a guest was let into a Room of this kernel, so their turn follows nothing on another one.
        if request.is_none() && reach.guest.is_some() {
            return Err(Refusal::GuestsTurn.transport_error());
        }
        if let Some(request) = request {
            state
                .authorize_gateway_request(&reach.id, request)
                .map_err(|error| Refusal::of(&error).transport_error())?;
        }
        let mut caller = router
            .local_command_caller(
                KernelCommandSource::LocalIpc,
                KernelConnectionClass::KernelAgent,
            )
            .await;
        caller.user_id = Some(reach.acts_as());
        caller.caller_id = reach.id;
        Ok(caller)
    }
}

use chariox_kernel_base::boundary_helpers::agent_cli_authenticator as authenticator;

fn caller(run: &RuntimeProviderRun) -> KernelCaller {
    let mut caller = KernelCaller::for_source(&KernelCommandSource::LocalCli)
        .with_connection_class(KernelConnectionClass::KernelAgent);
    caller.caller_id = format!("agent-cli:{}", run.id());
    caller.caller_kind = KernelCallerKind::Metaagent;
    caller.user_id = Some(run.owner_user_id().to_string());
    caller.metaagent_id = run.agent_instance_id().map(str::to_string);
    caller
}

pub(super) fn permits_peer_request(
    router: &CommandRouter,
    run: &RuntimeProviderRun,
    request: &LocalDaemonRequest,
) -> bool {
    if !matches!(
        request,
        LocalDaemonRequest::SpawnAgent(_)
            | LocalDaemonRequest::CancelActivePrompt(_)
            | LocalDaemonRequest::GetAgentDeadline(_)
            | LocalDaemonRequest::SetAgentDeadline(_)
            | LocalDaemonRequest::DestroyAgent(_)
    ) {
        return false;
    }
    let state = router.runtime_state();
    state.room_agent_tools_enabled()
        && run
            .agent_instance_id()
            .is_some_and(|agent| state.authorize_room_agent_request(agent, request).is_ok())
}

/// An agent without reach still speaks for its turn: when a guest's words are in it, it asks as that guest and stays in
/// the Room (row 3317).
pub(super) fn keep_to_the_guest(
    router: &CommandRouter,
    live: &Live,
    command: &mut crate::runtime::command::KernelCommand,
    request: &LocalDaemonRequest,
) -> Result<(), crate::error::DaemonError> {
    let state = router.runtime_state();
    let agent = live.run().and_then(RuntimeProviderRun::agent_instance_id);
    let Some(guest) = agent.and_then(|agent| state.guest_behind_agent_id(agent)) else {
        return Ok(());
    };
    // A guest's own agent already carries its owner's name, and its Room fences stay those of its agent.
    if guest.user_id().is_some() && guest.user_id() == command.caller.user_id.as_deref() {
        return Ok(());
    }
    state.keep_to_the_guests_room(live.session_id(), Some(&guest), request)?;
    command.source = KernelCommandSource::RelayClient;
    command.caller.caller_kind = KernelCallerKind::RemoteClient;
    command.caller.metaagent_id = None;
    command.caller.user_id = Some(guest.user_id().unwrap_or_default().to_owned());
    Ok(())
}

/// What the owner's agent may not do from its shell either: payments and secrets.
pub(super) fn refusal(
    request_id: String,
    error: &crate::error::DaemonError,
) -> KernelOutgoingFrame {
    KernelOutgoingFrame::Response {
        kernel: None,
        request_id,
        response: Box::new(None),
        error: Some(KernelTransportError {
            code: match Refusal::exact(error) {
                Some(Refusal::GuestsTurn) => Refusal::GuestsTurn.code(),
                _ => "kernel_access_denied",
            }
            .into(),
            message: error.to_string(),
            retryable: false,
        }),
    }
}

/// Another Room is not this shell's. In a turn a guest wrote in, the answer says that this is why.
pub(super) fn room_refusal(
    router: &CommandRouter,
    live: Option<&Live>,
    request_id: String,
) -> KernelOutgoingFrame {
    let state = router.runtime_state();
    let agent = live
        .and_then(Live::run)
        .and_then(RuntimeProviderRun::agent_instance_id)
        .and_then(|agent| state.owned.agent_store.get_agent(agent).ok());
    let for_a_guest = agent.is_some_and(|agent| {
        let guest = state.guest_behind_agent_id(agent.id());
        guest.is_some_and(|guest| guest.user_id() != Some(agent.owner_user_id()))
    });
    if for_a_guest {
        return refusal(request_id, &Refusal::GuestsTurn.error());
    }
    KernelOutgoingFrame::Response {
        kernel: None,
        request_id,
        response: Box::new(None),
        error: Some(KernelTransportError {
            code: "kernel_access_denied".into(),
            message: "This agent CLI credential is scoped to its own Room.".into(),
            retryable: false,
        }),
    }
}
