//! Tracks links between a creator agent and peers it spawned in other rooms. Ending, closing,
//! archiving, or deleting a creator agent or its room never deletes peers in other rooms; the
//! link is released once the creator or its room is deleted (`router/created_peer_release.rs`).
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

    /// Whether the creator agent itself was directly deleted (`agent.deleted`). Closing,
    /// archiving, or deleting the creator's Room (or an unreachable kernel) never deletes peers
    /// started in other Rooms.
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
