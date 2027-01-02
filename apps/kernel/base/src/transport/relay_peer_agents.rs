// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Peers across kernels of one owner: the wire shapes an agent on one kernel uses to message,
//! steer, cancel, follow or spawn an ordinary agent in a room of another kernel of its owner.
use crate::provider::{AgentExecutionMode, AgentPermissionLevel};
use serde::{Deserialize, Serialize};

/// The number in every `protocol_version` field: what agents, Apps and workflows on two kernels of one
/// owner say to each other. Both sides take only this exact number, and installed kernels of v0.1.1 and
/// v0.1.2 send and demand 481, so a rise separates every updated kernel from every older one until
/// both are updated. It therefore does not follow `RELAY_PEER_PROTOCOL_VERSION`. Raise it only when an
/// older kernel really cannot read these messages; an optional field it skips is no reason.
/// This is no version-gated fallback: there is one message shape and one path, unchanged since 481.
pub const PEER_AGENT_PROTOCOL_VERSION: u32 = 481;

/// The answer to such a message at any other number.
pub const PEER_AGENT_VERSION_MISMATCH: &str = "peer agent protocol version mismatch: the kernels on the two machines are too far apart to exchange agent messages; update Chariox on the older machine";

/// Who acts, as the sending kernel fills it. The receiving kernel checks `kernel_id` against
/// the authenticated link before it trusts the rest.
/// The recipient records this disposition with its durable inbox message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentMessageDelivery {
    Queued,
    Started,
    Steered,
    /// The recipient read it in a turn that gave it no prompt of its own: nothing is left to deliver.
    AlreadyDelivered,
    Undelivered,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerAgentStamp {
    pub kernel_id: String,
    pub room_id: String,
    pub agent_id: String,
}

/// The App a message comes from, as its verified manifest on the sending kernel names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerAppStamp {
    pub kernel_id: String,
    pub installation_id: String,
    pub app_id: String,
    pub app_display_name: String,
}

/// An agent of a room on the receiving kernel: id, ref or alias, in a room id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerAgentAddress {
    pub room: String,
    pub agent: String,
}

/// The caller's effective authority on its own kernel. The receiving kernel lowers it to its
/// own record of the target room and never trusts more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerCallerAuthority {
    pub mode: AgentExecutionMode,
    pub permission_level: AgentPermissionLevel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerFollow {
    pub subscription_id: String,
    pub generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerEventKind {
    TurnEnded,
    TurnFailed,
    SourceLost,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PeerAgentOutcome {
    Event {
        subscription_id: String,
        source: PeerAgentStamp,
        occurrence_id: String,
        event: PeerEventKind,
        /// The followed agent's final answer, as a follower on its own kernel gets it.
        public_answer: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owners_consent: Option<bool>,
    },
    /// The answer to a message the receiving kernel's agent sent with a reply requested.
    Reply {
        request_id: String,
        source: PeerAgentStamp,
        occurrence_id: String,
        success: bool,
        public_answer: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owners_consent: Option<bool>,
    },
}

impl PeerAgentOutcome {
    /// Builds a peer agent event outcome with an explicit owner-consent decision.
    pub fn event(
        subscription_id: String,
        source: PeerAgentStamp,
        occurrence_id: String,
        event: PeerEventKind,
        public_answer: Option<serde_json::Value>,
        owners_consent: bool,
    ) -> Self {
        Self::Event {
            subscription_id,
            source,
            occurrence_id,
            event,
            public_answer,
            owners_consent: Some(owners_consent),
        }
    }

    /// Builds a peer agent reply outcome with an explicit owner-consent decision.
    pub fn reply(
        request_id: String,
        source: PeerAgentStamp,
        occurrence_id: String,
        success: bool,
        public_answer: Option<serde_json::Value>,
        owners_consent: bool,
    ) -> Self {
        Self::Reply {
            request_id,
            source,
            occurrence_id,
            success,
            public_answer,
            owners_consent: Some(owners_consent),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerOutcomeAck {
    Accepted,
    Duplicate,
    UnknownSubscription,
}

/// Why the receiving kernel did not act. `RoomUnavailable` covers an unknown room, another
/// owner's room and a hidden room alike, so a caller learns nothing it cannot address.
/// `kernel_unreachable`, `uncertain` and `owner_unverified` never cross the wire: the sending
/// kernel decides them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum PeerAgentRefusal {
    RoomUnavailable,
    AgentUnavailable,
    Ambiguous,
    MoreAuthority {
        mode: AgentExecutionMode,
        permission_level: AgentPermissionLevel,
    },
    SubAgentCaller,
    AttachmentsLocalOnly,
    AgentDeadlineReached {
        message: String,
    },
    WorkflowStartRefused {
        message: String,
    },
}

#[cfg(test)]
mod shapes {
    use super::*;
    use crate::transport::relay_peer::{
        RelayPeerRequest, RelayPeerResponse, RELAY_PEER_PROTOCOL_VERSION,
    };

    /// Every variant of the cross-kernel peer link, pinned in `fixtures/peer-agent-link-protocol.json`
    /// with its protocol number zeroed, so a shape change is a deliberate fixture change.
    #[test]
    fn peer_agent_link_shapes_match_the_fixture() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../fixtures/peer-agent-link-protocol.json"
        ))
        .unwrap();
        assert_eq!(fixture["peer"], RELAY_PEER_PROTOCOL_VERSION);
        // Installed kernels take only 481: see the constant before you change this line.
        assert_eq!(PEER_AGENT_PROTOCOL_VERSION, 481);
        let a = PeerAgentStamp {
            kernel_id: "kernel-a".into(),
            room_id: "room-a".into(),
            agent_id: "agent-a".into(),
        };
        let a2 = a.clone();
        let b = PeerAgentStamp {
            kernel_id: "kernel-b".into(),
            room_id: "room-b".into(),
            agent_id: "agent-b".into(),
        };
        let target = PeerAgentAddress {
            room: "room-b".into(),
            agent: "peer".into(),
        };
        let authority = PeerCallerAuthority {
            mode: AgentExecutionMode::Build,
            permission_level: AgentPermissionLevel::Required,
        };
        let v = PEER_AGENT_PROTOCOL_VERSION;
        let requests = vec![
            RelayPeerRequest::PeerAgentMessage {
                protocol_version: v,
                request_id: "request-1".into(),
                sender: a.clone(),
                target: target.clone(),
                message: "parser.rs is mine".into(),
                urgent: true,
                reply_requested: false,
                caller_authority: authority,
                owners_consent: None,
            },
            RelayPeerRequest::PeerAppMessage {
                protocol_version: v,
                request_id: "request-6".into(),
                sender: PeerAppStamp {
                    kernel_id: "kernel-a".into(),
                    installation_id: "app-1".into(),
                    app_id: "com.chariox.todo".into(),
                    app_display_name: "Todo".into(),
                },
                target: target.clone(),
                message: "Todo due now".into(),
            },
            RelayPeerRequest::PeerAgentCancel {
                protocol_version: v,
                request_id: "request-2".into(),
                sender: a.clone(),
                target: target.clone(),
                caller_authority: authority,
            },
            RelayPeerRequest::SubscribePeerAgent {
                protocol_version: v,
                request_id: "request-3".into(),
                sender: a.clone(),
                target,
                subscription_id: "follow-1".into(),
                generation: 2,
            },
            RelayPeerRequest::UnsubscribePeerAgent {
                protocol_version: v,
                subscription_id: "follow-1".into(),
                generation: 3,
            },
            RelayPeerRequest::SpawnRoomPeer {
                protocol_version: v,
                request_id: "request-4".into(),
                sender: a,
                sender_name: "Lead".into(),
                room: "room-b".into(),
                provider: "claude".into(),
                account_profile: None,
                model: Some("haiku".into()),
                effort: Some("low".into()),
                alias: Some("reviewer".into()),
                prompt: Some("review parser.rs".into()),
                execution_mode: Some(AgentExecutionMode::Plan),
                permission_level: Some(AgentPermissionLevel::Required),
                caller_authority: authority,
                follow: Some(PeerFollow {
                    subscription_id: "follow-2".into(),
                    generation: 1,
                }),
            },
            RelayPeerRequest::DeleteRoomPeer {
                protocol_version: v,
                request_id: "request-4".into(),
                sender: a2.clone(),
            },
            RelayPeerRequest::StartRoomWorkflow {
                protocol_version: v,
                request_id: "request-5".into(),
                sender: a2,
                room: "room-b".into(),
                workflow_ref: "deploy".into(),
                endpoint_ref: "default".into(),
                prompt: Some("ship release".into()),
            },
            RelayPeerRequest::DeliverPeerAgentOutcome {
                protocol_version: v,
                delivery_id: "delivery-1".into(),
                outcome: PeerAgentOutcome::Event {
                    subscription_id: "follow-1".into(),
                    source: b.clone(),
                    occurrence_id: "turn-7".into(),
                    event: PeerEventKind::TurnEnded,
                    public_answer: Some(serde_json::json!({"excerpt": "done"})),
                    owners_consent: None,
                },
            },
            RelayPeerRequest::DeliverPeerAgentOutcome {
                protocol_version: v,
                delivery_id: "delivery-2".into(),
                outcome: PeerAgentOutcome::Reply {
                    request_id: "request-1".into(),
                    source: b.clone(),
                    occurrence_id: "turn-8".into(),
                    success: true,
                    public_answer: Some(serde_json::json!({"text": "done"})),
                    owners_consent: None,
                },
            },
        ];
        let responses = vec![
            RelayPeerResponse::PeerAgentAccepted {
                protocol_version: v,
                duplicate: false,
                target: b.clone(),
                delivery: Some(AgentMessageDelivery::Steered),
            },
            RelayPeerResponse::PeerAppMessageAccepted {
                protocol_version: v,
                duplicate: false,
                prompt_id: "prompt-1".into(),
            },
            RelayPeerResponse::PeerAgentSubscribed {
                protocol_version: v,
                subscription_id: "follow-1".into(),
                generation: 2,
                target: b.clone(),
                alias: None,
            },
            RelayPeerResponse::RoomPeerSpawned {
                protocol_version: v,
                duplicate: true,
                agent: b,
                alias: "reviewer".into(),
            },
            RelayPeerResponse::RoomPeerDeleted {
                protocol_version: v,
                duplicate: true,
            },
            RelayPeerResponse::RoomWorkflowStarted {
                protocol_version: v,
                duplicate: false,
                disposition: "invoked".into(),
                workflow_run_id: "run-1".into(),
                queued_prompt_id: None,
                queue_id: None,
                workflow_id: "workflow-1".into(),
                workflow_alias: Some("deploy".into()),
                endpoint_id: "endpoint-1".into(),
                endpoint_alias: Some("default".into()),
                status: Some("running".into()),
            },
            RelayPeerResponse::PeerAgentOutcomeAck {
                protocol_version: v,
                ack: PeerOutcomeAck::UnknownSubscription,
            },
            RelayPeerResponse::PeerAgentRefused {
                protocol_version: v,
                refusal: PeerAgentRefusal::MoreAuthority {
                    mode: AgentExecutionMode::Build,
                    permission_level: AgentPermissionLevel::Yolo,
                },
            },
            RelayPeerResponse::PeerAgentRefused {
                protocol_version: v,
                refusal: PeerAgentRefusal::RoomUnavailable,
            },
            RelayPeerResponse::PeerAgentRefused {
                protocol_version: v,
                refusal: PeerAgentRefusal::WorkflowStartRefused {
                    message: "workflow `missing` was not found".into(),
                },
            },
            RelayPeerResponse::PeerAgentRefused {
                protocol_version: v,
                refusal: PeerAgentRefusal::AgentDeadlineReached {
                    message: "This agent’s time limit ended at 2026-11-19 17:00:00 UTC. Start a new agent for new work.".into(),
                },
            },
        ];
        for request in &requests {
            let wire = serde_json::to_value(request).unwrap();
            assert_eq!(
                &serde_json::from_value::<RelayPeerRequest>(wire).unwrap(),
                request
            );
        }
        for response in &responses {
            let wire = serde_json::to_value(response).unwrap();
            assert_eq!(
                &serde_json::from_value::<RelayPeerResponse>(wire).unwrap(),
                response
            );
        }
        let mut wire = serde_json::json!({"requests": requests, "responses": responses});
        for collection in ["requests", "responses"] {
            for message in wire[collection].as_array_mut().unwrap() {
                message["protocol_version"] = 0.into();
            }
        }
        assert_eq!(wire["requests"], fixture["requests"]);
        assert_eq!(wire["responses"], fixture["responses"]);
        use sha2::{Digest, Sha256};
        let deadline = wire["responses"].as_array().unwrap().last().unwrap();
        assert_eq!(
            format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(deadline).unwrap())
            ),
            "f8f95c5976539ed4d027aa1e56b9a66959be0c5fc3ff7a26602302ddf95ef320"
        );
    }

    #[test]
    fn row_3025_peer_agent_subscribed_carries_optional_alias_at_peer_492() {
        const { assert!(crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION >= 492) };
        assert_eq!(PEER_AGENT_PROTOCOL_VERSION, 481);
        let stamp = PeerAgentStamp {
            kernel_id: "k-worker".into(),
            room_id: "room-b".into(),
            agent_id: "agent-0123456789abcdef0123456789abcdef".into(),
        };
        let with_alias = RelayPeerResponse::PeerAgentSubscribed {
            protocol_version: PEER_AGENT_PROTOCOL_VERSION,
            subscription_id: "follow-1".into(),
            generation: 1,
            target: stamp.clone(),
            alias: Some("helper-b".into()),
        };
        let wire = serde_json::to_value(&with_alias).unwrap();
        assert_eq!(wire["alias"], "helper-b");
        assert_eq!(
            serde_json::from_value::<RelayPeerResponse>(wire).unwrap(),
            with_alias
        );

        let without_alias = serde_json::json!({
            "kind": "peer_agent_subscribed",
            "protocol_version": PEER_AGENT_PROTOCOL_VERSION,
            "subscription_id": "follow-2",
            "generation": 1,
            "target": stamp,
        });
        assert_eq!(
            serde_json::from_value::<RelayPeerResponse>(without_alias).unwrap(),
            RelayPeerResponse::PeerAgentSubscribed {
                protocol_version: PEER_AGENT_PROTOCOL_VERSION,
                subscription_id: "follow-2".into(),
                generation: 1,
                target: stamp,
                alias: None,
            }
        );
    }
}
