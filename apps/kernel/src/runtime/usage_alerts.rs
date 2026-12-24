pub(crate) use chariox_kernel_base::runtime::usage_alerts::*;

use crate::error::DaemonError;
use crate::local::{LocalDaemonResponse, SetUsageAlertRequest, UsageAlertTarget};
use crate::runtime::command::{caller_user_id, KernelCaller};
use crate::runtime::state::KernelRuntimeState;
use crate::session::unix_epoch_ms;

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
