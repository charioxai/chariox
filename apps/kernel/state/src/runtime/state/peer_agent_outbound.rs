// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Peers across kernels, sending side: a room agent here messages, steers, cancels or spawns an
//! ordinary agent of a room on another kernel of its owner. The receiving kernel decides with its
//! own records (`peer_agent_inbound.rs`); this side names and stamps the caller and turns every
//! failure into one typed refusal the agent can act on. An unknown room, kernel or agent and one
//! the caller may not address give the same refusal.
use super::*;
use crate::durable_state::agent_lifecycle::created_peers::CreatedPeer;
use crate::durable_state::agent_lifecycle::Operation;
use crate::runtime::room_tool_admission::{denied, retry_later};
use crate::transport::relay_peer::{
    PeerAgentAddress, PeerAgentRefusal, PeerAgentStamp, PeerCallerAuthority, RelayPeerRequest,
    RelayPeerResponse, PEER_AGENT_PROTOCOL_VERSION,
};

const PEER_AGENT_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// A subscription id names one follow, used once: it has one generation.
const PEER_FOLLOW_GENERATION: u64 = 1;

/// Parameters for starting a room workflow on another kernel of the same owner.
pub struct PeerRoomWorkflowStart<'a> {
    pub kernel: &'a str,
    pub room: &'a str,
    pub workflow_ref: &'a str,
    pub endpoint_ref: &'a str,
    pub prompt: Option<String>,
    pub request_id: String,
}

/// Outcome of a workflow start initiated on another kernel of the same owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomWorkflowStartedOnPeer {
    pub kernel_id: String,
    pub room: String,
    pub duplicate: bool,
    pub disposition: String,
    pub workflow_run_id: String,
    pub queued_prompt_id: Option<String>,
    pub queue_id: Option<String>,
    pub workflow_id: String,
    pub workflow_alias: Option<String>,
    pub endpoint_id: String,
    pub endpoint_alias: Option<String>,
    pub status: Option<String>,
}

fn refusal(reason: &str, detail: impl std::fmt::Display) -> DaemonError {
    denied(format!("{reason}: {detail}"))
}

fn kernel_unreachable(kernel: &str) -> DaemonError {
    retry_later(format!(
        "kernel_unreachable: kernel `{kernel}` is not reachable now; try again when it is online"
    ))
}

const AMBIGUOUS_MACHINE: &str = "kernel_ambiguous";

fn ambiguous_machine(kernel_ref: &str) -> DaemonError {
    refusal(
        AMBIGUOUS_MACHINE,
        format!("machine `{kernel_ref}` runs several kernels; name one with --kernel"),
    )
}

fn uncertain(kernel: &str, retry: &str) -> DaemonError {
    retry_later(format!(
        "uncertain: kernel `{kernel}` may have acted on it before its answer was lost; {retry} and it lands once"
    ))
}

/// How the caller repeats `request` so the other kernel takes it once.
fn retry_hint(request: &RelayPeerRequest) -> String {
    match request {
        RelayPeerRequest::PeerAgentMessage { request_id, .. } => {
            format!(
                "make the same call again (the send_agent_message tool needs idempotency_key `{request_id}`)"
            )
        }
        RelayPeerRequest::PeerAgentCancel { .. } => "make the same call again in this turn".into(),
        _ => "make the same call again".into(),
    }
}

/// A peer request that got no answer, as its caller can act on it: the other kernel's own
/// refusal as it is, an answer lost or late after the relay handed the request over as
/// `uncertain`, and anything else as `kernel_unreachable`.
fn unanswered(kernel: &str, retry: &str, error: DaemonError) -> DaemonError {
    if error.is_peer_answer_lost() {
        return uncertain(kernel, retry);
    }
    match &error {
        DaemonError::RelayTransport { code, .. }
            if error.is_answered_peer_refusal() && code != "target_not_connected" =>
        {
            error
        }
        // What the other kernel answered through the test link reaches the caller as it is.
        #[cfg(any(test, feature = "test-support"))]
        _ if !matches!(
            error,
            DaemonError::RelayTransport { .. } | DaemonError::LocalTransport { .. }
        ) =>
        {
            error
        }
        _ => kernel_unreachable(kernel),
    }
}

fn room_unavailable(kernel: &str) -> DaemonError {
    refusal(
        "room_unavailable",
        format!("that room is not available on kernel `{kernel}`"),
    )
}

/// What the receiving kernel answered, as the caller sees it.
fn refused(kernel: &str, refusal_reason: PeerAgentRefusal) -> DaemonError {
    match refusal_reason {
        PeerAgentRefusal::RoomUnavailable => room_unavailable(kernel),
        PeerAgentRefusal::AgentUnavailable | PeerAgentRefusal::Ambiguous => refusal(
            "agent_unavailable",
            format!("agent is unavailable in that room on kernel `{kernel}`"),
        ),
        PeerAgentRefusal::MoreAuthority {
            mode,
            permission_level,
        } => refusal(
            "not_permitted",
            format!(
                "the agent has more authority than you ({permission_level:?} in {mode} mode); send it a message instead"
            ),
        ),
        PeerAgentRefusal::SubAgentCaller => refusal(
            "not_permitted",
            "only a room agent reaches agents on another kernel",
        ),
        PeerAgentRefusal::AttachmentsLocalOnly => attachments_local_only(),
        PeerAgentRefusal::AgentDeadlineReached { message } => DaemonError::MachineRequest {
            code: crate::error::AGENT_DEADLINE_REACHED.into(),
            message,
        },
        PeerAgentRefusal::WorkflowStartRefused { message } => {
            refusal("workflow_start_refused", message)
        }
    }
}

fn attachments_local_only() -> DaemonError {
    refusal(
        "attachments_local_only",
        "attachments stay on this kernel; send the message without them",
    )
}

/// The calling agent as the other kernel sees it: its owner, its stamp and its authority.
struct PeerAgentCaller {
    owner: String,
    stamp: PeerAgentStamp,
    authority: PeerCallerAuthority,
}

/// What a room agent here asks of an agent on another kernel.
pub enum PeerAgentCall {
    Message {
        message: String,
        urgent: bool,
        reply_requested: bool,
        sender_prompt_id: Option<String>,
        notify: Option<crate::durable_state::agent_lifecycle::finish_notice::Notify>,
    },
    Cancel,
}

/// A peer to create in a room on another kernel.
pub struct RoomPeerSpawn {
    pub room: String,
    pub provider: String,
    pub account_profile: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub alias: Option<String>,
    pub prompt: Option<String>,
    pub notify: Option<crate::durable_state::agent_lifecycle::finish_notice::Notify>,
    pub permission_level: Option<crate::provider::AgentPermissionLevel>,
    /// Names the call across turns, as `agent spawn --command-id` does on this kernel.
    pub command_id: Option<String>,
    /// The caller's turn hears of the new peer's turn end, as a spawn in a room here does.
    pub follow: bool,
}

/// The peer a spawn on another kernel created; `duplicate` when an earlier attempt of the same
/// call already had.
pub struct RoomPeerSpawned {
    pub agent: PeerAgentStamp,
    pub alias: String,
    pub duplicate: bool,
    /// The caller's follow of the new peer, when the spawn asked for one.
    pub follow_registration_id: Option<String>,
}

/// Another kernel of the owner that a reference named.
pub enum PeerKernel {
    /// A kernel the relay lists live, with the local protocol it registered there with.
    Live {
        kernel_id: String,
        local_protocol: Option<u32>,
    },
    /// This slice's provisioned home, which the slice reaches without discovery.
    SliceHome(String),
}

impl PeerKernel {
    fn live(presence: chariox_relay::protocol::RelayKernelPresence) -> Self {
        Self::Live {
            kernel_id: presence.kernel_id,
            local_protocol: presence.local_protocol,
        }
    }

    pub fn kernel_id(&self) -> &str {
        match self {
            Self::Live { kernel_id, .. } | Self::SliceHome(kernel_id) => kernel_id,
        }
    }
}

impl KernelRuntimeState {
    /// The other kernel `kernel_ref` names, by id or name as `agent spawn --kernel` takes them,
    /// or by the name of the machine it runs on (`--machine`); `None` when it names this kernel.
    pub async fn resolve_peer_kernel(
        &self,
        kernel_ref: &str,
    ) -> Result<Option<String>, DaemonError> {
        Ok(self
            .resolve_peer(kernel_ref)
            .await?
            .map(|peer| peer.kernel_id().to_owned()))
    }

    /// The other kernel `kernel_ref` names, as [`Self::resolve_peer_kernel`] finds it, with the
    /// presence it was found by.
    pub async fn resolve_peer(&self, kernel_ref: &str) -> Result<Option<PeerKernel>, DaemonError> {
        self.look_for_peer(kernel_ref, true).await
    }

    /// `wait`: before it refuses, it may wait for Cloud's next kernel list.
    pub(super) async fn look_for_peer(
        &self,
        kernel_ref: &str,
        wait: bool,
    ) -> Result<Option<PeerKernel>, DaemonError> {
        let kernel_ref = kernel_ref.trim();
        let config = self.owned.config_projection.snapshot();
        if super::session_lifecycle_runtime_state::kernel_ref_matches_local_config(
            &config, kernel_ref,
        ) {
            return Ok(None);
        }
        // A slice reaches no discovery of its own: its provisioned home is the one kernel it names.
        if let Some(home) = self
            .slice_home()
            .filter(|home| home.kernel_id == kernel_ref)
        {
            return Ok(Some(PeerKernel::SliceHome(home.kernel_id)));
        }
        #[cfg(any(test, feature = "test-support"))]
        match peer_agent_link_for_tests::resolve(kernel_ref).as_slice() {
            [] => {}
            [presence] => {
                return Ok((presence.kernel_id != config.daemon_id)
                    .then(|| PeerKernel::live(presence.clone())))
            }
            _ => return Err(ambiguous_machine(kernel_ref)),
        }
        use crate::transport::relay_discovery;
        let kernels = match relay_discovery::find_kernel_or_machine(&config, kernel_ref, wait).await
        {
            Ok(relay_discovery::NamedPeer::Kernel(presence)) => {
                return Ok(Some(PeerKernel::live(*presence)))
            }
            // A machine of the owner names the one kernel it runs.
            Ok(relay_discovery::NamedPeer::Machine(kernels)) => kernels,
            Err(error @ DaemonError::CloudDiscoveryLimited { .. }) => return Err(error),
            Err(_) => return Err(kernel_unreachable(kernel_ref)),
        };
        match kernels.as_slice() {
            [] => Err(kernel_unreachable(kernel_ref)),
            [kernel] if kernel.kernel_id == config.daemon_id => Ok(None),
            [kernel] => Ok(Some(PeerKernel::live(kernel.clone()))),
            _ => Err(ambiguous_machine(kernel_ref)),
        }
    }

    /// The kernel reference of a request to create something, settled before it is placed: this
    /// kernel by id or machine name keeps the work here (`None`); a machine that runs
    /// several kernels is refused; any other reference stays for placement, which also refuses an
    /// unknown one.
    pub async fn settle_kernel_ref(
        &self,
        kernel_ref: Option<String>,
    ) -> Result<Option<String>, DaemonError> {
        let Some(name) = kernel_ref.as_deref() else {
            return Ok(None);
        };
        // Placement searches for a kernel that is not found here, and this holds up the Room.
        match self.look_for_peer(name, false).await {
            Ok(None) => Ok(None),
            Err(error @ DaemonError::CloudDiscoveryLimited { .. }) => Err(error),
            Err(error) if error.to_string().contains(AMBIGUOUS_MACHINE) => Err(error),
            // This look waited for a Cloud that does not answer; the next ones would do so too.
            Err(error) if self.only_a_silent_cloud_could_find(name).await => Err(error),
            Ok(Some(_)) | Err(_) => Ok(kernel_ref),
        }
    }

    async fn only_a_silent_cloud_could_find(&self, kernel_ref: &str) -> bool {
        let config = self.owned.config_projection.snapshot();
        if !crate::transport::relay_discovery::authorization::cloud_is_silent(&config) {
            return false;
        }
        let route = self
            .with_app_side_effect(|app| app.remote_worker_route())
            .await;
        !route.is_found_without_cloud(kernel_ref.trim()).await
    }

    /// Messages, steers or cancels `agent` of `room` on `kernel`; answers the target's stamp and
    /// whether the other kernel had already seen this request.
    pub async fn relay_peer_agent(
        &self,
        sender: &crate::agent::AgentInstance,
        kernel: &str,
        room: &str,
        agent: &str,
        call: PeerAgentCall,
        request_id: String,
    ) -> Result<
        (
            PeerAgentStamp,
            bool,
            Option<crate::transport::relay_peer_agents::AgentMessageDelivery>,
        ),
        DaemonError,
    > {
        // Nothing on the other kernel answers a reply request yet; accepting one would drop it.
        if let PeerAgentCall::Message {
            reply_requested: true,
            ..
        } = call
        {
            return Err(denied(
                "a reply to a message on another kernel is not supported yet: ask the agent there to message you back",
            ));
        }
        let caller = self.peer_agent_caller(sender, kernel)?;
        let target = PeerAgentAddress {
            room: room.trim().into(),
            agent: agent.trim().trim_start_matches('@').into(),
        };
        let request = match call {
            PeerAgentCall::Message {
                message,
                urgent,
                reply_requested,
                sender_prompt_id,
                notify,
            } => RelayPeerRequest::PeerAgentMessage {
                protocol_version: PEER_AGENT_PROTOCOL_VERSION,
                request_id,
                sender: caller.stamp,
                target,
                message,
                urgent,
                reply_requested,
                sender_prompt_id,
                notify,
                caller_authority: caller.authority,
            },
            PeerAgentCall::Cancel => RelayPeerRequest::PeerAgentCancel {
                protocol_version: PEER_AGENT_PROTOCOL_VERSION,
                request_id,
                sender: caller.stamp,
                target,
                caller_authority: caller.authority,
            },
        };
        match self.peer_agent_link(&caller.owner, kernel, request).await? {
            RelayPeerResponse::PeerAgentAccepted {
                target,
                duplicate,
                delivery,
                ..
            } => Ok((target, duplicate, delivery)),
            RelayPeerResponse::PeerAgentRefused { refusal, .. } => Err(refused(kernel, refusal)),
            _ => Err(kernel_unreachable(kernel)),
        }
    }

    /// Follows `target` on `kernel` under `subscription`; answers the followed agent's stamp and optional alias.
    pub async fn follow_peer_agent(
        &self,
        sender: &crate::agent::AgentInstance,
        kernel: &str,
        target: PeerAgentAddress,
        subscription: String,
    ) -> Result<(PeerAgentStamp, Option<String>), DaemonError> {
        if sender.is_sub_agent() {
            return Err(refused(kernel, PeerAgentRefusal::SubAgentCaller));
        }
        let caller = self.peer_agent_caller(sender, kernel)?;
        let request = RelayPeerRequest::SubscribePeerAgent {
            protocol_version: PEER_AGENT_PROTOCOL_VERSION,
            request_id: subscription.clone(),
            sender: caller.stamp,
            target,
            subscription_id: subscription,
            generation: PEER_FOLLOW_GENERATION,
        };
        match self.peer_agent_link(&caller.owner, kernel, request).await? {
            RelayPeerResponse::PeerAgentSubscribed { target, alias, .. } => Ok((target, alias)),
            RelayPeerResponse::PeerAgentRefused { refusal, .. } => Err(refused(kernel, refusal)),
            _ => Err(kernel_unreachable(kernel)),
        }
    }

    /// Ends a follow this kernel holds on `kernel`.
    pub async fn unfollow_peer_agent(
        &self,
        sender: &crate::agent::AgentInstance,
        kernel: &str,
        subscription: &str,
    ) -> Result<(), DaemonError> {
        let caller = self.peer_agent_caller(sender, kernel)?;
        let request = RelayPeerRequest::UnsubscribePeerAgent {
            protocol_version: PEER_AGENT_PROTOCOL_VERSION,
            subscription_id: subscription.into(),
            generation: PEER_FOLLOW_GENERATION,
        };
        match self.peer_agent_link(&caller.owner, kernel, request).await? {
            RelayPeerResponse::PeerAgentOutcomeAck { .. } => Ok(()),
            _ => Err(kernel_unreachable(kernel)),
        }
    }

    /// Creates an ordinary agent in `spawn.room` on `kernel`. A retry of the same call after a
    /// lost answer reaches the peer the first attempt created.
    pub async fn spawn_room_peer(
        &self,
        sender: &crate::agent::AgentInstance,
        kernel: &str,
        spawn: RoomPeerSpawn,
    ) -> Result<RoomPeerSpawned, DaemonError> {
        if sender.is_sub_agent() {
            return Err(refused(kernel, PeerAgentRefusal::SubAgentCaller));
        }
        let caller = self.peer_agent_caller(sender, kernel)?;
        let request_id = self.peer_spawn_request_id(sender, &spawn)?;
        let task = if spawn.follow {
            Some(self.peer_follow_task(sender)?)
        } else {
            None
        };
        // The follow is named by the call and the turn's task: a retry in the same turn re-asks
        // for the same follow, and the same call from a later turn holds a follow of its own.
        let follow = task
            .as_ref()
            .map(|(task, _)| crate::transport::relay_peer::PeerFollow {
                subscription_id:
                    crate::durable_state::agent_lifecycle::created_peers::spawn_follow_id(
                        &request_id,
                        task,
                    ),
                generation: PEER_FOLLOW_GENERATION,
            });
        // A retry after a lost answer finds the follow still held, with what it recorded since.
        let still_held = match (&follow, &task) {
            (Some(follow), Some((task, _))) => self
                .owned
                .durable_state_store
                .agent_registration(&follow.subscription_id)?
                .filter(|held| held.live && held.task_id == *task)
                .map(|held| held.source_cursor),
            _ => None,
        };
        let source_cursor = match still_held {
            Some(cursor) => cursor,
            None => self.owned.durable_state_store.agent_source_cursor()?,
        };
        // The follow is held here before the other kernel creates the peer, so a first turn that
        // ends before the answer arrives is recorded and reaches the follow once the peer is known.
        // A follow an earlier attempt holds keeps the peer it names while this one is on its way,
        // so an end arriving meanwhile still reaches the creator as its creator.
        let held = match (&follow, &task) {
            (Some(follow), Some(_)) if still_held.is_some() => Some(follow.subscription_id.clone()),
            (Some(follow), Some((task, prompt))) => {
                let pending = PeerAgentStamp {
                    kernel_id: kernel.into(),
                    room_id: spawn.room.trim().into(),
                    agent_id: follow.subscription_id.clone(),
                };
                Some(self.register_peer_follow(
                    task,
                    prompt,
                    follow.subscription_id.clone(),
                    &pending,
                    source_cursor,
                )?)
            }
            _ => None,
        };
        // The peer lives and dies with its creator. The link is written before the request goes
        // out, named by the request, so a lost answer still leaves the peer to delete.
        let created = CreatedPeer {
            creator_room: sender.session_id().into(),
            creator_agent: sender.id().into(),
            kernel: kernel.into(),
            peer: request_id.clone(),
            created_at_ms: 0,
        };
        // An earlier attempt of this spawn may have written the link and may have created the
        // peer: only a link this attempt wrote is its to take back.
        let link_is_new = self.record_created_peer(created.clone())?;
        let request = RelayPeerRequest::SpawnRoomPeer {
            protocol_version: PEER_AGENT_PROTOCOL_VERSION,
            request_id,
            sender: caller.stamp,
            sender_name: sender
                .alias()
                .unwrap_or_else(|| sender.agent_ref())
                .to_string(),
            room: spawn.room.trim().into(),
            provider: spawn.provider,
            account_profile: spawn.account_profile,
            model: spawn.model,
            effort: spawn.effort,
            alias: spawn.alias,
            prompt: spawn.prompt,
            notify: spawn.notify,
            execution_mode: None,
            permission_level: spawn.permission_level,
            caller_authority: caller.authority,
            follow: follow.clone(),
        };
        let retry = retry_hint(&request);
        let answer = self.peer_agent_send(&caller.owner, kernel, request).await;
        // The other kernel may have created the peer: the follow stays held for the retry.
        let lost = matches!(&answer, Err(error) if error.is_peer_answer_lost());
        let answered = match answer.map_err(|error| unanswered(kernel, &retry, error)) {
            Ok(RelayPeerResponse::RoomPeerSpawned {
                agent,
                alias,
                duplicate,
                ..
            }) => Ok((agent, alias, duplicate)),
            Ok(RelayPeerResponse::PeerAgentRefused { refusal, .. }) => {
                Err(refused(kernel, refusal))
            }
            Ok(_) => Err(kernel_unreachable(kernel)),
            Err(error) => Err(error),
        };
        let (agent, alias, duplicate) = match answered {
            Ok(spawned) => spawned,
            Err(error) => {
                if !lost && link_is_new {
                    self.release_created_peer(created)?;
                }
                if let (Some(registration), Some((task, prompt)), false) = (held, task, lost) {
                    self.owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Unsubscribe {
                            task,
                            prompt,
                            registration,
                        })?;
                }
                return Err(error);
            }
        };
        let follow_registration_id = match (follow, task) {
            (Some(follow), Some((task, prompt))) => {
                let reg_id = self.register_peer_follow(
                    &task,
                    &prompt,
                    follow.subscription_id,
                    &agent,
                    source_cursor,
                )?;
                let trimmed = alias.trim();
                if !trimmed.is_empty() {
                    let _ = self
                        .owned
                        .durable_state_store
                        .set_agent_registration_label(&reg_id, &format!("agent {trimmed}"));
                }
                Some(reg_id)
            }
            _ => None,
        };
        Ok(RoomPeerSpawned {
            agent,
            alias,
            duplicate,
            follow_registration_id,
        })
    }

    /// Deletes the peer a spawn created on another kernel for a creator that has ended. The
    /// kernel finds it by the spawn's request id, whatever its room is called now; a peer that is
    /// not there any more is the outcome asked for.
    pub async fn delete_created_peer_on_kernel(
        &self,
        created: &CreatedPeer,
    ) -> Result<(), DaemonError> {
        let config = self.owned.config_projection.snapshot();
        let Some(owner) = config
            .cloud_relay
            .as_ref()
            .map(|profile| profile.user_id.clone())
            .filter(|owner| !owner.is_empty())
        else {
            return Err(refusal(
                "owner_unverified",
                "this kernel is not signed in to the Cloud account of the creator's owner, so it cannot reach the peer to delete it",
            ));
        };
        let request = RelayPeerRequest::DeleteRoomPeer {
            protocol_version: PEER_AGENT_PROTOCOL_VERSION,
            request_id: created.peer.clone(),
            sender: PeerAgentStamp {
                kernel_id: config.daemon_id,
                room_id: created.creator_room.clone(),
                agent_id: created.creator_agent.clone(),
            },
        };
        match self
            .peer_agent_link(&owner, &created.kernel, request)
            .await?
        {
            RelayPeerResponse::RoomPeerDeleted { .. } => Ok(()),
            // A peer in a room this owner cannot address still exists: the link stays.
            RelayPeerResponse::PeerAgentRefused { refusal, .. } => {
                Err(refused(&created.kernel, refusal))
            }
            _ => Err(kernel_unreachable(&created.kernel)),
        }
    }

    /// One spawn call is one request id, which the receiving kernel remembers with its answer.
    /// The id is derived from what names the call durably: the command id, or else the
    /// caller's running turn and the spawn's arguments. Nothing random, so nothing to lose.
    fn peer_spawn_request_id(
        &self,
        sender: &crate::agent::AgentInstance,
        spawn: &RoomPeerSpawn,
    ) -> Result<String, DaemonError> {
        use sha2::{Digest, Sha256};
        let call = match &spawn.command_id {
            Some(command_id) => serde_json::json!(["command", command_id]),
            None => {
                let session = self.owned.session_store.get_session(sender.session_id())?;
                let turn = self
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, sender.id())
                    .ok_or_else(|| {
                        crate::durable_state::agent_lifecycle::error(
                            "agent spawn on another kernel needs a running turn",
                        )
                    })?;
                serde_json::json!([
                    "turn",
                    turn.id(),
                    spawn.room.trim(),
                    spawn.provider,
                    spawn.account_profile,
                    spawn.model,
                    spawn.effort,
                    spawn.alias,
                    spawn.prompt,
                    spawn.permission_level,
                ])
            }
        };
        let digest = Sha256::digest(serde_json::json!([sender.id(), call]).to_string());
        Ok(digest[..16]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }

    /// A cancel names the caller's turn and its target, so the same call again in that turn,
    /// after a lost answer, is the same request: the other kernel answers it with the receipt of
    /// the turn it first cancelled and leaves any later turn running.
    pub fn peer_cancel_request_id(
        &self,
        sender: &crate::agent::AgentInstance,
        kernel: &str,
        room: &str,
        agent: &str,
    ) -> Result<String, DaemonError> {
        use sha2::{Digest, Sha256};
        let session = self.owned.session_store.get_session(sender.session_id())?;
        let turn = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, sender.id())
            .ok_or_else(|| {
                crate::durable_state::agent_lifecycle::error(
                    "agent cancel on another kernel needs a running turn",
                )
            })?;
        let call = serde_json::json!([
            sender.id(),
            "cancel",
            turn.id(),
            kernel,
            room.trim(),
            agent.trim().trim_start_matches('@'),
        ]);
        let digest = Sha256::digest(call.to_string());
        Ok(digest[..16]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }

    /// The caller's owner must be the Cloud owner both kernels share, and a guest of a room
    /// reaches no agent outside it: it gets the answer of a room that is not there.
    fn peer_agent_caller(
        &self,
        sender: &crate::agent::AgentInstance,
        kernel: &str,
    ) -> Result<PeerAgentCaller, DaemonError> {
        let session = self.owned.session_store.get_session(sender.session_id())?;
        if self.drives_as_room_guest(&session, sender) {
            return Err(room_unavailable(kernel));
        }
        let config = self.owned.config_projection.snapshot();
        let Some(owner) = config
            .cloud_relay
            .as_ref()
            .map(|profile| profile.user_id.clone())
            .filter(|owner| !owner.is_empty() && self.acts_for_room_owner(&session, owner))
        else {
            return Err(refusal(
                "owner_unverified",
                "this kernel is not signed in to the Cloud account of this room's owner, so it cannot reach agents on other kernels",
            ));
        };
        let authority = self.owned.agent_store.effective_execution_config(
            &session,
            sender,
            &self.owned.session_store,
        );
        Ok(PeerAgentCaller {
            owner,
            stamp: PeerAgentStamp {
                kernel_id: config.daemon_id,
                room_id: sender.session_id().into(),
                agent_id: sender.id().into(),
            },
            authority: PeerCallerAuthority {
                mode: authority.mode,
                permission_level: authority.permission_level,
            },
        })
    }

    /// The owner and the stamp `sender` is known by on `kernel`, for a request that is not a
    /// message to an agent; a guest reaches no other kernel.
    pub fn peer_caller_of_agent(
        &self,
        sender: &crate::agent::AgentInstance,
        kernel: &str,
    ) -> Result<(String, PeerAgentStamp), DaemonError> {
        self.peer_agent_caller(sender, kernel)
            .map(|caller| (caller.owner, caller.stamp))
    }

    /// The Cloud owner whose kernels `sender` reaches, under the rules of its peer agent calls.
    pub fn peer_owner_of_agent(
        &self,
        sender: &crate::agent::AgentInstance,
        kernel: &str,
    ) -> Result<String, DaemonError> {
        self.peer_agent_caller(sender, kernel)
            .map(|caller| caller.owner)
    }

    /// Starts a workflow run in a room on another kernel of the same owner.
    pub async fn start_room_workflow_on_peer(
        &self,
        caller: &crate::agent::AgentInstance,
        start: PeerRoomWorkflowStart<'_>,
    ) -> Result<RoomWorkflowStartedOnPeer, DaemonError> {
        self.authorize_current_external_command()?;
        let (owner, sender) = self.peer_caller_of_agent(caller, start.kernel)?;
        match self
            .peer_agent_link(
                &owner,
                start.kernel,
                RelayPeerRequest::StartRoomWorkflow {
                    protocol_version: PEER_AGENT_PROTOCOL_VERSION,
                    request_id: start.request_id,
                    sender,
                    room: start.room.into(),
                    workflow_ref: start.workflow_ref.into(),
                    endpoint_ref: start.endpoint_ref.into(),
                    prompt: start.prompt,
                },
            )
            .await?
        {
            RelayPeerResponse::RoomWorkflowStarted {
                duplicate,
                disposition,
                workflow_run_id,
                queued_prompt_id,
                queue_id,
                workflow_id,
                workflow_alias,
                endpoint_id,
                endpoint_alias,
                status,
                ..
            } => Ok(RoomWorkflowStartedOnPeer {
                kernel_id: start.kernel.to_string(),
                room: start.room.to_string(),
                duplicate,
                disposition,
                workflow_run_id,
                queued_prompt_id,
                queue_id,
                workflow_id,
                workflow_alias,
                endpoint_id,
                endpoint_alias,
                status,
            }),
            RelayPeerResponse::PeerAgentRefused { refusal, .. } => {
                Err(refused(start.kernel, refusal))
            }
            _ => Err(kernel_unreachable(start.kernel)),
        }
    }

    /// The one link to a kernel of the same owner. A kernel that is gone before it takes the
    /// request is unreachable, one gone or silent after it is uncertain; any answer it gave
    /// reaches the caller as it is.
    pub async fn peer_agent_link(
        &self,
        owner: &str,
        kernel: &str,
        request: RelayPeerRequest,
    ) -> Result<RelayPeerResponse, DaemonError> {
        let retry = retry_hint(&request);
        self.peer_agent_send(owner, kernel, request)
            .await
            .map_err(|error| unanswered(kernel, &retry, error))
    }

    /// The request on the link, with the relay's own failure when no answer came back.
    async fn peer_agent_send(
        &self,
        owner: &str,
        kernel: &str,
        request: RelayPeerRequest,
    ) -> Result<RelayPeerResponse, DaemonError> {
        self.peer_send(owner, kernel, request, PEER_AGENT_REQUEST_TIMEOUT)
            .await
    }

    /// One request to a kernel of the same owner and its raw answer, waited for up to `timeout`.
    pub async fn peer_send(
        &self,
        owner: &str,
        kernel: &str,
        request: RelayPeerRequest,
        timeout: std::time::Duration,
    ) -> Result<RelayPeerResponse, DaemonError> {
        // The test link stands for the relay: its transport failures are the relay's.
        #[cfg(any(test, feature = "test-support"))]
        if let Some(link) = peer_agent_link_for_tests::link(kernel) {
            let from = self.owned.config_projection.snapshot().daemon_id;
            return link(from, owner.to_string(), request).await;
        }
        self.send_same_owner_peer_request(owner, kernel, request, timeout)
            .await
    }
}

/// Peer refusals for attachments are decided here: files stay on this kernel.
pub fn refuse_peer_attachments(
    attachments: &[crate::session::PromptAttachment],
) -> Result<(), DaemonError> {
    if attachments.is_empty() {
        Ok(())
    } else {
        Err(attachments_local_only())
    }
}

/// Two kernels in one test process: a request to a registered kernel id reaches its router as
/// the relay would deliver it, after the same-owner admission.
#[cfg(test)]
mod retry_flag_tests {
    use super::*;
    use crate::transport::kernel_protocol::map_kernel_error;

    /// An offline kernel or a lost answer comes back; the caller is told to repeat the call.
    #[test]
    fn a_peer_that_may_answer_on_a_retry_is_reported_as_retryable() {
        for error in [
            kernel_unreachable("builder"),
            uncertain("builder", "make the same call again"),
        ] {
            let mapped = map_kernel_error(&error);
            assert!(mapped.retryable, "{error}");
            assert_eq!(mapped.message, error.to_string());
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod peer_agent_link_for_tests {
    use super::*;
    use std::collections::HashMap;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::{Arc, LazyLock, Mutex};

    type Answer = Pin<Box<dyn Future<Output = Result<RelayPeerResponse, DaemonError>> + Send>>;
    pub type Link = Arc<dyn Fn(String, String, RelayPeerRequest) -> Answer + Send + Sync>;

    struct Linked {
        name: String,
        link: Link,
        local_protocol: u32,
    }

    static LINKS: LazyLock<Mutex<HashMap<String, Linked>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    /// `kernel` answers under its id and under `name`, and runs this release.
    pub fn register(kernel: &str, name: &str, link: Link) {
        LINKS.lock().unwrap().insert(
            kernel.to_string(),
            Linked {
                name: name.to_string(),
                link,
                local_protocol: crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            },
        );
    }

    /// The linked `kernel` advertises `local_protocol`, as an older release does.
    pub fn advertise_local_protocol(kernel: &str, local_protocol: u32) {
        if let Some(linked) = LINKS.lock().unwrap().get_mut(kernel) {
            linked.local_protocol = local_protocol;
        }
    }

    pub fn unregister(kernel: &str) {
        LINKS.lock().unwrap().remove(kernel);
    }

    /// The linked kernels `kernel_ref` names, as the relay would list them.
    pub fn resolve(kernel_ref: &str) -> Vec<chariox_relay::protocol::RelayKernelPresence> {
        LINKS
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, linked)| *id == kernel_ref || linked.name == kernel_ref)
            .map(|(id, linked)| {
                serde_json::from_value(serde_json::json!({
                    "kernel_id": id,
                    "machine_id": linked.name,
                    "public_key": "",
                    "local_protocol": linked.local_protocol,
                }))
                .expect("a presence")
            })
            .collect()
    }

    pub fn link(kernel: &str) -> Option<Link> {
        LINKS
            .lock()
            .unwrap()
            .get(kernel)
            .map(|linked| linked.link.clone())
    }
}
