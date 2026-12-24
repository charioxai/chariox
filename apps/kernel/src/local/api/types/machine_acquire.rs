use super::*;

/// What the kernel owner, or an agent acting for them through an access grant, asks of machine
/// acquisition. An agent in a Room reaches the same operations through `chariox.machines.*`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum MachineAcquisitionRequest {
    /// The machines the connected service offers now, with their stock. Each filter that is set
    /// narrows the list, so a caller can search a long catalog for the machine it needs.
    Options {
        /// Words the option's class, region, architecture or note must all contain (case is ignored).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        region: Option<String>,
        /// CPU architecture filter (e.g. `"x86_64"` or `"arm64"`, accepting `"amd64"` and `"aarch64"`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        architecture: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_vcpu: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_ram_gb: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_rate_per_minute_micros: Option<u64>,
    },
    /// Acquire one: the class (and region) the caller names from the options. A service that lists
    /// no options has only its own default. A repeated `request_id` returns the allocation the first
    /// try got.
    Acquire {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        class_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        region: Option<String>,
        /// The machine's hard stop in seconds: the service stops the machine then.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_s: Option<u64>,
        /// What the machine is for; the owner's card names it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        purpose: Option<String>,
        /// The owner's logins to copy to the machine (row 1868). Left out on a first try, none is
        /// copied; left out on a retry, the first try's list stands.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        logins: Option<Vec<MachineLogin>>,
    },
    /// One allocation's state by `allocation_ref`, one local acquire request's state by
    /// `request_id` (without contacting the remote machine service), or with neither, every
    /// allocation of the owner that is not deleted. Passing both is refused.
    Status {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allocation_ref: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
    },
    Release {
        allocation_ref: String,
    },
    /// The account's machine limits and the owner's limits for acquiring without asking.
    Limits {},
    /// Change one set of limits. A lower applies at once; a raise needs the person's say-so (see
    /// `machine_acquisition::limits`). A field left out keeps its value.
    SetLimits {
        #[serde(default)]
        scope: LimitScope,
        /// The account's machines at once (`scope` account only): acquiring without asking has no
        /// count of its own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machines_at_once: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spend_per_day_micros: Option<u64>,
    },
}

/// One of the owner's logins on this kernel, named so it is copied to a machine.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineLogin {
    pub provider: String,
    pub account_profile: String,
}

/// Which limits a change is about: the account's (the connected service holds them) or the owner's
/// own daily budget for acquiring without asking (the kernel's `agents.offload_daily_cap_micros`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitScope {
    #[default]
    Account,
    NoAsk,
}

/// Both sets of limits as one read shows them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineLimitsReading {
    /// `None` when the connected service has no account limits.
    pub account: Option<AccountLimitsReading>,
    pub no_ask: NoAskLimitsReading,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountLimitsReading {
    pub machines_at_once: u32,
    /// How many machines count against it now, when the service says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machines_in_use: Option<u32>,
    /// What is committed against `spend_per_day_micros` today, when the service says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend_today_micros: Option<u64>,
    pub spend_per_day_micros: u64,
    pub currency: String,
    pub version: u64,
}

/// The owner's daily budget for acquiring without asking: what they set, and what applies once the
/// account's daily limit bounds it. Any machine fits while the day's cost stays within the budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoAskLimitsReading {
    pub enabled: bool,
    /// `None` is no budget of its own: the account's daily limit is the budget.
    pub spend_per_day_micros: Option<u64>,
    /// `None` is no budget at all: nothing is acquired without asking.
    pub effective_spend_per_day_micros: Option<u64>,
    /// True when the account's daily limit lowers the owner's budget.
    pub clamped: bool,
}

/// The answer to a [`MachineAcquisitionRequest`], and the payload of the `chariox.machines.*` tools.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
#[allow(clippy::large_enum_variant)]
pub enum MachineAcquisitionResult {
    Options {
        options: Vec<MachineOption>,
        default: Option<MachineAcquisitionOffer>,
        /// How many machines count against the account's limit now, before any is asked for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account_machines: Option<AccountMachines>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account_spend: Option<AccountSpend>,
    },
    /// An acquired machine with the option it was acquired under; no duration is known up front.
    Acquired {
        allocation: ControlPlaneResponse,
        #[serde(flatten)]
        chosen: MachineAcquisitionChoice,
        estimate: MachineAcquisitionEstimate,
        /// The logins this request copies to the machine; empty when it names none.
        logins: Vec<MachineLogin>,
    },
    /// The allocation's state after a status read or a release.
    Machine(ControlPlaneResponse),
    /// Both sets of limits, after a read or a change.
    Limits { limits: MachineLimitsReading },
    /// Local status of one acquisition `request_id`, read without calling the connected service.
    RequestStatus(MachineAcquisitionRequestStatus),
}

/// Local status of a caller's machine acquisition request identified by `request_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MachineAcquisitionRequestState {
    Allocated,
    WaitingForOwner,
    Approved,
    Denied,
    TimedOut,
    Closed,
    Pending,
    Unknown,
}

/// Answer to `MachineAcquisitionRequest::Status { request_id: Some(..) }`, read locally without
/// contacting the connected machine service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineAcquisitionRequestStatus {
    pub request_id: String,
    pub status: MachineAcquisitionRequestState,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocation_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interaction_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
}

/// What the acquisition was made under: the named option, or the service's default offer. The answer
/// carries exactly one of `option` and `offer`, either of which may be null.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, try_from = "MachineAcquisitionChoiceWire")]
pub enum MachineAcquisitionChoice {
    Option {
        option: Option<MachineOption>,
    },
    ServiceDefault {
        offer: Option<MachineAcquisitionOffer>,
    },
}

/// Which key the answer carries, kept apart from a null value: the outer `Option` is "key present".
#[derive(Deserialize)]
struct MachineAcquisitionChoiceWire {
    #[serde(default, deserialize_with = "key_present")]
    option: Option<Option<MachineOption>>,
    #[serde(default, deserialize_with = "key_present")]
    offer: Option<Option<MachineAcquisitionOffer>>,
}

fn key_present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

impl TryFrom<MachineAcquisitionChoiceWire> for MachineAcquisitionChoice {
    type Error = &'static str;

    fn try_from(wire: MachineAcquisitionChoiceWire) -> Result<Self, Self::Error> {
        match (wire.option, wire.offer) {
            (Some(option), None) => Ok(Self::Option { option }),
            (None, Some(offer)) => Ok(Self::ServiceDefault { offer }),
            _ => Err("an acquired machine names exactly one of option and offer"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineAcquisitionEstimate {
    pub kind: String,
    pub reason: String,
}

impl MachineAcquisitionEstimate {
    pub fn unknown() -> Self {
        Self {
            kind: "unknown".into(),
            reason: "No duration was specified; the total depends on when the machine is deleted"
                .into(),
        }
    }
}
