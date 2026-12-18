//! Person-set usage notification rules and crossing evaluation (row 537).
//! A notification is emitted only when the person configured a threshold rule, and at most once
//! per crossing (`triggered: 0 -> 1` in durable storage) until the reading drops below the
//! threshold or the person updates the rule.
use crate::account_profile::{ProviderAccountProfile, ProviderAccountUsageSnapshot};
use crate::agent::AgentServiceStore;
use crate::durable_state::{
    DurableKernelStateStore, StoredNotice, StoredUsageAlertRule, USAGE_ALERT_ACCOUNT_PREFIX,
};
use crate::error::DaemonError;
use crate::history::OperationalHistoryStore;
use crate::local::{
    LocalDaemonResponse, PersonInboxPriority, SetUsageAlertRequest, UsageAlertTarget,
    UsageAlertUnit,
};
use crate::provider::ProviderProcessServiceStore;
use crate::runtime::command::{caller_user_id, KernelCaller};
use crate::runtime::projection::ProviderRunProjectionStore;
use crate::runtime::state::KernelRuntimeState;
use crate::session::{unix_epoch_ms, SessionStateStore};

const MAX_PERCENT_PER_HOUR: f64 = 10_000.0;
const MAX_USD_THRESHOLD: f64 = 1_000_000.0;

fn refused(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "usage_alerts",
        message: message.into(),
    }
}

fn validate_request(request: &SetUsageAlertRequest) -> Result<(), DaemonError> {
    let unit_ok = matches!(
        (&request.target, request.unit),
        (
            UsageAlertTarget::Agent { .. },
            UsageAlertUnit::PercentPerHour | UsageAlertUnit::UsdPerHour,
        ) | (
            UsageAlertTarget::Account { .. },
            UsageAlertUnit::WindowPercent | UsageAlertUnit::SpendUsd,
        )
    );
    if !unit_ok {
        return Err(refused(
            "Agent usage alerts use percent_per_hour or usd_per_hour; account alerts use window_percent or spend_usd.",
        ));
    }
    if let Some(threshold) = request.threshold {
        if !threshold.is_finite() || threshold <= 0.0 {
            return Err(refused(
                "Usage alert threshold must be a positive number. Pass null to turn the alert off.",
            ));
        }
        match request.unit {
            UsageAlertUnit::WindowPercent if threshold > 100.0 => {
                return Err(refused(
                    "Account window usage alert threshold must be between 0 and 100%.",
                ));
            }
            UsageAlertUnit::PercentPerHour if threshold > MAX_PERCENT_PER_HOUR => {
                return Err(refused(
                    "Agent burn rate alert threshold is out of range. Pick a value up to 10000%/h.",
                ));
            }
            UsageAlertUnit::UsdPerHour | UsageAlertUnit::SpendUsd
                if threshold > MAX_USD_THRESHOLD =>
            {
                return Err(refused(
                    "Credit usage alert threshold is out of range. Pick a smaller dollar amount.",
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn execute_set_usage_alert(
    runtime_state: &KernelRuntimeState,
    request: SetUsageAlertRequest,
    caller: &KernelCaller,
) -> Result<LocalDaemonResponse, DaemonError> {
    validate_request(&request)?;
    let caller_user = caller_user_id(caller);
    let now_ms = unix_epoch_ms();
    let (owner_user_id, target) = match request.target {
        UsageAlertTarget::Agent {
            session_id,
            agent_id,
        } => {
            let (session, agent) = runtime_state.session_agent_snapshot(&session_id, &agent_id)?;
            if agent.session_id() != session.id() {
                return Err(DaemonError::AgentNotInSession {
                    session_id,
                    agent_id,
                });
            }
            if !runtime_state.acts_for_room_owner(&session, &caller_user) {
                return Err(refused(
                    "Usage notifications belong to the Room's owner; a guest cannot change them.",
                ));
            }
            (
                session.owner_user_id().to_owned(),
                UsageAlertTarget::Agent {
                    session_id,
                    agent_id,
                },
            )
        }
        UsageAlertTarget::Account {
            provider,
            profile_id,
        } => {
            let owner = runtime_state.provider_account_authority_owner_user_id(&caller_user);
            let profile = runtime_state.provider_account_profile_registry().get(
                &owner,
                &provider,
                &profile_id,
            )?;
            (
                owner,
                UsageAlertTarget::Account {
                    provider: profile.provider,
                    profile_id: profile.profile_id,
                },
            )
        }
    };

    let Some(threshold) = request.threshold else {
        runtime_state
            .durable_state_store()
            .clear_usage_alert_rule(&owner_user_id, target)?;
        return Ok(LocalDaemonResponse::UsageAlertUpdated { rule: None });
    };

    let stored = runtime_state.durable_state_store().set_usage_alert_rule(
        &owner_user_id,
        target,
        request.unit,
        threshold,
        now_ms,
    )?;

    // Evaluate immediately so setting a threshold on an already-exceeding agent or account fires once.
    match &stored.target {
        UsageAlertTarget::Agent {
            session_id,
            agent_id,
        } => {
            if let Err(error) =
                evaluate_agent_alert_from_runtime(runtime_state, session_id, agent_id)
            {
                tracing::warn!(session_id, agent_id, %error, "could not evaluate agent usage alert");
            }
        }
        UsageAlertTarget::Account {
            provider,
            profile_id,
        } => {
            if let Ok(profile) = runtime_state.provider_account_profile_registry().get(
                &owner_user_id,
                provider,
                profile_id,
            ) {
                if let Err(error) = evaluate_account_rule_with_profile(
                    runtime_state.durable_state_store(),
                    runtime_state.operational_history_store(),
                    || runtime_state.record_person_inbox_change(),
                    &stored,
                    &profile,
                    now_ms,
                ) {
                    tracing::warn!(provider, profile_id, %error, "could not evaluate account usage alert");
                }
            }
        }
    }

    Ok(LocalDaemonResponse::UsageAlertUpdated {
        rule: Some(stored.to_public()),
    })
}

pub(crate) fn evaluate_agent_alert_from_runtime(
    runtime_state: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
) -> Result<(), DaemonError> {
    let (session, agent) = match runtime_state.session_agent_snapshot(session_id, agent_id) {
        Ok(found) => found,
        Err(_) => return Ok(()),
    };
    let owner_user_id = session.owner_user_id();
    let target = UsageAlertTarget::Agent {
        session_id: session.id().to_owned(),
        agent_id: agent.id().to_owned(),
    };
    let Some(rule) = runtime_state
        .durable_state_store()
        .usage_alert_rule_for_target(owner_user_id, &target)?
    else {
        return Ok(());
    };
    let now_ms = unix_epoch_ms();
    let account_owner = runtime_state.provider_account_authority_owner_user_id(owner_user_id);
    let run = runtime_state.agent_run_snapshot_for_usage(session.id(), agent.id());
    let agent_turns = runtime_state
        .operational_history_store()
        .agent_usage_turn_records(session.id(), agent.id())?;
    let recorded_profile = agent_turns
        .iter()
        .rev()
        .find_map(|turn| turn.account_profile.as_deref());
    let explicit_profile_ref = run
        .as_ref()
        .map(|r| r.account_profile())
        .or_else(|| agent.account_profile())
        .or(recorded_profile);
    let resolved_profile = runtime_state
        .provider_account_profile_registry()
        .get(
            &account_owner,
            agent.provider(),
            explicit_profile_ref.unwrap_or("default"),
        )
        .ok();
    let canonical_provider = resolved_profile
        .as_ref()
        .map(|p| p.provider.as_str())
        .or_else(|| crate::provider::canonical_provider_family(agent.provider()))
        .unwrap_or_else(|| agent.provider());
    evaluate_agent_rule_with_profile(
        runtime_state.durable_state_store(),
        runtime_state.operational_history_store(),
        || runtime_state.record_person_inbox_change(),
        &rule,
        &account_owner,
        session.id(),
        agent.id(),
        canonical_provider,
        agent.alias().or(Some(agent.id())),
        Some(agent.created_at_ms()),
        explicit_profile_ref,
        resolved_profile.as_ref(),
        &agent_turns,
        now_ms,
    )
}

/// Evaluate both the agent usage-rate alert and (when applicable) the account usage alert after
/// `DaemonApp` records a completed turn's model usage (used by leased-agent projection and
/// `app/provider_output.rs`).
pub(crate) fn evaluate_turn_usage_alerts_from_app(
    app: &crate::app::DaemonApp,
    session_id: &str,
    agent_id: &str,
    provider: &str,
    account_profile: Option<&str>,
    run_owner_user_id: &str,
    now_ms: u64,
) {
    let Ok(session) = app.sessions.get_session(session_id) else {
        return;
    };
    let Ok(agent) = app.agents.get_agent(agent_id) else {
        return;
    };
    let canonical_provider = crate::provider::canonical_provider_family(provider)
        .or_else(|| crate::provider::canonical_provider_family(agent.provider()))
        .unwrap_or(provider);
    let account_owner = crate::account_profile::provider_account_authority_owner_user_id(
        app.config(),
        run_owner_user_id,
    );
    let durable = app.durable_state_store();
    let history = app.operational_history_store();
    let record_change = || app.person_inbox_changes.record_change();
    let agent_target = UsageAlertTarget::Agent {
        session_id: session.id().to_owned(),
        agent_id: agent.id().to_owned(),
    };
    if let Ok(Some(rule)) =
        durable.usage_alert_rule_for_target(session.owner_user_id(), &agent_target)
    {
        if let Ok(agent_turns) = history.agent_usage_turn_records(session.id(), agent.id()) {
            let recorded_profile = agent_turns
                .iter()
                .rev()
                .find_map(|turn| turn.account_profile.as_deref());
            let explicit_profile_ref = account_profile
                .or_else(|| agent.account_profile())
                .or(recorded_profile);
            let resolved_profile = app
                .provider_account_profiles()
                .get(
                    &account_owner,
                    canonical_provider,
                    explicit_profile_ref.unwrap_or("default"),
                )
                .ok();
            let effective_provider = resolved_profile
                .as_ref()
                .map(|p| p.provider.as_str())
                .unwrap_or(canonical_provider);
            if let Err(error) = evaluate_agent_rule_with_profile(
                &durable,
                &history,
                record_change,
                &rule,
                &account_owner,
                session.id(),
                agent.id(),
                effective_provider,
                agent.alias().or(Some(agent.id())),
                Some(agent.created_at_ms()),
                explicit_profile_ref,
                resolved_profile.as_ref(),
                &agent_turns,
                now_ms,
            ) {
                tracing::warn!(session_id, agent_id, %error, "could not evaluate agent usage alert");
            }
        }
    }
    let lookup_profile = account_profile
        .or_else(|| agent.account_profile())
        .unwrap_or("default");
    if let Ok(profile) =
        app.provider_account_profiles()
            .get(&account_owner, canonical_provider, lookup_profile)
    {
        if let Ok(Some(rule)) = durable.usage_alert_rule_for_target(
            &account_owner,
            &UsageAlertTarget::Account {
                provider: profile.provider.clone(),
                profile_id: profile.profile_id.clone(),
            },
        ) {
            if let Err(error) = evaluate_account_rule_with_profile(
                &durable,
                &history,
                record_change,
                &rule,
                &profile,
                now_ms,
            ) {
                tracing::warn!(
                    provider = profile.provider.as_str(),
                    profile_id = profile.profile_id.as_str(),
                    %error,
                    "could not evaluate account usage alert"
                );
            }
        }
    }
}

/// Lightweight observer registered on `ProviderAccountProfileRegistry` without holding a strong
/// reference back to the registry (avoiding an `Arc` reference cycle).
pub(crate) struct UsageAlertAccountObserver {
    pub(crate) session_store: SessionStateStore,
    pub(crate) agent_store: AgentServiceStore,
    pub(crate) provider_store: ProviderProcessServiceStore,
    pub(crate) provider_run_projection: ProviderRunProjectionStore,
    pub(crate) operational_history_store: OperationalHistoryStore,
    pub(crate) durable_state_store: DurableKernelStateStore,
    pub(crate) resolve_account_owner: Box<dyn Fn(&str) -> String + Send + Sync>,
    pub(crate) record_inbox_change: Box<dyn Fn() + Send + Sync>,
}

impl UsageAlertAccountObserver {
    pub(crate) fn on_account_usage_updated(&self, profile: &ProviderAccountProfile) {
        let now_ms = unix_epoch_ms();
        let account_owner = profile.owner_user_id.as_str();
        if let Ok(Some(rule)) = self.durable_state_store.usage_alert_rule_for_target(
            account_owner,
            &UsageAlertTarget::Account {
                provider: profile.provider.clone(),
                profile_id: profile.profile_id.clone(),
            },
        ) {
            if let Err(error) = evaluate_account_rule_with_profile(
                &self.durable_state_store,
                &self.operational_history_store,
                || (self.record_inbox_change)(),
                &rule,
                profile,
                now_ms,
            ) {
                tracing::warn!(
                    provider = profile.provider.as_str(),
                    profile_id = profile.profile_id.as_str(),
                    %error,
                    "could not evaluate account usage alert"
                );
            }
        }
        let agent_rules = match self.durable_state_store.agent_usage_alert_rules() {
            Ok(rules) if !rules.is_empty() => rules,
            _ => return,
        };
        for rule in agent_rules {
            if (self.resolve_account_owner)(&rule.owner_user_id) != account_owner {
                continue;
            }
            let UsageAlertTarget::Agent {
                session_id,
                agent_id,
            } = &rule.target
            else {
                continue;
            };
            let Ok(agent) = self.agent_store.get_agent(agent_id) else {
                continue;
            };
            let agent_family = crate::provider::canonical_provider_family(agent.provider())
                .unwrap_or_else(|| agent.provider());
            let profile_family = crate::provider::canonical_provider_family(&profile.provider)
                .unwrap_or(profile.provider.as_str());
            if agent.session_id() != session_id || agent_family != profile_family {
                continue;
            }
            let Ok(session) = self.session_store.get_session(session_id) else {
                continue;
            };
            if session.owner_user_id() != rule.owner_user_id {
                continue;
            }
            let run = self
                .provider_store
                .try_get_agent_run_for_projection(session_id, agent_id)
                .or_else(|| {
                    self.provider_run_projection
                        .get_for_agent(session_id, agent_id)
                });
            let Ok(agent_turns) = self
                .operational_history_store
                .agent_usage_turn_records(session_id, agent_id)
            else {
                continue;
            };
            let recorded_profile = agent_turns
                .iter()
                .rev()
                .find_map(|turn| turn.account_profile.as_deref());
            let explicit_profile_ref = run
                .as_ref()
                .map(|r| r.account_profile())
                .or_else(|| agent.account_profile())
                .or(recorded_profile);
            let matches_profile = match explicit_profile_ref {
                Some(pid) => pid == profile.profile_id || (pid == "default" && profile.is_default),
                None => profile.is_default,
            };
            if !matches_profile {
                continue;
            }
            let _ = evaluate_agent_rule_with_profile(
                &self.durable_state_store,
                &self.operational_history_store,
                || (self.record_inbox_change)(),
                &rule,
                account_owner,
                session_id,
                agent_id,
                profile.provider.as_str(),
                agent.alias().or(Some(agent.id())),
                Some(agent.created_at_ms()),
                Some(profile.profile_id.as_str()),
                Some(profile),
                &agent_turns,
                now_ms,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_agent_rule_with_profile(
    durable_state_store: &DurableKernelStateStore,
    history: &OperationalHistoryStore,
    record_inbox_change: impl Fn(),
    rule: &StoredUsageAlertRule,
    account_owner: &str,
    session_id: &str,
    agent_id: &str,
    provider: &str,
    agent_label: Option<&str>,
    first_activity_ms: Option<u64>,
    explicit_profile_ref: Option<&str>,
    resolved_profile: Option<&ProviderAccountProfile>,
    agent_turns: &[crate::history::usage_rates::UsageTurnRecord],
    now_ms: u64,
) -> Result<(), DaemonError> {
    let account_profile_id = resolved_profile
        .map(|p| p.profile_id.as_str())
        .or(explicit_profile_ref);
    let account_label = resolved_profile.map(|p| p.label.as_str());
    let rolling_meter = resolved_profile
        .and_then(|p| crate::history::usage_rates::primary_rolling_meter(&p.usage, now_ms));
    let canonical_provider = resolved_profile
        .map(|p| p.provider.as_str())
        .or_else(|| crate::provider::canonical_provider_family(provider))
        .unwrap_or(provider);
    let (account_turns, samples) = match (account_profile_id, rolling_meter) {
        (Some(pid), Some(meter)) => {
            let (window_start_ms, _) =
                crate::history::usage_rates::current_window_bounds(meter, now_ms);
            (
                history
                    .account_usage_turn_records(canonical_provider, pid, Some(window_start_ms))
                    .unwrap_or_default(),
                history
                    .account_usage_samples(account_owner, canonical_provider, pid)
                    .unwrap_or_default(),
            )
        }
        _ => (Vec::new(), Vec::new()),
    };
    let Some(consumption) = crate::history::usage_rates::compute_agent_consumption(
        session_id,
        agent_id,
        first_activity_ms,
        account_profile_id,
        account_label,
        resolved_profile.map(|p| &p.usage),
        agent_turns,
        &account_turns,
        &samples,
        now_ms,
    ) else {
        return Ok(());
    };
    let observed = match rule.unit {
        UsageAlertUnit::PercentPerHour => consumption.window_percent_per_hour,
        UsageAlertUnit::UsdPerHour => consumption
            .cost_nanodollars_per_hour
            .as_deref()
            .and_then(nanodollars_to_usd),
        _ => None,
    };
    let Some(observed) = observed else {
        return Ok(());
    };
    if observed >= rule.threshold {
        let Some(default_name) = registered_copy("usage_alert_default_agent_name") else {
            return Ok(());
        };
        let name = agent_label
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(default_name);
        let (threshold_text, observed_text, context) = match rule.unit {
            UsageAlertUnit::PercentPerHour => {
                let Some(context) = agent_rate_context_copy(
                    consumption.meter_label.as_deref(),
                    consumption.account_label.as_deref(),
                ) else {
                    return Ok(());
                };
                (
                    format_percent(rule.threshold),
                    format_percent(observed),
                    context,
                )
            }
            UsageAlertUnit::UsdPerHour => {
                let Some(context) =
                    agent_rate_context_copy(None, consumption.account_label.as_deref())
                else {
                    return Ok(());
                };
                (format_usd(rule.threshold), format_usd(observed), context)
            }
            _ => return Ok(()),
        };
        let Some((title, body)) =
            agent_rate_card_copy(name, &threshold_text, &observed_text, &context)
        else {
            return Ok(());
        };
        if durable_state_store.try_trigger_usage_alert(&rule.rule_id, rule.updated_at_ms, now_ms)? {
            if let Err(err) = durable_state_store.record_person_notice(StoredNotice {
                card_id: format!("usage_alert_{now_ms}_{:016x}", rand::random::<u64>()),
                owner_user_id: rule.owner_user_id.clone(),
                session_id: session_id.to_owned(),
                agent_id: agent_id.to_owned(),
                title,
                body: Some(body),
                link: None,
                priority: PersonInboxPriority::Normal,
                created_at_ms: now_ms,
                read: false,
                seen_at_ms: None,
                folded: 0,
            }) {
                let _ = durable_state_store.reset_usage_alert_triggered(&rule.rule_id, now_ms);
                return Err(err);
            }
            record_inbox_change();
        }
    } else if rule.triggered {
        let _ = durable_state_store.reset_usage_alert_triggered(&rule.rule_id, now_ms)?;
    }
    Ok(())
}

pub(crate) fn evaluate_account_rule_with_profile(
    durable_state_store: &DurableKernelStateStore,
    history: &OperationalHistoryStore,
    record_inbox_change: impl Fn(),
    rule: &StoredUsageAlertRule,
    profile: &ProviderAccountProfile,
    now_ms: u64,
) -> Result<(), DaemonError> {
    let observed = account_observed_value(
        history,
        &profile.owner_user_id,
        &profile.provider,
        &profile.profile_id,
        &profile.usage,
        rule.unit,
        now_ms,
    );
    let Some((observed, meter_label)) = observed else {
        return Ok(());
    };
    if observed >= rule.threshold {
        let label = if profile.label.trim().is_empty() {
            profile.provider.as_str()
        } else {
            profile.label.as_str()
        };
        let Some((title, body)) = (match rule.unit {
            UsageAlertUnit::WindowPercent => {
                let Some(window) = account_window_fragment_copy(meter_label.as_deref()) else {
                    return Ok(());
                };
                account_window_card_copy(
                    label,
                    &format_percent(rule.threshold),
                    &format_percent(observed),
                    &window,
                )
            }
            UsageAlertUnit::SpendUsd => {
                account_spend_card_copy(label, &format_usd(rule.threshold), &format_usd(observed))
            }
            _ => return Ok(()),
        }) else {
            return Ok(());
        };
        if durable_state_store.try_trigger_usage_alert(&rule.rule_id, rule.updated_at_ms, now_ms)? {
            if let Err(err) = durable_state_store.record_person_notice(StoredNotice {
                card_id: format!("usage_alert_acct_{now_ms}_{:016x}", rand::random::<u64>()),
                owner_user_id: rule.owner_user_id.clone(),
                session_id: String::new(),
                agent_id: format!(
                    "{USAGE_ALERT_ACCOUNT_PREFIX}{}:{}",
                    profile.provider, profile.profile_id
                ),
                title,
                body: Some(body),
                link: None,
                priority: PersonInboxPriority::Normal,
                created_at_ms: now_ms,
                read: false,
                seen_at_ms: None,
                folded: 0,
            }) {
                let _ = durable_state_store.reset_usage_alert_triggered(&rule.rule_id, now_ms);
                return Err(err);
            }
            record_inbox_change();
        }
    } else if rule.triggered {
        let _ = durable_state_store.reset_usage_alert_triggered(&rule.rule_id, now_ms)?;
    }
    Ok(())
}

fn account_observed_value(
    history: &OperationalHistoryStore,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
    usage: &ProviderAccountUsageSnapshot,
    unit: UsageAlertUnit,
    now_ms: u64,
) -> Option<(f64, Option<String>)> {
    match unit {
        UsageAlertUnit::WindowPercent => {
            let meter = crate::history::usage_rates::primary_rolling_meter(usage, now_ms)?;
            let used = meter.used_percent?;
            let label = if meter.label.trim().is_empty() {
                None
            } else {
                Some(meter.label.clone())
            };
            Some((used, label))
        }
        UsageAlertUnit::SpendUsd => {
            let turns = history
                .account_usage_turn_records(provider, profile_id, None)
                .unwrap_or_default();
            let samples = history
                .account_usage_samples(owner_user_id, provider, profile_id)
                .unwrap_or_default();
            let summary = crate::history::usage_rates::compute_account_summary(
                usage, &turns, &samples, now_ms,
            )?;
            let usd = summary
                .spend_nanodollars
                .as_deref()
                .and_then(nanodollars_to_usd)?;
            Some((usd, None))
        }
        _ => None,
    }
}

fn nanodollars_to_usd(raw: &str) -> Option<f64> {
    let nanos: u128 = raw.parse().ok()?;
    Some((nanos as f64) / 1_000_000_000.0)
}

fn format_percent(value: f64) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    if (rounded - rounded.round()).abs() < 1e-9 {
        format!("{}%", rounded.round() as i64)
    } else {
        format!("{rounded:.1}%")
    }
}

fn format_usd(value: f64) -> String {
    if value < 0.01 && value > 0.0 {
        format!("${value:.4}")
    } else {
        format!("${value:.2}")
    }
}

const USAGE_ALERT_CARD_TYPE: &str = "notify_person_notice_origin_agent";

fn registered_copy(key: &str) -> Option<&'static str> {
    let copy = crate::session::runtime_card_copy(USAGE_ALERT_CARD_TYPE, key);
    if copy.is_none() {
        tracing::error!(
            card_type = USAGE_ALERT_CARD_TYPE,
            key,
            "usage alert card refused: unregistered wording"
        );
    }
    copy
}

fn agent_rate_context_copy(meter: Option<&str>, acct: Option<&str>) -> Option<String> {
    match (meter, acct) {
        (Some(meter), Some(acct)) => Some(
            registered_copy("usage_alert_context_meter_on_account")?
                .replace("{meter}", meter)
                .replace("{acct}", acct),
        ),
        (Some(meter), None) => {
            Some(registered_copy("usage_alert_context_meter")?.replace("{meter}", meter))
        }
        (None, Some(acct)) => {
            Some(registered_copy("usage_alert_context_account")?.replace("{acct}", acct))
        }
        (None, None) => Some(String::new()),
    }
}

fn account_window_fragment_copy(meter: Option<&str>) -> Option<String> {
    match meter {
        Some(meter) => Some(registered_copy("usage_alert_window_named")?.replace("{meter}", meter)),
        None => Some(registered_copy("usage_alert_window_unnamed")?.to_owned()),
    }
}

fn agent_rate_card_copy(
    name: &str,
    threshold: &str,
    observed: &str,
    context: &str,
) -> Option<(String, String)> {
    let title = registered_copy("usage_alert_agent_rate_title")?
        .replace("{name}", name)
        .replace("{threshold}", threshold);
    let body = registered_copy("usage_alert_agent_rate_body")?
        .replace("{observed}", observed)
        .replace("{context}", context);
    Some((title, body))
}

fn account_window_card_copy(
    label: &str,
    threshold: &str,
    observed: &str,
    window: &str,
) -> Option<(String, String)> {
    let title = registered_copy("usage_alert_account_window_title")?
        .replace("{label}", label)
        .replace("{threshold}", threshold);
    let body = registered_copy("usage_alert_account_window_body")?
        .replace("{observed}", observed)
        .replace("{window}", window);
    Some((title, body))
}

fn account_spend_card_copy(
    label: &str,
    threshold: &str,
    observed: &str,
) -> Option<(String, String)> {
    let title = registered_copy("usage_alert_account_spend_title")?
        .replace("{label}", label)
        .replace("{threshold}", threshold);
    let body = registered_copy("usage_alert_account_spend_body")?.replace("{observed}", observed);
    Some((title, body))
}
