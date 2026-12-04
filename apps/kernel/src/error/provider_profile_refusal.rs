//! MP-08 / MP-10 / MP-11: a refusal carries a reason, never provider diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderProfileRefusal {
    Unavailable,
    Unverified,
    Unauthenticated,
    UsageExhausted,
}

impl ProviderProfileRefusal {
    pub(crate) fn local_message(self) -> &'static str {
        match self {
            Self::Unavailable => "not registered for this owner on this kernel; select or reconnect an account in Provider Accounts",
            Self::Unverified => "has not been verified; retry, or choose Sign in for this account in Provider Accounts",
            Self::Unauthenticated => "not authenticated; choose Sign in for this account in Provider Accounts, then retry",
            Self::UsageExhausted => "usage allowance and credits are exhausted; select another account in Provider Accounts",
        }
    }

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Unavailable => "provider_profile_unavailable",
            Self::Unverified => "provider_profile_unverified",
            Self::Unauthenticated => "provider_profile_unauthenticated",
            Self::UsageExhausted => "provider_profile_usage_exhausted",
        }
    }
}

pub(crate) fn format_local_message(
    requester: Option<&str>,
    provider: &str,
    account_name: &str,
    reason: ProviderProfileRefusal,
) -> String {
    match requester {
        Some(requester) => format!(
            "{requester} needs {provider} account `{account_name}`: {}",
            reason.local_message()
        ),
        None => format!(
            "{provider} account `{account_name}`: {}",
            reason.local_message()
        ),
    }
}

fn uses_default_account(account_profile: Option<&str>) -> bool {
    account_profile
        .map(str::trim)
        .is_none_or(|profile| profile.is_empty() || profile == "default")
}

pub(crate) fn agent_requester(agent: &crate::agent::AgentInstance) -> String {
    let name = agent
        .alias()
        .map(str::trim)
        .filter(|alias| !alias.is_empty())
        .unwrap_or_else(|| agent.agent_ref());
    if uses_default_account(Some(agent.provider_account_profile())) {
        format!(
            "agent `{name}` (using the default {} account)",
            agent.provider()
        )
    } else {
        format!("agent `{name}`")
    }
}

pub(crate) fn spawn_requester(
    alias: Option<&str>,
    provider: &str,
    account_profile: Option<&str>,
) -> String {
    let subject = match alias.map(str::trim).filter(|alias| !alias.is_empty()) {
        Some(alias) => format!("agent `{alias}`"),
        None => "the new agent".to_string(),
    };
    if uses_default_account(account_profile) {
        format!("{subject} (using the default {provider} account)")
    } else {
        subject
    }
}

pub(crate) fn room_default_requester(provider: &str, account_profile: Option<&str>) -> String {
    if uses_default_account(account_profile) {
        format!("the room's default agent (using the default {provider} account)")
    } else {
        "the room's default agent".to_string()
    }
}
