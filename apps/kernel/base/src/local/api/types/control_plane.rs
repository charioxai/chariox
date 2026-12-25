use super::*;

/// Optional operations supplied by the owner's authenticated connected service.
/// Descriptors confer no authority; the service validates each operation again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ControlPlaneRequest {
    Capabilities {},
    Acquire {
        capability_revision: String,
        request_id: String,
        /// The option to acquire, from the capability's `offers`; absent acquires the service's default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        class_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        region: Option<String>,
        /// The machine's hard stop in seconds; the service stops the machine then. Absent keeps it until released.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_s: Option<u64>,
        /// Row 1868: the owner's logins to copy to the machine, each one named. Empty copies none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        logins: Vec<super::MachineLogin>,
    },
    AcquireJob {
        capability_revision: String,
        request_id: String,
        job_ref: String,
        #[serde(default)]
        needs: super::JobNeeds,
        timeout_s: u64,
    },
    GetJob {
        job_ref: String,
    },
    CancelJob {
        job_ref: String,
    },
    JobStarted {
        allocation_ref: String,
        capability_revision: String,
    },
    List {},
    Get {
        allocation_ref: String,
    },
    /// Row 582: the kernel that acquired a managed machine asks for the ticket that starts its
    /// own transfer of the owner's logins to it. Only that kernel is answered.
    ContextTransfer {
        allocation_ref: String,
    },
    Release {
        allocation_ref: String,
        capability_revision: String,
        request_id: String,
        expected_revision: u64,
    },
    Start {
        allocation_ref: String,
        capability_revision: String,
        request_id: String,
        expected_revision: u64,
    },
    Stop {
        allocation_ref: String,
        capability_revision: String,
        request_id: String,
        expected_revision: u64,
    },
    StartSavedState {
        allocation_ref: String,
        saved_state_ref: String,
        capability_revision: String,
        request_id: String,
        expected_revision: u64,
    },
    DeleteSavedState {
        allocation_ref: String,
        saved_state_ref: String,
        capability_revision: String,
        request_id: String,
        expected_revision: u64,
    },
    /// The account's machine limits, as the connected service holds them.
    Limits {},
    /// Change the account's limits. `expected_version` is the version the caller read. A raise by an
    /// agent carries the person's `approval`, which only the kernel attaches (see `LimitApproval`).
    SetLimits {
        expected_version: u64,
        machines_at_once: u32,
        spend_per_day_micros: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval: Option<LimitApproval>,
    },
}

/// The two numbers the account limits are made of; spend is in millionths of the account's currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountLimitValues {
    pub machines_at_once: u32,
    pub spend_per_day_micros: u64,
}

/// How the person allowed an agent's raise: their `/sudo` naming it, or a card they accepted that
/// showed exactly these old and new values. The service raises only from `from` to `to`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitApproval {
    pub kind: LimitApprovalKind,
    /// The sudo entry or the card's interaction id, kept for the audit.
    #[serde(rename = "ref")]
    pub reference: String,
    pub from: AccountLimitValues,
    pub to: AccountLimitValues,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitApprovalKind {
    Sudo,
    Card,
}

impl ControlPlaneRequest {
    /// The capability revision a request was made against, when it carries one.
    pub fn capability_revision(&self) -> Option<&str> {
        match self {
            Self::Acquire {
                capability_revision,
                ..
            }
            | Self::AcquireJob {
                capability_revision,
                ..
            } => Some(capability_revision),
            _ => None,
        }
    }

    /// The same acquire request against another capability revision.
    pub fn with_capability_revision(&self, revision: &str) -> Self {
        let mut request = self.clone();
        if let Self::Acquire {
            capability_revision,
            ..
        }
        | Self::AcquireJob {
            capability_revision,
            ..
        } = &mut request
        {
            *capability_revision = revision.to_owned();
        }
        request
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ControlPlaneResponse {
    JobCancelled {
        job_ref: String,
    },
    ContextTransfer {
        ticket: Box<crate::managed_context::outbound_service::ManagedContextTransferTicket>,
    },
    Capabilities {
        machine_allocation: Option<MachineAllocationCapability>,
    },
    Limits {
        machines_at_once: u32,
        spend_per_day_micros: u64,
        currency: String,
        version: u64,
        /// How many machines count against `machines_at_once` now, when the service says.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machines_in_use: Option<u32>,
        /// What is committed against `spend_per_day_micros` today, the number the daily cap is checked against.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spend_today_micros: Option<u64>,
    },
    Machines {
        machines: Vec<ControlPlaneMachineRow>,
        saved_states: Vec<ControlPlaneSavedStateRow>,
    },
    Machine {
        revision: u64,
        available_actions: Vec<String>,
        allocation_ref: String,
        state: String,
        kernel_target: Option<Box<ControlPlaneMachineTarget>>,
        access_state: String,
        access_reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kernel_diagnostics: Option<MachineKernelDiagnostics>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        purpose: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        address: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        billed_cost: Option<MachineBilledCost>,
    },
}

/// What a managed machine allocation has cost so far (or its final billed cost once settled),
/// in the account's currency (millionths).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineBilledCost {
    pub amount_micros: u64,
    pub currency: String,
    pub measurement: String,
    #[serde(rename = "final")]
    pub is_final: bool,
}
/// Diagnostics last reported by the machine's enrolled kernel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineKernelDiagnostics {
    pub kernel_version: Option<String>,
    pub kernel_protocol: Option<u32>,
    pub last_relay_refusal: Option<super::RelayRegistrationRefusal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineAllocationCapability {
    pub revision: String,
    pub actions: Vec<String>,
    pub offer: Option<MachineAcquisitionOffer>,
    /// Every machine the owner may acquire, as the connected service lists it; the kernel never adds, ranks or rates them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offers: Vec<MachineOption>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub job_offers: Vec<JobMachineOffer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_default_class_id: Option<String>,
    /// The account's machine limit and how many count against it now: said before anyone is asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_machines: Option<AccountMachines>,
    /// What is committed today against the account's daily cap, said beside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_spend: Option<AccountSpend>,
}

/// "X of Y EUR spent today", in the account's currency (millionths).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountSpend {
    pub used_micros: u64,
    pub allowed_micros: u64,
    pub currency: String,
}

impl AccountSpend {
    pub fn spent_today_text(&self) -> String {
        format!(
            "{:.2} of {:.2} {} spent today",
            self.used_micros as f64 / 1_000_000.0,
            self.allowed_micros as f64 / 1_000_000.0,
            self.currency
        )
    }
}

/// "N of M machines in use", as the connected service counts them (every fleet together).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountMachines {
    pub in_use: u32,
    pub allowed: u32,
}

impl AccountMachines {
    /// "2 of 3 machines in use".
    pub fn in_use_text(&self) -> String {
        format!(
            "{} of {} {} in use",
            self.in_use,
            self.allowed,
            if self.allowed == 1 {
                "machine"
            } else {
                "machines"
            }
        )
    }
}

/// One machine the connected service offers: its size, rate in the account's currency, region and stock now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineOption {
    pub class_id: String,
    pub region: String,
    pub vcpu: u32,
    pub ram_gb: f64,
    pub disk_gb: u32,
    pub rate_per_minute: JobMachineRate,
    pub available: bool,
    /// CPU architecture of the machine (e.g. `"x86_64"` or `"arm64"`); omitted defaults to `"x86_64"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub architecture: Option<String>,
    /// A display note from the service, shown beside the option.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Display facts supplied by the connected service for this capability revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineAcquisitionOffer {
    pub machine_type: String,
    pub vcpu: u32,
    pub ram_gb: f64,
    pub disk_gb: u32,
    pub location: String,
    /// Amount, currency and period exactly as the connected service offers them; the kernel
    /// never computes amounts.
    pub terms: MachineAcquisitionTerms,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_per_minute: Option<JobMachineRate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineAcquisitionTerms {
    pub amount: String,
    pub currency: String,
    pub period: MachineAcquisitionPeriod,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MachineAcquisitionPeriod {
    Hour,
    Month,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlPlaneMachineTarget {
    pub kernel_id: String,
    pub machine_id: String,
    pub relay_realm_id: String,
    pub key_thumbprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presence: Option<chariox_relay::protocol::RelayKernelPresence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlPlaneMachineRow {
    pub allocation_ref: String,
    pub name: String,
    pub state: String,
    pub revision: u64,
    pub since: String,
    pub kernel_id: Option<String>,
    pub machine_id: Option<String>,
    pub available_actions: Vec<String>,
    /// Opaque status reason supplied by the connected service; absent for an owner-requested stop.
    /// The service sends a code, never text; the kernel words the codes it knows
    /// (`MachineEventReason`) for the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The machine's class and region, when the service lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// When the allocation was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    /// The service-supplied end of a fixed allocation period, independent of its idle policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hard_stop_at: Option<String>,
    /// Billed compute cost in the account currency so far, or final once settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billed_cost: Option<MachineBilledCost>,
}

/// The machine events the kernel words for the owner's Inbox, read from the service's opaque
/// reason code: a failed copy and a hard stop have their own words, any other code on a failed
/// machine is a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MachineEventReason {
    /// A managed copy of the owner's context to the machine failed.
    CopyFailed,
    /// The service stopped the machine at the owner's spend or machine limit.
    HardStop,
    /// The machine failed for a reason the service names.
    Failed,
}

impl MachineEventReason {
    pub fn of(row: &ControlPlaneMachineRow) -> Option<Self> {
        match row.reason.as_deref()? {
            "copy_failed" => Some(Self::CopyFailed),
            "hard_stop" => Some(Self::HardStop),
            _ if row.state == "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlPlaneSavedStateRow {
    pub saved_state_ref: String,
    pub allocation_ref: String,
    pub name: String,
    pub state: String,
    pub revision: u64,
    pub since: String,
    pub available_actions: Vec<String>,
}

/// Opaque machine offers and rates supplied by the connected service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobMachineOffer {
    pub class_id: String,
    pub vcpu: u32,
    pub usable_memory_mib: u64,
    pub disk_gib: u32,
    pub rate_per_minute: JobMachineRate,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobMachineRate {
    pub amount_micros: u64,
    pub currency: String,
}
