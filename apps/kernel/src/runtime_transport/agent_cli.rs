//! The CLI inside a provider process speaks for that provider's agent; the CLI
//! inside a job speaks for whoever placed the job, in the job's own Room.
use base64::Engine as _;
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::local::{KernelConnectionClass, LocalDaemonRequest};
use crate::provider::{ProviderRunState, RuntimeProviderRun};
use crate::room_exec::LaunchIntent;
use crate::runtime::command::{KernelCaller, KernelCallerKind, KernelCommandSource};
use crate::runtime::router::CommandRouter;
use crate::transport::kernel_protocol::{KernelOutgoingFrame, KernelTransportError};

const PREFIX: &str = "chx_act_";
const LABEL: &[u8] = b"chariox-agent-cli-v1\0";
const JOB_PREFIX: &str = "chx_job_";
const JOB_LABEL: &[u8] = b"chariox-job-cli-v1\0";

pub(crate) fn token_for_run(run: &RuntimeProviderRun) -> Option<String> {
    let signature = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(authenticator(run)?.finalize().into_bytes());
    Some(format!("{PREFIX}{}.{signature}", run.id()))
}

/// The credential of a job no agent run of this kernel stands behind: a job another
/// kernel placed here. It is signed with this kernel's own key, so nothing about it
/// crosses kernels, and names the exec, which this kernel checks is still running.
pub(crate) fn token_for_job(key: &[u8], job: &LaunchIntent) -> Option<String> {
    let signature = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(job_authenticator(key, job)?.finalize().into_bytes());
    Some(format!("{JOB_PREFIX}{}.{signature}", job.exec_id))
}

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
                crate::runtime::kernel_access::Refusal::EndedRevoked.transport_error()
            } else if message.contains("has ended") {
                crate::runtime::kernel_access::Refusal::Ended.transport_error()
            } else {
                KernelTransportError {
                    code: "kernel_access_denied".into(),
                    message,
                    retryable: false,
                }
            }
        })?;
        if let Some(request) = request {
            state
                .authorize_gateway_request(&reach.id, request)
                .map_err(|error| {
                    crate::runtime::kernel_access::Refusal::of(&error).transport_error()
                })?;
        }
        let mut caller = router
            .local_command_caller(
                KernelCommandSource::LocalIpc,
                KernelConnectionClass::KernelAgent,
            )
            .await;
        caller.caller_id = reach.id;
        caller.user_id = Some(reach.owner_user_id);
        Ok(caller)
    }
}

fn job_authenticator(key: &[u8], job: &LaunchIntent) -> Option<Hmac<Sha256>> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).ok()?;
    for component in [
        JOB_LABEL,
        job.exec_id.as_bytes(),
        b"\0",
        job.session_id.as_bytes(),
    ] {
        mac.update(component);
    }
    Some(mac)
}

fn authenticator(run: &RuntimeProviderRun) -> Option<Hmac<Sha256>> {
    // Every run of an agent has its own credential, whatever the way the kernel
    // talks to the provider (managed terminal or structured endpoint): the
    // default Claude, Codex and OpenCode launches are structured endpoints.
    if run.state() == ProviderRunState::Ended {
        return None;
    }
    run.runtime_mcp_server_url()?;
    let agent = run.agent_instance_id()?;
    let key = run.runtime_mcp_auth_token()?;
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).ok()?;
    // Separate this credential from the MCP bearer and bind it to the launch.
    for component in [LABEL, run.id().as_bytes(), b"\0", agent.as_bytes()] {
        mac.update(component);
    }
    Some(mac)
}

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
            code: "kernel_access_denied".into(),
            message: error.to_string(),
            retryable: false,
        }),
    }
}

pub(super) fn room_refusal(request_id: String) -> KernelOutgoingFrame {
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
