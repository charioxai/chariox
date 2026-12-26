// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use serde::{Deserialize, Deserializer, Serialize};

use super::NotificationOptionValue;
use crate::session::{
    AgentHttpMethod, AgentHttpOptionsRequest, AgentHttpParser, AgentHttpResponseMode,
    AgentTriggerBusyPolicy, AgentTriggerNotificationSource, AgentTriggerRepeat,
    WorkflowScheduleOverlapPolicy, WorkflowScheduleTrigger,
};

/// Protocol 1006: what fires a new agent trigger. HTTP and schedule take the Workflows
/// panel's trigger options; anything left out takes the publication or schedule default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentTriggerSourceRequest {
    Http {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        route: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        methods: Vec<AgentHttpMethod>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parser: Option<AgentHttpParser>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<AgentHttpResponseMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sync_timeout_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        poll_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input_schema: Option<serde_json::Value>,
    },
    Schedule {
        trigger: WorkflowScheduleTrigger,
        repeat: AgentTriggerRepeat,
        /// Omitted means skip, as `/wait-every` always did.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        overlap_policy: Option<WorkflowScheduleOverlapPolicy>,
        /// Omitted means the workflow schedule default, `null` never stops, N stops after N firings.
        #[serde(
            default,
            deserialize_with = "present_value",
            skip_serializing_if = "Option::is_none"
        )]
        max_runs: Option<Option<u64>>,
    },
    /// Subscribes the agent to a workflow exit or an App event; every occurrence is queued.
    Notification {
        source: AgentTriggerNotificationSource,
        /// Values for the source's declared options; occurrences that differ wake no one.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        options: Vec<NotificationOptionValue>,
        /// The trigger ends after its first delivered occurrence.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        once: bool,
    },
}

impl AgentTriggerSourceRequest {
    /// An HTTP trigger with the publication defaults: `/`, GET and POST, JSON body, async.
    pub fn http() -> Self {
        Self::from_http_options(AgentHttpOptionsRequest::default())
    }

    pub fn from_http_options(options: AgentHttpOptionsRequest) -> Self {
        Self::Http {
            route: options.route,
            methods: options.methods,
            parser: options.parser,
            mode: options.mode,
            sync_timeout_ms: options.sync_timeout_ms,
            poll_ms: options.poll_ms,
            input_schema: options.input_schema,
        }
    }

    /// The `/wait-in` and `/wait-every` schedule: a fixed interval, skipped while busy, never done.
    pub fn interval(every_seconds: u64, repeat: AgentTriggerRepeat) -> Self {
        Self::Schedule {
            trigger: WorkflowScheduleTrigger::interval(every_seconds),
            repeat,
            overlap_policy: None,
            max_runs: (repeat == AgentTriggerRepeat::Every).then_some(None),
        }
    }
}

/// Tells a field sent as `null` from one left out.
fn present_value<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<u64>>, D::Error> {
    Option::<u64>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateAgentTriggerRequest {
    pub session_id: String,
    pub agent_id: String,
    pub source: AgentTriggerSourceRequest,
    /// What a firing does while the agent runs a turn; omitted means queue. A notification
    /// trigger always queues and refuses a value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy_policy: Option<AgentTriggerBusyPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

/// Changes only the fields that are present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateAgentTriggerRequest {
    pub session_id: String,
    pub trigger_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy_policy: Option<AgentTriggerBusyPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Protocol 1087: a new key for the address of an HTTP trigger; the old address is refused.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new_key: bool,
    /// Protocol 1091: what the agents of an HTTP trigger's visitors may use, by name. Only the
    /// names here change; an unknown one refuses the whole request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visitor_access: Option<std::collections::BTreeMap<String, bool>>,
    /// Protocol 1111: strangers may open this HTTP trigger's public address. Off until the owner
    /// (or the owner's own agent) opens it; Room collaborators are refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_to_everybody: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteAgentTriggerRequest {
    pub session_id: String,
    pub trigger_id: String,
}

/// Protocol 901: sends a trigger firing the provider did not confirm once
/// more, following the trigger's busy policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResendTriggerDeliveryRequest {
    pub session_id: String,
    pub prompt_id: String,
    /// Protocol 1070: a visitor of a trigger's page; only a request they sent is sent again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visitor: Option<String>,
}

/// MP-08/MP-10/MP-11: external input is data; authority remains the local owner.
/// `input` is what the trigger's parser made of the request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvokeAgentTriggerRequest {
    pub session_id: String,
    pub trigger_id: String,
    pub input: serde_json::Value,
    /// The request body as it arrived, so a webhook signature can still be checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<AgentTriggerHttpBody>,
    /// Protocol 1070: the value `OpenAgentTriggerVisitor` gave this browser. A program sends none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visitor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentTriggerHttpBody {
    pub body_base64: String,
    pub content_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AgentTriggerInvocation {
    Accepted {
        prompt_id: String,
        outcome: crate::session::AgentTriggerOutcome,
        /// The visitor whose request this is; it reads the answer.
        visitor: String,
    },
    Offline,
    Disabled,
    Busy,
    PayloadTooLarge,
    /// Protocol 1079: this agent cannot be kept apart from its owner's files, so it answers no
    /// visitor. A program is never refused this way.
    VisitorsRefused,
    /// Protocol 1111: strangers have sent this address all the requests it takes in one day.
    LimitReached,
    /// The input does not match the trigger's input schema; nothing was delivered.
    InvalidInput {
        message: String,
    },
}

/// Protocol 1006: what an HTTP gateway needs to route and parse a request, and nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadAgentTriggerHttpOptionsRequest {
    pub session_id: String,
    pub trigger_id: String,
}

/// Protocol 1006: the reply of one HTTP firing, for a sync response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadAgentTriggerReplyRequest {
    pub session_id: String,
    pub trigger_id: String,
    pub prompt_id: String,
    /// Protocol 1070: whoever sent the request.
    pub visitor: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AgentTriggerReply {
    /// The agent has not finished the firing's turn.
    Pending,
    Completed {
        text: String,
    },
    /// Protocol 1070: another conversation joined the turn; `text` is what was written before.
    AnsweredElsewhere {
        text: String,
    },
    /// The turn ended without an answer: stopped or failed.
    Failed {
        message: String,
    },
}

/// Protocol 1079: whether an agent's address takes visitors, for its owner's trigger menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadAgentVisitorAccessRequest {
    pub session_id: String,
    pub agent_id: String,
}

/// Protocol 1070: recognises a browser that comes back, or gives a new one its value. The value
/// belongs to this trigger; one the kernel does not know is a new visitor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenAgentTriggerVisitorRequest {
    pub session_id: String,
    pub trigger_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visitor: Option<String>,
}

/// Protocol 1070: a visitor's own requests and the answers to them, newest page first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadAgentTriggerTranscriptRequest {
    pub session_id: String,
    pub trigger_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visitor: Option<String>,
    /// Requests before this `position`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<u64>,
}

/// Protocol 1070: a picture an answer names, by its place in that turn's `images`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadAgentTriggerPictureRequest {
    pub session_id: String,
    pub trigger_id: String,
    pub visitor: String,
    pub prompt_id: String,
    pub image: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentTriggerVisitorPage {
    pub ingress_id: String,
    /// For the page server: whose output may change this page. A visitor's own agent once they
    /// have one, before that the trigger's.
    pub agent_id: String,
    pub agent_alias: String,
    pub enabled: bool,
    pub online: bool,
    /// Protocol 1079: false when this agent answers no visitor.
    pub takes_visitors: bool,
    pub turns: Vec<AgentTriggerVisitorTurn>,
    pub next_before: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentTriggerVisitorTurn {
    pub position: u64,
    pub prompt_id: String,
    /// The request as the trigger's parser read it, without the owner's instruction.
    pub input: serde_json::Value,
    pub sent_at_ms: u64,
    pub state: AgentTriggerVisitorTurnState,
    pub finished_at_ms: Option<u64>,
    pub answers: Vec<AgentTriggerVisitorAnswer>,
    /// The answer, or the rest of it, belongs to another conversation.
    pub answered_elsewhere: bool,
    /// The provider did not confirm the request; the visitor may send it once more.
    pub not_confirmed: bool,
    /// Pictures the answers name by a path in the agent's workspace.
    pub images: Vec<String>,
    /// Protocol 1079: the agent that got this request knows nothing of the ones before it.
    pub new_conversation: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentTriggerVisitorTurnState {
    Waiting,
    Working,
    Done,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTriggerVisitorAnswer {
    pub text: String,
    pub at_ms: u64,
}
