// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Tracks `created_peers` links for agents a room agent spawned in other rooms (on this kernel or
//! another). Ending, closing, archiving, or deleting an agent or its room ends only what lives in
//! that same room: peers in other rooms stay alive, and the creator's `created_peers` link is
//! released once the creator or its room is deleted.
use super::CommandRouter;
use crate::error::DaemonError;
use crate::runtime::state::peer_agent_inbound::peer_spawn_key;
use crate::transport::relay_peer::{
    RelayPeerRequest, RelayPeerResponse, PEER_AGENT_PROTOCOL_VERSION,
};
use std::time::Duration;

/// How often the pass runs without a delete to trigger it: it finishes releasing links left by a
/// restart or interrupted delete.
const RELEASE_INTERVAL: Duration = Duration::from_secs(30);

impl CommandRouter {
    /// Runs for the life of the kernel.
    pub(crate) async fn run_created_peer_release(&self) {
        loop {
            self.finish_created_peers().await;
            tokio::time::sleep(RELEASE_INTERVAL).await;
        }
    }

    /// An agent or room that ended may have left `created_peers` links behind: release those links
    /// now in the background without touching any surviving peers in other rooms or kernels.
    pub(super) fn finish_created_peers_in_background(&self) {
        let router = self.clone();
        tokio::spawn(async move { router.finish_created_peers().await });
    }

    /// Releases `created_peers` links for every creator agent or creator room that has been
    /// deleted, without deleting the peers living in other rooms or on other kernels. Returns how
    /// many links it released.
    pub(crate) async fn finish_created_peers(&self) -> usize {
        let _one_pass = self
            .runtime_state
            .created_peer_release_lock()
            .lock_owned()
            .await;
        let links = match self.runtime_state.durable_state_store().created_peers() {
            Ok(links) => links,
            Err(error) => {
                tracing::warn!(%error, "created peers: the links could not be read; retried on the next pass");
                return 0;
            }
        };
        let mut finished = 0;
        for link in links {
            let room_deleted = self
                .runtime_state
                .session_deletion_recorded(&link.creator_room);
            let creator_deleted =
                room_deleted || self.runtime_state.created_peer_creator_ended(&link);
            if !creator_deleted {
                continue;
            }
            match self.runtime_state.release_created_peer(link) {
                Ok(()) => finished += 1,
                Err(error) => {
                    tracing::warn!(%error, "created peers: the link for a deleted creator could not be released; retried on the next pass")
                }
            }
        }
        finished
    }

    /// A creator on another kernel ended: an agent already running in a Room on this kernel stays
    /// alive (ending/deleting an agent or Room on another kernel never ends work in this Room). A
    /// spawn that has not created it yet is answered first (it holds the claim) or cancelled: this
    /// notice is remembered as the spawn's answer, so a late spawn creates nothing.
    pub(super) async fn delete_room_peer(
        &self,
        kernel: &str,
        owner: &str,
        request: RelayPeerRequest,
    ) -> Result<RelayPeerResponse, DaemonError> {
        let RelayPeerRequest::DeleteRoomPeer {
            protocol_version: PEER_AGENT_PROTOCOL_VERSION,
            request_id,
            sender: _,
        } = request
        else {
            return Err(crate::durable_state::agent_lifecycle::error(
                crate::transport::relay_peer::PEER_AGENT_VERSION_MISMATCH,
            ));
        };
        if request_id.trim().is_empty() || request_id.len() > 128 {
            return Err(crate::durable_state::agent_lifecycle::error(
                "invalid peer request id",
            ));
        }
        let _in_flight = self
            .runtime_state
            .claim_peer_spawn_when_free(kernel, &request_id)
            .await;
        let deleted = |duplicate| RelayPeerResponse::RoomPeerDeleted {
            protocol_version: PEER_AGENT_PROTOCOL_VERSION,
            duplicate,
        };
        let spawn_key = peer_spawn_key(kernel, &request_id);
        let Some(peer) = self
            .runtime_state
            .list_agents()
            .into_iter()
            .find(|agent| agent.spawn_key() == Some(spawn_key.as_str()))
        else {
            self.runtime_state
                .durable_state_store()
                .remember_peer_agent_request_answer(
                    kernel,
                    &request_id,
                    &serde_json::to_string(&deleted(true)).map_err(|error| {
                        crate::durable_state::agent_lifecycle::error(error.to_string())
                    })?,
                )?;
            return Ok(deleted(true));
        };
        if let Err(refusal) = self
            .runtime_state
            .peer_room_of_owner(owner, peer.session_id())
        {
            return Ok(RelayPeerResponse::PeerAgentRefused {
                protocol_version: PEER_AGENT_PROTOCOL_VERSION,
                refusal,
            });
        }
        // Keep the existing peer alive in its own Room; acknowledge the link release cleanly.
        Ok(deleted(false))
    }
}
