//! Row 569: the account's machine limits and the owner's daily budget for acquiring without asking, as
//! agents read and change them. The person decides every raise; an agent lowers directly.
//!
//! Authority is the kernel's, not the page's: whatever path an agent takes (the tools, the CLI, a
//! raw control-plane request), `authorize_account_change` decides before the connected service is
//! asked, and only it attaches the approval the service checks.
use super::*;
use crate::local::MachineAllocationCapability;
use crate::local::{
    AccountLimitValues, AccountLimitsReading, LimitApproval, LimitApprovalKind, LimitScope,
    MachineLimitsReading, NoAskLimitsReading,
};
use crate::runtime::state::{LimitGrant, RequestedRaise};

/// The account's limits as the connected service answered them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AccountLimits {
    pub(crate) values: AccountLimitValues,
    pub(crate) currency: String,
    pub(crate) version: u64,
    pub(crate) machines_in_use: Option<u32>,
    pub(crate) spend_today_micros: Option<u64>,
}

impl AccountLimits {
    pub(crate) fn from_response(response: &crate::local::ControlPlaneResponse) -> Option<Self> {
        match response {
            crate::local::ControlPlaneResponse::Limits {
                machines_at_once,
                spend_per_day_micros,
                currency,
                version,
                machines_in_use,
                spend_today_micros,
            } => Some(Self {
                values: AccountLimitValues {
                    machines_at_once: *machines_at_once,
                    spend_per_day_micros: *spend_per_day_micros,
                },
                currency: currency.clone(),
                version: *version,
                machines_in_use: *machines_in_use,
                spend_today_micros: *spend_today_micros,
            }),
            _ => None,
        }
    }

    /// The same limits at the same version and currency: what an approval was given for. How many machines run, or what is
    /// spent today, moves while the person decides and is not what they approved.
    pub(crate) fn same_limits(&self, other: &Self) -> bool {
        self.values == other.values
            && self.currency == other.currency
            && self.version == other.version
    }

    fn reading(&self) -> AccountLimitsReading {
        AccountLimitsReading {
            machines_at_once: self.values.machines_at_once,
            machines_in_use: self.machines_in_use,
            spend_today_micros: self.spend_today_micros,
            spend_per_day_micros: self.values.spend_per_day_micros,
            currency: self.currency.clone(),
            version: self.version,
        }
    }
}

/// What the kernel knows of the account's limits when it admits an acquisition without asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AccountBound {
    /// The connected service has no account limits (or the owner allows nothing without asking).
    None,
    /// The service has them and the read failed: nothing goes ahead without asking on a guess.
    Unread,
    Limits(AccountLimits),
}

pub(super) fn plural_machines(count: u32) -> String {
    plural(count)
}

fn plural(count: u32) -> String {
    format!("{count} machine{}", if count == 1 { "" } else { "s" })
}

pub(super) fn amount_text(micros: u64, currency: &str) -> String {
    let whole = micros / 1_000_000;
    let fraction = micros % 1_000_000;
    if micros.is_multiple_of(10_000) {
        format!("{whole}.{:02} {currency}", fraction / 10_000)
    } else {
        let fraction = format!("{fraction:06}");
        format!("{whole}.{} {currency}", fraction.trim_end_matches('0'))
    }
}

/// "the account allows 3 machines": the neutral words for a machine count the account bounds.
pub(super) fn account_allows_machines(count: u32) -> String {
    format!("the account allows {}", plural(count))
}

/// "the account allows 10.00 EUR a day".
pub(super) fn account_allows_spend(micros: u64, currency: &str) -> String {
    format!("the account allows {} a day", amount_text(micros, currency))
}

/// The owner's daily budget for acquiring without asking and what applies once the account's daily
/// limit bounds it. With no budget of the owner's, the account's limit is the budget.
pub(crate) fn no_ask_reading(
    settings: &crate::config::UserAgentsConfig,
    account: Option<&AccountLimits>,
) -> NoAskLimitsReading {
    let own = settings.offload_daily_cap_micros;
    let effective = match (own, account) {
        (own, None) => own,
        (None, Some(a)) => Some(a.values.spend_per_day_micros),
        (Some(own), Some(a)) => Some(own.min(a.values.spend_per_day_micros)),
    };
    NoAskLimitsReading {
        enabled: settings.offload_without_asking == Some(true),
        spend_per_day_micros: own,
        effective_spend_per_day_micros: effective,
        clamped: matches!((own, effective), (Some(own), Some(effective)) if effective < own),
    }
}

/// Which fields a change would raise above their current value.
fn raised(from: &AccountLimitValues, to: &AccountLimitValues) -> RequestedRaise {
    RequestedRaise {
        machines_at_once: (to.machines_at_once > from.machines_at_once)
            .then_some(to.machines_at_once),
        spend_per_day_micros: (to.spend_per_day_micros > from.spend_per_day_micros)
            .then_some(to.spend_per_day_micros),
    }
}

fn missing_limit_authority(
    scope: LimitScope,
    raise: &RequestedRaise,
    currency: &str,
) -> DaemonError {
    let step = LimitGrant::prompt_for(scope, raise, currency).map_or_else(
        || {
            let scope_name = match scope { LimitScope::Account => "account", LimitScope::NoAsk => "without asking" };
            let mut values = Vec::new();
            if let Some(machines) = raise.machines_at_once { values.push(format!("{machines} machines at once")); }
            if let Some(spend) = raise.spend_per_day_micros { values.push(format!("{} a day", amount_text(spend, currency))); }
            format!("Have the Room owner set their {scope_name} limits directly to {}. The existing named /sudo amount grammar cannot represent this exact request; nothing is rounded or widened.", values.join(" and "))
        },
        |prompt| format!("Have the Room owner submit `/sudo {prompt}` for this Room and agent, then retry this exact change."),
    );
    acquisition_error("owner_action_required", &format!("The person's named authority is required to raise these limits. Nothing changed. {step}"))
}

impl KernelRuntimeState {
    /// The account limits an agent's change may apply, or the approval the service needs for it.
    /// `None` approval: the person changes their own limits, or the agent only lowers them.
    pub(crate) async fn authorize_account_change(
        &self,
        command: &KernelCommand,
        current: &AccountLimits,
        request: &ControlPlaneRequest,
    ) -> Result<Option<LimitApproval>, DaemonError> {
        let ControlPlaneRequest::SetLimits {
            expected_version,
            machines_at_once,
            spend_per_day_micros,
            approval,
        } = request
        else {
            return Ok(None);
        };
        let Some(caller) = self.agent_caller(command)? else {
            return Ok(None);
        };
        if approval.is_some() {
            return Err(acquisition_error(
                "invalid_request",
                "The person's approval of a raise is attached by the kernel, never sent by an agent",
            ));
        }
        if *expected_version != current.version {
            return Err(stale_limits());
        }
        let to = AccountLimitValues {
            machines_at_once: *machines_at_once,
            spend_per_day_micros: *spend_per_day_micros,
        };
        if raised(&current.values, &to) == RequestedRaise::default() {
            return Ok(None);
        }
        let (kind, reference) = self
            .raise_authority(
                &caller,
                LimitScope::Account,
                &current.values,
                &to,
                &current.currency,
            )
            .await?;
        Ok(Some(LimitApproval {
            kind,
            reference,
            from: current.values,
            to,
        }))
    }

    /// Only the person's parsed, named `/sudo` grant authorizes a raise.
    async fn raise_authority(
        &self,
        caller: &AgentCaller,
        scope: LimitScope,
        from: &AccountLimitValues,
        to: &AccountLimitValues,
        currency: &str,
    ) -> Result<(LimitApprovalKind, String), DaemonError> {
        if let Some((entry, grant)) = self.sudo_limit_grant(caller) {
            if grant.covers_change(scope, &raised(from, to), currency) {
                return Ok((LimitApprovalKind::Sudo, entry));
            }
        }
        Err(missing_limit_authority(scope, &raised(from, to), currency))
    }

    /// What the owner's own `/sudo` named about limits, while that window is live and bound to this
    /// agent's running turn. A window that ended, or belongs to another agent, covers nothing.
    fn sudo_limit_grant(
        &self,
        caller: &AgentCaller,
    ) -> Option<(String, crate::runtime::state::LimitGrant)> {
        let agent = caller.agent.as_deref()?;
        let run = self
            .owned
            .provider_store
            .get_run_for_agent(&caller.room, agent)?;
        let turn = self.sudo_for_run(run.id()).ok()?;
        if turn.agent_id != agent || turn.session_id != caller.room {
            return None;
        }
        Some((turn.entry_id, turn.limit_grant?))
    }

    /// Whether the owner lets agents acquire machines without asking.
    pub(crate) fn no_ask_enabled(&self) -> bool {
        self.owned
            .config_projection
            .snapshot()
            .user_config
            .agents
            .offload_without_asking
            == Some(true)
    }

    /// Reads the owner's no-ask limits and the account's, for the tool, the CLI and the Settings label.
    pub(crate) fn limits_reading(&self, account: Option<&AccountLimits>) -> MachineLimitsReading {
        let settings = self.owned.config_projection.snapshot().user_config.agents;
        MachineLimitsReading {
            account: account.map(AccountLimits::reading),
            no_ask: no_ask_reading(&settings, account),
        }
    }

    /// An agent's (or the owner's) change of the daily budget for acquiring without asking. The write
    /// happens only if the setting is still the one the change was planned and authorized against, so
    /// an edit made meanwhile is never lost. A lower applies; an agent's raise needs the person's exact
    /// named `/sudo`. The owner's own change is the owner's.
    pub(super) async fn change_no_ask_budget(
        &self,
        caller: Option<AgentCaller>,
        spend_per_day_micros: u64,
        account: Option<&AccountLimits>,
    ) -> Result<(), DaemonError> {
        let settings = self.owned.config_projection.snapshot().user_config.agents;
        // The budget in force now: the owner's, else the account's daily limit, else none at all,
        // which allows nothing, so any amount is a raise from it.
        let budget = settings
            .offload_daily_cap_micros
            .or(account.map(|account| account.values.spend_per_day_micros))
            .unwrap_or(0);
        if let Some(caller) = &caller {
            let values = |spend_per_day_micros| AccountLimitValues {
                machines_at_once: 0,
                spend_per_day_micros,
            };
            let (from, to) = (values(budget), values(spend_per_day_micros));
            if raised(&from, &to) != RequestedRaise::default() {
                let currency = account.map_or("", |a| a.currency.as_str());
                self.raise_authority(caller, LimitScope::NoAsk, &from, &to, currency)
                    .await?;
            }
        }
        if settings.offload_daily_cap_micros == Some(spend_per_day_micros) {
            return Ok(());
        }
        self.write_no_ask_budget(settings.offload_daily_cap_micros, spend_per_day_micros)
            .await
    }

    /// Writes the budget, only while the setting is still `expected`.
    async fn write_no_ask_budget(
        &self,
        expected: Option<u64>,
        spend_per_day_micros: u64,
    ) -> Result<(), DaemonError> {
        let projection = self.owned.config_projection.clone();
        let publication = self
            .with_authorized_app_side_effect(move |app| {
                if app.config().user_config.agents.offload_daily_cap_micros != expected {
                    return Err(stale_settings());
                }
                app.apply_no_ask_settings(
                    vec![(
                        "agents.offload_daily_cap_micros",
                        Some(spend_per_day_micros.to_string()),
                    )],
                    &projection,
                )
            })
            .await?;
        // Publication happened under the app lock, once for aliased stores.
        // Return only the commit outcome; never replay a full config after unlocking.
        crate::config::finish_no_ask_publication(publication)
    }
}

/// The limits moved after the caller read them.
pub(crate) fn stale_limits() -> DaemonError {
    acquisition_error(
        "limits_changed",
        "The account limits changed since they were read; read them again before changing them",
    )
}

/// The service has no account limits.
pub(crate) fn no_account_limits() -> DaemonError {
    acquisition_error(
        "no_account_limits",
        "This kernel's connected service has no account limits",
    )
}

/// The budget changed while the person was deciding: the change was approved against a setting that is gone.
pub(crate) fn stale_settings() -> DaemonError {
    acquisition_error(
        "limits_changed",
        "The daily budget for acquiring without asking changed while this was open; read it again before changing it",
    )
}

#[cfg(test)]
mod named_authority_refusal_tests {
    use super::*;

    #[test]
    fn missing_budget_authority_names_one_complete_owner_step() {
        let wanted = RequestedRaise {
            machines_at_once: None,
            spend_per_day_micros: Some(15_000_000),
        };
        let error = missing_limit_authority(LimitScope::NoAsk, &wanted, "EUR");
        let DaemonError::MachineRequest { code, message } = error else {
            panic!("expected the existing machine refusal")
        };
        assert_eq!(code, "owner_action_required");
        assert!(
            message.contains("/sudo raise no-ask limits to 15.00 EUR a day"),
            "{message}"
        );
        assert!(message.contains("Nothing changed"));
    }

    #[test]
    fn an_unrepresentable_exact_amount_is_never_rounded_into_a_broader_grant() {
        let error = missing_limit_authority(
            LimitScope::Account,
            &RequestedRaise {
                machines_at_once: None,
                spend_per_day_micros: Some(15_000_001),
            },
            "EUR",
        );
        let DaemonError::MachineRequest { code, message } = error else {
            panic!("expected the existing machine refusal")
        };
        assert_eq!(code, "owner_action_required");
        assert!(message.contains("15.000001 EUR"), "{message}");
        assert!(
            !message.contains("/sudo raise"),
            "no unusable or rounded owner command: {message}"
        );
    }
}
