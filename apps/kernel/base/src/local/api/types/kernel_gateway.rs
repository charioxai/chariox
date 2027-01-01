// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

/// Protocol 568: whom a request forwarded by a kernel gateway acts for. The
/// target kernel makes its own human-only decision from it; `grant_id` is audit
/// text there, because the grant lives on the origin kernel only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnBehalfOf {
    pub origin_kernel: String,
    /// What the origin kernel is called to its owner (`<machine>/<alias>`), shown in the
    /// target's paired clients; absent when the origin has no alias.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_name: Option<String>,
    pub grant_id: String,
    pub harness: String,
    /// Peer 464 (row 1176): the origin kernel vouches, from its own record, that the sender is one
    /// of the owner's assistants. The target then takes its App-view requests as the assistant's
    /// (the person's App views, through the agent gates); without it they are refused as any
    /// forwarding agent's (row 1177).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub assistant: bool,
    /// Local 1075 (row 1936): the origin kernel vouches, from its own record, that the agent works on a message the
    /// person wrote. Sent with call and Inbox requests and a few others, to a kernel that says it reads it; without it
    /// the phone gives an agent of another kernel no words of a call. With a pairing it says more: that nobody else, no
    /// other agent either, wrote in that turn. Without it nothing is paired (row 2823).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub person_asked: bool,
    /// Row 2775: whether the owner stands behind the sender, from the origin kernel's own record. `false`: it works
    /// on a guest's words. Absent: the origin does not say. Sent with every request to a kernel that reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owners_consent: Option<bool>,
    /// Row 2853: the agent's id on the origin kernel, the same in every run of it; `grant_id` names one run. The
    /// person's "Always for this agent" is kept under it. Sent where `owners_consent` is; absent for a sender that is
    /// no Room's agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

impl OnBehalfOf {
    /// The sender's grant with the kernel that gave it: what the target keeps that kernel's word
    /// about the grant under.
    pub fn requester(&self) -> String {
        format!("{}:{}", self.origin_kernel, self.grant_id)
    }

    /// The agent with its kernel. An origin that does not name the agent names only its run.
    pub fn agent_there(&self) -> String {
        match self
            .agent_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            Some(agent) => format!("{}:{agent}", self.origin_kernel),
            None => self.requester(),
        }
    }

    pub fn is_owner_assistant(&self) -> bool {
        self.assistant
            && self
                .grant_id
                .starts_with(crate::boundary_constants::REACH_PREFIX)
    }
}

/// Protocol 568: the kernels this kernel's gateway can forward to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListGatewayKernelsRequest {}

/// Read the outcome recorded for one command sent through the same gateway grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetGatewayCommandStatusRequest {
    pub command_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum GatewayCommandStatus {
    NotRun,
    Running,
    Ran { result: GatewayCommandResult },
    Interrupted { next_step: String },
    Expired { next_step: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayCommandResult {
    Response(serde_json::Value),
    Error {
        code: String,
        message: String,
        retryable: bool,
    },
}

/// Protocol 568, human-only: pair this kernel's gateway with a self-hosted kernel
/// through the terminal pairing link that kernel made. A scoped relay needs the
/// operator's CLIENT transport token as well; it is stored privately and never returned.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinKernelLinkRequest {
    pub link: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_token: Option<String>,
}

impl std::fmt::Debug for JoinKernelLinkRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JoinKernelLinkRequest")
            .finish_non_exhaustive()
    }
}

/// Protocol 568, human-only: drop a paired kernel from this kernel's gateway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgetGatewayKernelRequest {
    pub name: String,
}

/// Protocol 568: one attachment a gateway keeps alive for its agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GatewayAttachmentRef {
    pub session_id: String,
    pub attachment_id: String,
}

/// Protocol 568: a terminal heartbeat for attachments a gateway opened for an
/// agent. A relay terminal's attachment lapses after about 30 s without one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeartbeatAttachmentsRequest {
    pub attachments: Vec<GatewayAttachmentRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayKernelStatus {
    Online,
    Offline,
    /// The kernel is reachable but its owner removed this gateway there: pair it again.
    Unpaired,
}

/// Whether a listed kernel is new enough for this kernel's gateway: the same rule as the
/// `kernel_update_needed` refusal (its protocol is below the one the gateway needs, or it reports
/// none). It answers "can this kernel's gateway use it", not "can a client open it": the web keeps
/// its own, lower minimum, so a kernel can be `update_needed` here and open there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayKernelUpdate {
    Current,
    UpdateNeeded,
}

/// Where the kernel list comes from (the inventory source).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayKernelVia {
    Hosted,
    SelfHosted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayKernel {
    /// What `--kernel` accepts: the machine's name when it is the user's only kernel
    /// there, else `<machine>/<label>`.
    pub name: String,
    pub kernel_id: String,
    /// The kernel's own name within its machine (its alias, else its id).
    pub label: String,
    pub machine_id: String,
    #[serde(default)]
    pub machine_alias: Option<String>,
    pub status: GatewayKernelStatus,
    /// Wall clock of the last inventory refresh that listed it online.
    pub last_seen_ms: u64,
    /// Whether the kernel speaks the gateway `on_behalf_of` contract.
    pub gateway_ready: bool,
    pub via: GatewayKernelVia,
    /// The local protocol the kernel last reported (its own registration, or its status answer
    /// for a paired kernel); `null` for a kernel too old to report one. Kept while it is offline.
    #[serde(default)]
    pub protocol: Option<u32>,
    /// Computed by this kernel from `protocol`; see [`GatewayKernelUpdate`].
    pub update: GatewayKernelUpdate,
    /// Origin when an Assistant paired this kernel (`None` when the person did).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
}

/// The word that names every kernel of the owner. A kernel really named `all` is addressed by
/// its kernel id.
pub const ALL_KERNELS: &str = "all";

/// Which kernels a gateway request goes to: one name (`"b3"`), several (`["b3", "mac"]`) or
/// every kernel of the owner (`"all"`), whatever any screen shows as selected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KernelTarget {
    One(String),
    Several(KernelSet),
}

/// A target that is answered one entry per kernel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KernelSet {
    Named(Vec<String>),
    All,
}

impl Serialize for KernelTarget {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::One(name) => serializer.serialize_str(name),
            Self::Several(KernelSet::Named(names)) => names.serialize(serializer),
            Self::Several(KernelSet::All) => serializer.serialize_str(ALL_KERNELS),
        }
    }
}

impl<'de> Deserialize<'de> for KernelTarget {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Name(String),
            Names(Vec<String>),
        }
        match Wire::deserialize(deserializer)? {
            Wire::Name(name) if name == ALL_KERNELS => Ok(Self::Several(KernelSet::All)),
            Wire::Name(name) => Ok(Self::One(name)),
            Wire::Names(names) => {
                let mut kept: Vec<String> = Vec::new();
                for name in names {
                    let name = name.trim().to_string();
                    if name.is_empty() || name == ALL_KERNELS {
                        return Err(serde::de::Error::custom(
                            "a kernel list names kernels one by one; use \"all\" alone for every kernel, and no blank names",
                        ));
                    }
                    if !kept.contains(&name) {
                        kept.push(name);
                    }
                }
                if kept.is_empty() {
                    return Err(serde::de::Error::custom(
                        "a kernel list needs at least one kernel; use \"all\" for every kernel",
                    ));
                }
                Ok(Self::Several(KernelSet::Named(kept)))
            }
        }
    }
}

/// The code a kernel answers with when the request names something that does not exist there
/// (a modem on a server, a capability the machine lacks): not a failure, the machine has
/// nothing to change.
pub const NOT_APPLICABLE_CODE: &str = "request_not_applicable";

/// The answer to a request sent to several kernels: one entry per kernel it was meant for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayFanOutEntry {
    /// What `--kernel` accepts for the kernel, or what this kernel is called to its owner.
    pub kernel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_id: Option<String>,
    #[serde(flatten)]
    pub outcome: GatewayFanOutOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum GatewayFanOutOutcome {
    /// The kernel ran the request; `response` is its own answer.
    Answered { response: serde_json::Value },
    /// The kernel has no such request or setting: skipped, never an error.
    NotApplicable { reason: String },
    /// The kernel could not run it (offline, refused): its own code and the next step.
    Failed { error: GatewayFanOutFailure },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayFanOutFailure {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sender(agent_id: Option<&str>) -> OnBehalfOf {
        OnBehalfOf {
            origin_kernel: "laptop".into(),
            origin_name: None,
            grant_id: "reach:run-1".into(),
            harness: "Room/agent (Chariox agent)".into(),
            assistant: true,
            person_asked: false,
            owners_consent: Some(true),
            agent_id: agent_id.map(str::to_owned),
        }
    }

    #[test]
    fn agent_there_trims_and_treats_blank_agent_id_as_missing() {
        assert_eq!(sender(Some("helper-a")).agent_there(), "laptop:helper-a");
        assert_eq!(
            sender(Some("  helper-a  ")).agent_there(),
            "laptop:helper-a"
        );
        assert_eq!(sender(Some("")).agent_there(), "laptop:reach:run-1");
        assert_eq!(sender(Some("   ")).agent_there(), "laptop:reach:run-1");
        assert_eq!(sender(None).agent_there(), "laptop:reach:run-1");
    }
}
