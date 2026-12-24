//! What changed when a person or an agent changed an agent's settings: the durable record and the
//! line the pane shows. The settings themselves are written by the profile and config updates.

use super::*;
use crate::local::SettingsApplies;

/// Who asked for a settings change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum SettingsOrigin {
    #[default]
    Person,
    Agent(String),
    /// An outside agent acting for the person through an owner grant.
    ExternalAgent,
    /// Automatic start-up backfill for stored agents missing an explicit model or variant.
    StartupDefault,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SettingChange {
    pub(crate) field: &'static str,
    pub(crate) old: String,
    pub(crate) new: String,
}

/// An agent's settings as people read them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentSettingsView {
    provider: String,
    account: String,
    model: String,
    effort: String,
    service_tier: String,
    mode: String,
    permission: String,
    directory: String,
}

impl AgentSettingsView {
    pub(crate) fn changes_to(&self, after: &Self) -> Vec<SettingChange> {
        [
            ("provider", &self.provider, &after.provider),
            ("account", &self.account, &after.account),
            ("model", &self.model, &after.model),
            ("effort", &self.effort, &after.effort),
            ("service_tier", &self.service_tier, &after.service_tier),
            ("mode", &self.mode, &after.mode),
            ("permission", &self.permission, &after.permission),
            ("directory", &self.directory, &after.directory),
        ]
        .into_iter()
        .filter(|(_, old, new)| old != new)
        .map(|(field, old, new)| SettingChange {
            field,
            old: old.clone(),
            new: new.clone(),
        })
        .collect()
    }
}

/// One agent of one session.
type AgentKey = (String, String);

/// The changes held for one agent and who asked last.
type PendingChanges = (Vec<SettingChange>, SettingsOrigin);

/// Changes accepted for a running turn that its process has not taken yet, by agent: the oldest
/// value and the newest of each field, and who asked last, so one swap shows one line.
#[derive(Debug, Clone, Default)]
pub(crate) struct PendingSettingsNotices {
    inner: Arc<std::sync::Mutex<BTreeMap<AgentKey, PendingChanges>>>,
}

pub(super) fn merge_setting_changes(base: &mut Vec<SettingChange>, incoming: Vec<SettingChange>) {
    for change in incoming {
        match base.iter_mut().find(|held| held.field == change.field) {
            Some(held) => held.new = change.new,
            None => base.push(change),
        }
    }
    base.retain(|change| change.old != change.new);
}

impl PendingSettingsNotices {
    pub(crate) fn add(
        &self,
        session_id: &str,
        agent_id: &str,
        changes: Vec<SettingChange>,
        by: &SettingsOrigin,
    ) {
        let mut pending = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (entry, last_by) = pending
            .entry((session_id.to_string(), agent_id.to_string()))
            .or_insert_with(|| (Vec::new(), by.clone()));
        *last_by = by.clone();
        merge_setting_changes(entry, changes);
    }

    pub(crate) fn take(&self, session_id: &str, agent_id: &str) -> Option<PendingChanges> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&(session_id.to_string(), agent_id.to_string()))
    }
}

impl KernelRuntimeOwnedState {
    pub(super) fn agent_settings_view(
        &self,
        agent: &crate::agent::AgentInstance,
    ) -> Result<AgentSettingsView, DaemonError> {
        let session = self.session_store.get_session(agent.session_id())?;
        let limit =
            self.agent_store
                .effective_execution_config(&session, agent, &self.session_store);
        let account = self.account_label(agent, agent.provider_account_profile());
        Ok(AgentSettingsView {
            provider: agent.provider().to_string(),
            account,
            model: agent.model().unwrap_or("default").to_string(),
            effort: agent.effort().unwrap_or("default").to_string(),
            service_tier: agent.service_tier().unwrap_or("standard").to_string(),
            mode: format!("{:?}", limit.mode).to_lowercase(),
            permission: format!("{:?}", limit.permission_level).to_lowercase(),
            directory: agent
                .worktree_id()
                .unwrap_or_else(|| session.worktree_id())
                .to_string(),
        })
    }

    /// The account's name as people know it.
    pub(super) fn account_label(
        &self,
        agent: &crate::agent::AgentInstance,
        profile_id: &str,
    ) -> String {
        let owner = crate::account_profile::provider_account_authority_owner_user_id(
            &self.config_projection.snapshot(),
            agent.owner_user_id(),
        );
        self.provider_account_profiles
            .get(&owner, agent.provider(), profile_id)
            .map(|profile| profile.label)
            .unwrap_or_else(|_| profile_id.to_string())
    }

    /// What the agent above allows this agent's mode and permission level, apart from any value
    /// the agent holds itself. Only these two settings have a limit from above.
    fn parent_cap(
        &self,
        agent: &crate::agent::AgentInstance,
    ) -> Result<crate::session::EffectiveAgentExecutionConfig, DaemonError> {
        let session = self.session_store.get_session(agent.session_id())?;
        let mut capped = agent.clone();
        capped.set_execution_mode_override(None);
        capped.set_permission_level_override(None);
        capped.set_parent_limit_waived(false);
        Ok(self
            .agent_store
            .effective_execution_config(&session, &capped, &self.session_store))
    }

    /// Refuses a mode or permission level an agent asks for above what the agent above allows,
    /// and says so on the pane. The person's own request is never refused: it is applied and
    /// holds against that limit.
    pub(super) fn refuse_above_parent_cap(
        &self,
        agent: &crate::agent::AgentInstance,
        origin: &SettingsOrigin,
        mode: Option<crate::provider::AgentExecutionMode>,
        level: Option<crate::provider::AgentPermissionLevel>,
    ) -> Result<(), DaemonError> {
        if !matches!(origin, SettingsOrigin::Agent(_)) {
            return Ok(());
        }
        let cap = self.parent_cap(agent)?;
        let agents = self.agent_store.list_agents();
        let limiting =
            |holds_lower: &dyn Fn(&crate::session::EffectiveAgentExecutionConfig) -> bool| {
                if agent.peer_spawn_limit().as_ref().is_some_and(holds_lower) {
                    return "the spawning agent".to_string();
                }
                for parent in crate::agent::authority_limit::ancestors(agent, &agents) {
                    let Ok(room) = self.session_store.get_session(parent.session_id()) else {
                        break;
                    };
                    let own = crate::session::effective_agent_execution_config(&room, Some(parent));
                    if holds_lower(&own) {
                        return parent
                            .alias()
                            .unwrap_or_else(|| parent.agent_ref())
                            .to_string();
                    }
                    if parent.parent_limit_waived() {
                        break;
                    }
                }
                "the room".to_string()
            };
        let mut refused = Vec::new();
        if let Some(mode) = mode.filter(|mode| !cap.mode.permits(*mode)) {
            let name = limiting(&|own| !own.mode.permits(mode));
            refused.push(format!(
                "mode {mode:?} refused: limited by {name} to {:?}",
                cap.mode
            ));
        }
        if let Some(level) = level.filter(|level| !cap.permission_level.permits(*level)) {
            let name = limiting(&|own| !own.permission_level.permits(level));
            refused.push(format!(
                "permission {level:?} refused: limited by {name} to {:?}",
                cap.permission_level
            ));
        }
        if refused.is_empty() {
            return Ok(());
        }
        let message = format!(
            "{}; the person can raise it",
            refused.join("; ").to_lowercase()
        );
        self.record_notice_for_agent(
            agent.session_id(),
            None,
            Some(agent.id()),
            self.attachment_store
                .list_session_attachment_ids(agent.session_id()),
            message.clone(),
        );
        Err(DaemonError::LocalTransport {
            operation: "agent settings",
            message,
        })
    }

    /// Whether the person's mode or permission level for this agent sits above what the agent
    /// above allows, so it must hold against that limit.
    pub(super) fn person_raised_above_parent_cap(
        &self,
        agent: &crate::agent::AgentInstance,
        mode: Option<Option<crate::provider::AgentExecutionMode>>,
        level: Option<Option<crate::provider::AgentPermissionLevel>>,
    ) -> Result<bool, DaemonError> {
        let session = self.session_store.get_session(agent.session_id())?;
        let mut next = agent.clone();
        if let Some(mode) = mode {
            next.set_execution_mode_override(mode);
        }
        if let Some(level) = level {
            next.set_permission_level_override(level);
        }
        let own = crate::session::effective_agent_execution_config(&session, Some(&next));
        let cap = self.parent_cap(agent)?;
        Ok(!cap.mode.permits(own.mode) || !cap.permission_level.permits(own.permission_level))
    }

    /// The durable record of an accepted change: old -> new, who asked, why, and when it applies.
    pub(super) fn record_settings_change(
        &self,
        agent_id: &str,
        changes: &[SettingChange],
        origin: &SettingsOrigin,
        reason: Option<&str>,
        applies: SettingsApplies,
    ) {
        let who = match origin {
            SettingsOrigin::Person => serde_json::json!({"kind": "person"}),
            SettingsOrigin::Agent(id) => serde_json::json!({"kind": "agent", "agent_id": id}),
            SettingsOrigin::ExternalAgent => serde_json::json!({"kind": "external_agent"}),
            SettingsOrigin::StartupDefault => serde_json::json!({"kind": "startup_default"}),
        };
        let payload = serde_json::json!({
            "agent_id": agent_id,
            "changes": changes.iter().map(|change| serde_json::json!({
                "field": change.field, "old": change.old, "new": change.new,
            })).collect::<Vec<_>>(),
            "by": who,
            "reason": reason,
            "applies": match applies {
                SettingsApplies::Now => "now",
                SettingsApplies::AtStepBoundary => "at_step_boundary",
                SettingsApplies::AtTurnEnd => "at_turn_end",
            },
        });
        if let Err(error) = self.durable_state_store.append_event(
            "agent.settings_changed",
            Some(agent_id.to_string()),
            payload,
        ) {
            crate::logging::warn_with_fields(
                "daemon.agent_settings",
                "could not record a settings change",
                serde_json::json!({"agent_id": agent_id, "error": error.to_string()}),
            );
        }
    }

    /// Who changed an agent's instructions, as its settings keep it.
    pub(super) fn instructions_author(
        &self,
        origin: &SettingsOrigin,
    ) -> crate::agent::AgentInstructionsAuthor {
        use crate::agent::AgentInstructionsAuthor;
        match origin {
            SettingsOrigin::Agent(agent_id) => AgentInstructionsAuthor::Agent {
                agent_id: agent_id.clone(),
                name: self.settings_origin_name(origin),
            },
            SettingsOrigin::ExternalAgent => AgentInstructionsAuthor::ExternalAgent,
            SettingsOrigin::Person | SettingsOrigin::StartupDefault => {
                AgentInstructionsAuthor::Person
            }
        }
    }

    /// Who asked, as the pane line names them.
    fn settings_origin_name(&self, origin: &SettingsOrigin) -> String {
        match origin {
            SettingsOrigin::Person => "you".to_string(),
            SettingsOrigin::ExternalAgent => "an outside agent, for you".to_string(),
            SettingsOrigin::StartupDefault => "kernel startup".to_string(),
            SettingsOrigin::Agent(id) => self
                .agent_store
                .get_agent(id)
                .map(|agent| {
                    agent
                        .alias()
                        .unwrap_or_else(|| agent.agent_ref())
                        .to_string()
                })
                .unwrap_or_else(|_| id.clone()),
        }
    }

    /// The pane line of a change: "Model changed to X by you, continuing." once the process took it,
    /// "Model changes to X by you when this turn ends." while it waits for the turn to end.
    pub(super) fn announce_settings_change(
        &self,
        session_id: &str,
        agent_id: &str,
        changes: &[SettingChange],
        by: &SettingsOrigin,
        waiting_for_turn_end: bool,
        continuing: bool,
    ) {
        if changes.is_empty() {
            return;
        }
        let parts = changes
            .iter()
            .map(|change| {
                let noun = change.field;
                if waiting_for_turn_end {
                    format!("{noun} changes to {}", change.new)
                } else {
                    format!("{noun} changed to {}", change.new)
                }
            })
            .collect::<Vec<_>>();
        let mut line = parts.join(", ");
        line.push_str(&format!(" by {}", self.settings_origin_name(by)));
        if waiting_for_turn_end {
            line.push_str(" when this turn ends");
        } else if continuing {
            line.push_str(", continuing");
        }
        line.push('.');
        self.post_settings_line(session_id, agent_id, line);
    }

    /// The pane line of a change that waits for the agent's background command to end: the
    /// provider process that runs it keeps the old settings until then.
    pub(super) fn announce_settings_change_after_command(
        &self,
        session_id: &str,
        agent_id: &str,
        changes: &[SettingChange],
        by: &SettingsOrigin,
    ) {
        if changes.is_empty() {
            return;
        }
        let parts = changes
            .iter()
            .map(|change| format!("{} changes to {}", change.field, change.new))
            .collect::<Vec<_>>();
        let mut line = parts.join(", ");
        line.push_str(&format!(
            " by {} when its background command ends.",
            self.settings_origin_name(by)
        ));
        self.post_settings_line(session_id, agent_id, line);
    }

    /// The pane line of changed instructions, so the person sees a change an agent made.
    pub(super) fn announce_instructions_change(
        &self,
        session_id: &str,
        agent_id: &str,
        removed: bool,
        by: &SettingsOrigin,
    ) {
        let what = if removed { "removed" } else { "changed" };
        let who = self.settings_origin_name(by);
        let line = format!("instructions {what} by {who}.");
        self.post_settings_line(session_id, agent_id, line);
    }

    fn post_settings_line(&self, session_id: &str, agent_id: &str, line: String) {
        let mut chars = line.chars();
        let line = chars
            .next()
            .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
            .unwrap_or_default();
        self.record_notice_for_agent(
            session_id,
            None,
            Some(agent_id),
            self.attachment_store
                .list_session_attachment_ids(session_id),
            line,
        );
    }

    /// Whether the agent's stale provider process still runs a background command: a change
    /// that needs a new process waits for it.
    fn change_waits_for_background_command(&self, agent: &crate::agent::AgentInstance) -> bool {
        self.provider_store
            .get_run_for_agent(agent.session_id(), agent.id())
            .is_some_and(|run| {
                run_profile_is_stale_for_agent(&run, agent)
                    && self
                        .run_has_running_background_calls(agent.session_id(), run.id())
                        .unwrap_or(false)
            })
    }

    /// Whether the process can be relaunched on the agent's profile now. The worker relaunches a
    /// leased Claude process from its own tracked copy of the account (row 577); an account it
    /// does not hold yet is copied there with the next prompt, so a change to it waits for the
    /// turn end.
    pub(super) fn can_relaunch_with_held_credential(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        agent: &crate::agent::AgentInstance,
    ) -> bool {
        let config = self.config_projection.snapshot();
        can_relaunch_run_with_held_credential(
            &config,
            &self.provider_account_profiles,
            self.provider_run_projection
                .is_leased_provider_run(run.id()),
            agent,
        )
    }

    pub(super) fn run_eligible_for_mid_turn_settings_swap(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        agent: &crate::agent::AgentInstance,
    ) -> bool {
        run_eligible_for_mid_turn_settings_swap(
            run,
            agent,
            self.provider_store
                .adapter_resumes_conversation_in_new_process(run.adapter_key()),
            self.can_relaunch_with_held_credential(run, agent),
        )
    }
}

/// Shared eligibility check for whether a worker already holds a usable credential to relaunch a
/// leased Claude run mid-turn.
pub(crate) fn can_relaunch_run_with_held_credential(
    config: &crate::config::DaemonConfig,
    provider_account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    is_leased_provider_run: bool,
    agent: &crate::agent::AgentInstance,
) -> bool {
    if !is_leased_provider_run
        || crate::provider::canonical_provider_family(agent.provider()).unwrap_or(agent.provider())
            != "claude"
    {
        return true;
    }
    crate::account_profile::provider_account_authority_owner_for_profile(
        config,
        provider_account_profiles,
        agent.owner_user_id(),
        agent.provider(),
        agent.provider_account_profile(),
    )
    .and_then(|owner| {
        provider_account_profiles.get(&owner, agent.provider(), agent.provider_account_profile())
    })
    .is_ok_and(|profile| {
        profile.auth_state == crate::account_profile::ProviderAccountAuthState::Authenticated
    })
}

/// Whether a live Chariox run must be retired before starting the next turn: either it was
/// explicitly marked `settings_stale`, or (defense-in-depth, e.g. after a hot reload) a
/// non-substitute run's canonical provider family or concrete account profile no longer matches
/// the agent's configured profile.
pub(crate) fn run_profile_is_stale_for_agent(
    run: &crate::provider::RuntimeProviderRun,
    agent: &crate::agent::AgentInstance,
) -> bool {
    if !run.client_interface().is_chariox()
        || run.state() == crate::provider::ProviderRunState::Ended
    {
        return false;
    }
    if run.settings_stale() {
        return true;
    }
    if run.turn_substitute().is_some() {
        return false;
    }
    let expected_provider = crate::provider::provider_id_for_launch(agent.provider());
    if let (Some(run_family), Some(agent_family)) = (
        crate::provider::canonical_provider_family(run.provider()),
        crate::provider::canonical_provider_family(expected_provider),
    ) {
        if run_family != agent_family {
            return true;
        }
    }
    if crate::provider::canonical_provider_family(expected_provider).is_some() {
        let agent_account = agent.provider_account_profile();
        if agent_account != "default"
            && run.account_profile() != agent_account
            && crate::account_profile::provider_account_selection_for_run(run) != agent_account
        {
            return true;
        }
    }
    false
}

/// Shared mid-turn swap eligibility check: only a live, stale Chariox run in the same provider
/// family whose adapter resumes conversations in a new process and whose credential is already
/// held may swap mid-turn; all other stale runs defer to turn end.
pub(crate) fn run_eligible_for_mid_turn_settings_swap(
    run: &crate::provider::RuntimeProviderRun,
    agent: &crate::agent::AgentInstance,
    adapter_resumes_conversation_in_new_process: bool,
    relaunchable_with_held_credential: bool,
) -> bool {
    if !run.settings_stale()
        || run.state() == crate::provider::ProviderRunState::Ended
        || !run.client_interface().is_chariox()
        || agent.remote_execution().is_some()
        || !adapter_resumes_conversation_in_new_process
    {
        return false;
    }
    let same_family = crate::provider::canonical_provider_family(run.provider())
        .unwrap_or(run.provider())
        == crate::provider::canonical_provider_family(agent.provider()).unwrap_or(agent.provider());
    same_family && relaunchable_with_held_credential
}

/// Who asked for a change and why.
#[derive(Debug, Clone)]
pub(crate) struct SettingsContext {
    pub(crate) origin: SettingsOrigin,
    pub(crate) reason: Option<String>,
    pub(crate) at_turn_end: bool,
}

impl SettingsContext {
    pub(crate) fn person() -> Self {
        Self {
            origin: SettingsOrigin::Person,
            reason: None,
            at_turn_end: false,
        }
    }

    pub(crate) fn external_agent(reason: Option<String>) -> Self {
        Self {
            origin: SettingsOrigin::ExternalAgent,
            reason: reason
                .map(|reason| reason.trim().to_string())
                .filter(|reason| !reason.is_empty()),
            at_turn_end: false,
        }
    }

    pub(crate) fn agent(agent_id: &str, reason: Option<String>) -> Self {
        Self {
            origin: SettingsOrigin::Agent(agent_id.to_string()),
            reason: reason
                .map(|reason| reason.trim().to_string())
                .filter(|reason| !reason.is_empty()),
            at_turn_end: false,
        }
    }

    pub(crate) fn startup_default() -> Self {
        Self {
            origin: SettingsOrigin::StartupDefault,
            reason: None,
            at_turn_end: false,
        }
    }
}

impl KernelRuntimeState {
    /// Records a change that was written to `agent`, and says when its provider takes it. For a
    /// running turn the provider's process is marked stale when it cannot take the change in
    /// place: the step-boundary swap or the next dispatch then replaces it.
    pub(super) fn settle_settings_change(
        &self,
        before: &AgentSettingsView,
        agent: &crate::agent::AgentInstance,
        context: &SettingsContext,
        active_turn: bool,
    ) -> Result<SettingsApplies, DaemonError> {
        let owned = &self.owned;
        // Start-up backfill gives a legacy stored agent an explicit default silently: nobody asked
        // for a change, so it must neither record a fake person change nor post "changed by you".
        if matches!(context.origin, SettingsOrigin::StartupDefault) {
            return Ok(SettingsApplies::Now);
        }
        let changes = before.changes_to(&owned.agent_settings_view(agent)?);
        if changes.is_empty() {
            return Ok(SettingsApplies::Now);
        }
        // A leased agent's process runs on the worker, which settles the same change against its
        // own backing agent and tells the agent at its step boundary; the home only records it.
        let worker_applies = active_turn && agent.remote_execution().is_some();
        let waits_for_command = !active_turn
            && !worker_applies
            && agent.remote_execution().is_none()
            && owned.change_waits_for_background_command(agent);
        let applies = if worker_applies {
            SettingsApplies::AtStepBoundary
        } else if active_turn {
            self.mark_running_process_stale(agent, &changes)
        } else if waits_for_command {
            SettingsApplies::AtTurnEnd
        } else {
            SettingsApplies::Now
        };
        owned.record_settings_change(
            agent.id(),
            &changes,
            &context.origin,
            context.reason.as_deref(),
            applies,
        );
        if worker_applies {
            return Ok(applies);
        }
        match applies {
            SettingsApplies::Now => owned.announce_settings_change(
                agent.session_id(),
                agent.id(),
                &changes,
                &context.origin,
                false,
                false,
            ),
            SettingsApplies::AtStepBoundary => {
                owned.pending_settings_notices.add(
                    agent.session_id(),
                    agent.id(),
                    changes,
                    &context.origin,
                );
            }
            SettingsApplies::AtTurnEnd if waits_for_command => {
                owned.announce_settings_change_after_command(
                    agent.session_id(),
                    agent.id(),
                    &changes,
                    &context.origin,
                );
                // The new process announces that it took the change, when the command ended.
                owned.pending_settings_notices.add(
                    agent.session_id(),
                    agent.id(),
                    changes,
                    &context.origin,
                );
            }
            SettingsApplies::AtTurnEnd => owned.announce_settings_change(
                agent.session_id(),
                agent.id(),
                &changes,
                &context.origin,
                true,
                false,
            ),
        }
        Ok(applies)
    }

    fn mark_running_process_stale(
        &self,
        agent: &crate::agent::AgentInstance,
        changes: &[SettingChange],
    ) -> SettingsApplies {
        let owned = &self.owned;
        let Some(run) = owned
            .provider_store
            .get_run_for_agent(agent.session_id(), agent.id())
            .filter(|run| run.state() != crate::provider::ProviderRunState::Ended)
        else {
            return SettingsApplies::Now;
        };
        let in_place = owned
            .provider_store
            .adapter_supports_turn_scoped_execution_config(run.adapter_key());
        let process_bound = changes
            .iter()
            .any(|change| !(in_place && matches!(change.field, "mode" | "permission")));
        if !process_bound || !run.client_interface().is_chariox() {
            return SettingsApplies::Now;
        }
        if let Err(error) = owned.provider_store.mark_run_settings_stale(run.id()) {
            crate::logging::warn_with_fields(
                "daemon.agent_settings",
                "could not mark a provider run for a settings change",
                serde_json::json!({"provider_run_id": run.id(), "error": error.to_string()}),
            );
        }
        let canonical = |provider: &str| {
            crate::provider::canonical_provider_family(provider)
                .unwrap_or(provider)
                .to_string()
        };
        let relaunchable = owned.can_relaunch_with_held_credential(&run, agent);
        if relaunchable
            && owned
                .provider_store
                .adapter_resumes_conversation_in_new_process(run.adapter_key())
            && canonical(run.provider()) == canonical(agent.provider())
        {
            SettingsApplies::AtStepBoundary
        } else {
            SettingsApplies::AtTurnEnd
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(field: &'static str, old: &str, new: &str) -> SettingChange {
        SettingChange {
            field,
            old: old.into(),
            new: new.into(),
        }
    }

    #[test]
    fn several_changes_of_a_step_keep_the_first_old_and_the_last_new_value() {
        let pending = PendingSettingsNotices::default();
        pending.add(
            "s",
            "a",
            vec![change("model", "haiku", "sonnet")],
            &SettingsOrigin::Person,
        );
        pending.add(
            "s",
            "a",
            vec![change("model", "sonnet", "opus")],
            &SettingsOrigin::Person,
        );
        pending.add(
            "s",
            "a",
            vec![change("effort", "low", "high")],
            &SettingsOrigin::Person,
        );
        let (changes, by) = pending.take("s", "a").expect("changes are pending");
        assert_eq!(
            changes,
            vec![
                change("model", "haiku", "opus"),
                change("effort", "low", "high")
            ]
        );
        assert_eq!(by, SettingsOrigin::Person);
        assert!(pending.take("s", "a").is_none());
    }

    #[test]
    fn a_change_taken_back_before_the_step_ends_shows_nothing() {
        let pending = PendingSettingsNotices::default();
        pending.add(
            "s",
            "a",
            vec![change("model", "haiku", "sonnet")],
            &SettingsOrigin::Person,
        );
        pending.add(
            "s",
            "a",
            vec![change("model", "sonnet", "haiku")],
            &SettingsOrigin::Person,
        );
        let (changes, _) = pending.take("s", "a").unwrap_or_default();
        assert!(changes.is_empty());
    }
}
