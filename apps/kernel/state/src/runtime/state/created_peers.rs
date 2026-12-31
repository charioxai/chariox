//! Peers a room agent created in other rooms end with it. This module keeps the link between a
//! creator and each peer it made, and says whether the creator has ended; the router deletes
//! the peers (`router/created_peer_release.rs`).
use super::*;
use crate::durable_state::agent_lifecycle::created_peers::CreatedPeer;
use crate::durable_state::agent_lifecycle::{Operation, Outcome};
use crate::error::DaemonError;

impl KernelRuntimeState {
    /// Whether this call wrote the link: an earlier attempt of the same spawn may have, and its
    /// peer may exist.
    pub fn record_created_peer(&self, mut peer: CreatedPeer) -> Result<bool, DaemonError> {
        peer.created_at_ms = crate::session::unix_epoch_ms();
        match self
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::RecordCreatedPeer { peer })?
        {
            Outcome::CreatedPeerRecorded { inserted } => Ok(inserted),
            _ => Err(crate::durable_state::agent_lifecycle::error(
                "created peer recorded without an outcome",
            )),
        }
    }

    pub fn release_created_peer(&self, peer: CreatedPeer) -> Result<(), DaemonError> {
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::ReleaseCreatedPeer { peer })
            .map(|_| ())
    }

    /// Whether the creator is permanently deleted: its Room was deleted while active, or the
    /// creator agent itself was deleted. Closing or archiving a Room (or an unreachable kernel)
    /// does not delete the peers it started in other Rooms.
    pub fn created_peer_creator_ended(&self, link: &CreatedPeer) -> bool {
        self.creator_permanently_deleted(Some(&link.creator_room), &link.creator_agent, None)
    }

    pub fn agent(&self, agent_id: &str) -> Option<crate::agent::AgentInstance> {
        self.owned.agent_store.get_agent(agent_id).ok()
    }

    /// The room of `owner` that `room` names here, as a peer request from another kernel
    /// addresses it.
    pub fn peer_room_of_owner(
        &self,
        owner: &str,
        room: &str,
    ) -> Result<String, crate::transport::relay_peer::PeerAgentRefusal> {
        self.peer_room(owner, room)
            .map(|room| room.id().to_string())
    }

    /// One release pass at a time on this kernel.
    pub fn created_peer_release_lock(&self) -> Arc<tokio::sync::Mutex<()>> {
        self.created_peer_release.clone()
    }
}
