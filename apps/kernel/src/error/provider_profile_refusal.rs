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

/// The meters an admission found exhausted and when the last of them resets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageExhaustion {
    /// The exhausted meters' labels, credit balances only when the provider reports them.
    pub meters: Vec<String>,
    pub resets_at_ms: Option<u64>,
}

impl UsageExhaustion {
    /// Names the meters and, in the provider's own `resets <date>, <time> (<zone>)` form that
    /// `usage_limit_reset_at_ms` reads back, when they reset.
    fn local_message(&self) -> String {
        let meters = if self.meters.is_empty() {
            String::new()
        } else {
            format!(" ({})", self.meters.join(", "))
        };
        let resets = self
            .resets_at_ms
            .and_then(|at| chrono::DateTime::from_timestamp_millis(i64::try_from(at).ok()?))
            .map(|at| format!(" and resets {} (UTC)", at.format("%b %-d, %-I:%M%P")))
            .unwrap_or_default();
        format!("usage allowance is exhausted{meters}{resets}; select another account in Provider Accounts")
    }
}

pub(crate) fn format_local_message(
    requester: Option<&str>,
    provider: &str,
    account_name: &str,
    reason: ProviderProfileRefusal,
    usage: Option<&UsageExhaustion>,
) -> String {
    let detail = match (reason, usage) {
        (ProviderProfileRefusal::UsageExhausted, Some(usage)) => usage.local_message(),
        _ => reason.local_message().to_owned(),
    };
    match requester {
        Some(requester) => {
            format!("{requester} needs {provider} account `{account_name}`: {detail}")
        }
        None => format!("{provider} account `{account_name}`: {detail}"),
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

#[cfg(test)]
mod usage_exhaustion_tests {
    use super::*;

    // Row 1229: 2026-12-20T12:07:35Z, the Gemini weekly reset of the row 1047 sweep.
    const RESET: u64 = 1_797_768_455_000;

    #[test]
    fn an_exhausted_allowance_names_its_meters_and_reset_and_credits_only_when_reported() {
        let gemini = UsageExhaustion {
            meters: vec!["Gemini weekly".into()],
            resets_at_ms: Some(RESET),
        };
        let said = format_local_message(
            Some("agent `agent-1`"),
            "antigravity",
            "antigravity-1",
            ProviderProfileRefusal::UsageExhausted,
            Some(&gemini),
        );
        assert_eq!(
            said,
            "agent `agent-1` needs antigravity account `antigravity-1`: usage allowance is exhausted (Gemini weekly) and resets Dec 20, 12:07pm (UTC); select another account in Provider Accounts"
        );
        assert!(!said.contains("credits"), "{said}");
        // The kernel reads the reset back from its own words, to the minute.
        assert_eq!(
            crate::provider::usage_limit_reset_at_ms(&said, RESET - 3_600_000),
            Some(RESET - 35_000)
        );
        // A reported credit balance is named as the meter it is.
        let with_credits = UsageExhaustion {
            meters: vec!["Codex weekly".into(), "Credits".into()],
            resets_at_ms: None,
        };
        assert_eq!(
            with_credits.local_message(),
            "usage allowance is exhausted (Codex weekly, Credits); select another account in Provider Accounts"
        );
        // A refusal without meter detail keeps its reason's sentence.
        assert_eq!(
            format_local_message(None, "codex", "work", ProviderProfileRefusal::UsageExhausted, None),
            "codex account `work`: usage allowance and credits are exhausted; select another account in Provider Accounts"
        );
    }
}
