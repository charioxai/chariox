use super::*;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetProviderUsageSnapshotRequest {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetAgentUsageSnapshotRequest {
    pub session_id: String,
    pub agent_id: String,
}

/// Unit of a person-set usage notification threshold (row 537).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageAlertUnit {
    PercentPerHour,
    UsdPerHour,
    WindowPercent,
    SpendUsd,
}

/// Target of a person-set usage notification threshold (row 537).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UsageAlertTarget {
    Agent {
        session_id: String,
        agent_id: String,
    },
    Account {
        provider: String,
        profile_id: String,
    },
}

/// Active person-set usage notification rule (row 537).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageAlertRule {
    pub target: UsageAlertTarget,
    pub unit: UsageAlertUnit,
    pub threshold: f64,
}

/// Sets or clears a person-set usage notification threshold (row 537).
/// `threshold: None` clears the rule so no further notifications are sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetUsageAlertRequest {
    pub target: UsageAlertTarget,
    pub unit: UsageAlertUnit,
    pub threshold: Option<f64>,
}

/// Account usage unit of an account's usage readout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageUnitKind {
    Subscription,
    Credit,
}

/// One agent's attributed share of an account's usage window (Settings > Accounts breakdown, row 536).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountAgentUsageShare {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_alias: Option<String>,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_label: Option<String>,
    /// True when the agent was an assistant, so historical/deleted rows format as "Deleted assistant".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_assistant: bool,
    /// Share of attributed account usage across agents in the window (0..=100, sums to 100).
    pub share_percent: f64,
    /// Attributed percentage points of the subscription window meter (sums to the account's window use).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend_nanodollars: Option<String>,
    pub total_tokens: u64,
    pub tokens_per_hour: u64,
}

/// Aggregated usage and burn rate for a provider account (Settings > Accounts).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountUsageSummary {
    pub unit_kind: UsageUnitKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meter_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meter_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent_per_hour: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend_nanodollars: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend_nanodollars_per_hour: Option<String>,
    pub total_tokens: u64,
    pub tokens_per_hour: u64,
    pub rate_window_secs: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top_agents: Vec<AccountAgentUsageShare>,
}

/// Usage references contain safe account identity, never profile locations or credentials.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderUsageAccount {
    /// Opaque identity shared by reports of the same provider account.
    pub account_id: String,
    pub auth_state: crate::account_profile::ProviderAccountAuthState,
    pub services: Vec<crate::account_profile::ProviderAccountService>,
    pub provider: String,
    pub profile_id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_summary: Option<String>,
    pub usage: crate::account_profile::ProviderAccountUsageSnapshot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<AccountUsageSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alert: Option<UsageAlertRule>,
}

/// Per-agent total consumption and burn rate in the account's account unit plus tokens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentConsumptionSummary {
    pub unit_kind: UsageUnitKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meter_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meter_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_percent_per_hour: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_nanodollars: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_nanodollars_per_hour: Option<String>,
    pub total_tokens: u64,
    pub tokens_per_hour: u64,
    pub rate_window_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentContextUsage {
    pub used_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentExecutionRoute {
    pub target: String,
    pub target_kernel_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_kernel_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentUsageSnapshot {
    pub session_id: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<AgentContextUsage>,
    pub route: AgentExecutionRoute,
    pub models: Vec<AgentModelUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumption: Option<AgentConsumptionSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alert: Option<UsageAlertRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentModelUsage {
    pub provider: String,
    pub model: String,
    /// Includes input cache reads and writes.
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    pub cache_write_input_tokens: u64,
    /// Standard short-context API list rates with the shortest cache-write TTL.
    /// Decimal string in USD nanodollars, or null when the model has no listed rate.
    pub api_equivalent_nanodollars: Option<String>,
}
