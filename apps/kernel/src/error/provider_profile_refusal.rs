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

fn canonical_provider_name(provider: &str) -> &str {
    crate::provider::canonical_provider_family(provider).unwrap_or(provider)
}

fn agent_display_name(agent: &crate::agent::AgentInstance) -> &str {
    agent
        .alias()
        .map(str::trim)
        .filter(|alias| !alias.is_empty())
        .unwrap_or_else(|| agent.agent_ref())
}

pub(crate) fn agent_requester(agent: &crate::agent::AgentInstance) -> String {
    launch_requester(
        agent,
        agent.provider(),
        Some(agent.provider_account_profile()),
        false,
    )
}

pub(crate) fn launch_requester(
    agent: &crate::agent::AgentInstance,
    provider: &str,
    account_selection: Option<&str>,
    is_turn_substitute: bool,
) -> String {
    let name = agent_display_name(agent);
    let provider = canonical_provider_name(provider);
    let subject = if is_turn_substitute {
        format!("substitute for agent `{name}`")
    } else {
        format!("agent `{name}`")
    };
    if uses_default_account(account_selection) {
        format!("{subject} (using the default {provider} account)")
    } else {
        subject
    }
}

pub(crate) fn spawn_requester(
    alias: Option<&str>,
    provider: &str,
    account_profile: Option<&str>,
) -> String {
    let provider = canonical_provider_name(provider);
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
    let provider = canonical_provider_name(provider);
    if uses_default_account(account_profile) {
        format!("the room's default agent (using the default {provider} account)")
    } else {
        "the room's default agent".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requester_formatting_normalizes_provider_family_ids() {
        let mut sessions =
            crate::session::SessionService::new(&crate::config::DaemonConfig::for_tests());
        let session = sessions
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace",
                "worktree",
            ))
            .expect("session should create");
        let mut service = crate::agent::AgentService::new();
        let agent = service
            .create_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "claude-p")
                    .with_alias("foo")
                    .with_account_profile("default"),
                &mut sessions,
            )
            .expect("agent should spawn");

        assert_eq!(
            agent_requester(&agent),
            "agent `foo` (using the default claude account)"
        );
        assert_eq!(
            spawn_requester(Some("coder"), "claude-p", Some("default")),
            "agent `coder` (using the default claude account)"
        );
        assert_eq!(
            room_default_requester("claude-headless", None),
            "the room's default agent (using the default claude account)"
        );
    }
}
