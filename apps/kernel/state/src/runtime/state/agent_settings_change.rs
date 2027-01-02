//! What changed when a person or an agent changed an agent's settings: the durable record and the
//! line the pane shows. The settings themselves are written by the profile and config updates.

use super::*;
use crate::local::SettingsApplies;

pub use chariox_kernel_base::boundary_types::{SettingChange, SettingsOrigin};

/// An agent's settings as people read them, plus raw account identity so two distinct accounts
/// that display the same label (unnamed defaults or matching names) are never treated as unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSettingsView {
    provider: String,
    account: String,
    account_id: String,
    model: String,
    effort: String,
    service_tier: String,
    mode: String,
    permission: String,
    directory: String,
}

impl AgentSettingsView {
    pub fn changes_to(&self, after: &Self) -> Vec<SettingChange> {
        let mut changes = Vec::new();
        if self.provider != after.provider {
            changes.push(SettingChange::new(
                "provider",
                &self.provider,
                &after.provider,
            ));
        }
        if self.account_id != after.account_id {
            changes.push(SettingChange::with_ids(
                "account",
                &self.account,
                &after.account,
                &self.account_id,
                &after.account_id,
            ));
        }
        for (field, old, new) in [
            ("model", &self.model, &after.model),
            ("effort", &self.effort, &after.effort),
            ("service_tier", &self.service_tier, &after.service_tier),
            ("mode", &self.mode, &after.mode),
            ("permission", &self.permission, &after.permission),
            ("directory", &self.directory, &after.directory),
        ] {
            if old != new {
                changes.push(SettingChange::new(field, old, new));
            }
        }
        changes
    }
}

/// One agent of one session.
type AgentKey = (String, String);

/// The changes held for one agent and who asked last.
type PendingChanges = (Vec<SettingChange>, SettingsOrigin);

/// Changes accepted for a running turn that its process has not taken yet, by agent: the oldest
/// value and the newest of each field, and who asked last, so one swap shows one line.
#[derive(Debug, Clone, Default)]
pub struct PendingSettingsNotices {
    inner: Arc<std::sync::Mutex<BTreeMap<AgentKey, PendingChanges>>>,
}

pub fn merge_setting_changes(base: &mut Vec<SettingChange>, incoming: Vec<SettingChange>) {
    let mut kind_mismatched = Vec::new();
    for change in incoming {
        match base.iter_mut().find(|held| held.field == change.field) {
            Some(held) => {
                held.new = change.new;
                match (&mut held.ids, change.ids) {
                    (Some((_, held_new_id)), Some((_, incoming_new_id))) => {
                        *held_new_id = incoming_new_id;
                    }
                    (None, None) => {}
                    (held_ids, incoming_ids) => {
                        *held_ids = incoming_ids;
                        kind_mismatched.push(change.field);
                    }
                }
            }
            None => base.push(change),
        }
    }
    base.retain(|change| kind_mismatched.contains(&change.field) || change.is_effective());
}

impl PendingSettingsNotices {
    pub fn add(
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

    pub fn take(&self, session_id: &str, agent_id: &str) -> Option<PendingChanges> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&(session_id.to_string(), agent_id.to_string()))
    }
}

impl KernelRuntimeOwnedState {
    pub fn agent_settings_view(
        &self,
        agent: &crate::agent::AgentInstance,
    ) -> Result<AgentSettingsView, DaemonError> {
        let session = self.session_store.get_session(agent.session_id())?;
        let limit =
            self.agent_store
                .effective_execution_config(&session, agent, &self.session_store);
        let account = self.account_label(agent, agent.provider_account_profile());
        let account_id = format!("{}\0{}", agent.provider(), agent.provider_account_profile());
        Ok(AgentSettingsView {
            provider: agent.provider().to_string(),
            account,
            account_id,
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

    /// The account's name as people know it (the profile's label as Settings -> Accounts shows it,
    /// or the provider's display name when unnamed or `"default"`).
    pub fn account_label(&self, agent: &crate::agent::AgentInstance, profile_id: &str) -> String {
        let owner = crate::account_profile::provider_account_authority_owner_user_id(
            &self.config_projection.snapshot(),
            agent.owner_user_id(),
        );
        self.provider_account_profiles
            .get(&owner, agent.provider(), profile_id)
            .ok()
            .map(|profile| profile.label.trim().to_owned())
            .filter(|label| !label.is_empty() && !label.eq_ignore_ascii_case("default"))
            .unwrap_or_else(|| {
                crate::provider_account_copy::provider_display_name(agent.provider()).into_owned()
            })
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
    pub fn refuse_above_parent_cap(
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
        self.record_internal_notice_for_agent(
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
    pub fn person_raised_above_parent_cap(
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
    pub fn record_settings_change(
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
    pub fn instructions_author(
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
    /// When the displayed names before and after are identical (for example, two unnamed accounts
    /// or two accounts sharing a name), the line says only that the setting changed.
    pub fn announce_settings_change(
        &self,
        session_id: &str,
        agent_id: &str,
        changes: &[SettingChange],
        by: &SettingsOrigin,
        waiting_for_turn_end: bool,
        continuing: bool,
    ) {
        let Some(line) = format_settings_change_notice(
            changes,
            &self.settings_origin_name(by),
            waiting_for_turn_end,
            continuing,
        ) else {
            return;
        };
        self.post_settings_line(session_id, agent_id, line);
    }

    /// The pane line of a change that waits for the agent's background command to end: the
    /// provider process that runs it keeps the old settings until then, and names the command
    /// holding it (row 2882).
    pub fn announce_settings_change_after_command(
        &self,
        session_id: &str,
        agent_id: &str,
        changes: &[SettingChange],
        by: &SettingsOrigin,
        commands: &[crate::app::RunningBackgroundCall],
    ) {
        let Some(line) = format_settings_change_after_command_notice(
            changes,
            &self.settings_origin_name(by),
            commands,
        ) else {
            return;
        };
        self.post_settings_line(session_id, agent_id, line);
    }

    /// The pane line of changed instructions, so the person sees a change an agent made.
    pub fn announce_instructions_change(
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
        self.record_internal_notice_for_agent(
            session_id,
            None,
            Some(agent_id),
            self.attachment_store
                .list_session_attachment_ids(session_id),
            capitalize_first(line),
        );
    }

    /// Live background commands holding the agent's stale provider process: a change that
    /// needs a new process waits for them and names them in the pane notice (row 2882).
    fn running_background_commands_for_stale_run(
        &self,
        agent: &crate::agent::AgentInstance,
    ) -> Vec<crate::app::RunningBackgroundCall> {
        self.provider_store
            .get_run_for_agent(agent.session_id(), agent.id())
            .filter(|run| run_profile_is_stale_for_agent(run, agent))
            .and_then(|run| {
                self.running_background_calls_for_run(agent.session_id(), run.id())
                    .ok()
            })
            .unwrap_or_default()
    }

    /// Whether the process can be relaunched on the agent's profile now. The worker relaunches a
    /// leased Claude process from its own tracked copy of the account (row 577); an account it
    /// does not hold yet is copied there with the next prompt, so a change to it waits for the
    /// turn end.
    pub fn can_relaunch_with_held_credential(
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

    pub fn run_eligible_for_mid_turn_settings_swap(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        agent: &crate::agent::AgentInstance,
    ) -> bool {
        // Row 3419: a Claude account mode change (Standard <-> Interactive) never interrupts or
        // swaps a running turn mid-turn; it takes effect at the start of the next turn.
        if crate::provider::canonical_provider_family(run.provider()) == Some("claude") {
            let config = self.config_projection.snapshot();
            let authority_owner = crate::account_profile::provider_account_authority_owner_user_id(
                &config,
                agent.owner_user_id(),
            );
            let desired = self
                .provider_account_profiles
                .resolve_claude_launch_provider(
                    &authority_owner,
                    run.provider(),
                    run.account_profile(),
                );
            if desired != run.provider() {
                return false;
            }
        }
        run_eligible_for_mid_turn_settings_swap(
            run,
            agent,
            self.provider_store
                .adapter_resumes_conversation_in_new_process(run.adapter_key()),
            self.can_relaunch_with_held_credential(run, agent),
        )
    }
}

pub use chariox_kernel_base::boundary_helpers::{
    can_relaunch_run_with_held_credential, run_eligible_for_mid_turn_settings_swap,
    run_profile_is_stale_for_agent,
};

fn capitalize_first(line: String) -> String {
    let mut chars = line.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}

fn format_setting_change_part(change: &SettingChange, future: bool) -> String {
    let verb = if future { "changes" } else { "changed" };
    if change.has_same_label() {
        format!("{} {verb}", change.field)
    } else {
        format!("{} {verb} to {}", change.field, change.new)
    }
}

fn format_settings_change_notice(
    changes: &[SettingChange],
    who: &str,
    waiting_for_turn_end: bool,
    continuing: bool,
) -> Option<String> {
    if changes.is_empty() {
        return None;
    }
    let parts = changes
        .iter()
        .map(|change| format_setting_change_part(change, waiting_for_turn_end))
        .collect::<Vec<_>>();
    let mut line = parts.join(", ");
    line.push_str(&format!(" by {who}"));
    if waiting_for_turn_end {
        line.push_str(" when this turn ends");
    } else if continuing {
        line.push_str(", continuing");
    }
    line.push('.');
    Some(capitalize_first(line))
}

fn format_settings_change_after_command_notice(
    changes: &[SettingChange],
    who: &str,
    commands: &[crate::app::RunningBackgroundCall],
) -> Option<String> {
    if changes.is_empty() {
        return None;
    }
    let parts = changes
        .iter()
        .map(|change| format_setting_change_part(change, true))
        .collect::<Vec<_>>();
    let mut line = parts.join(", ");
    let command_suffix = match commands {
        [] => String::new(),
        [only] if !only.name.trim().is_empty() => format!(" ({})", only.name.trim()),
        [first, rest @ ..] if !first.name.trim().is_empty() => {
            format!(" ({} and {} more)", first.name.trim(), rest.len())
        }
        _ => String::new(),
    };
    line.push_str(&format!(
        " by {who} when its background command ends{command_suffix}."
    ));
    Some(capitalize_first(line))
}

/// Who asked for a change and why.
#[derive(Debug, Clone)]
pub struct SettingsContext {
    pub origin: SettingsOrigin,
    pub reason: Option<String>,
    pub at_turn_end: bool,
}

impl SettingsContext {
    pub fn person() -> Self {
        Self {
            origin: SettingsOrigin::Person,
            reason: None,
            at_turn_end: false,
        }
    }

    pub fn external_agent(reason: Option<String>) -> Self {
        Self {
            origin: SettingsOrigin::ExternalAgent,
            reason: reason
                .map(|reason| reason.trim().to_string())
                .filter(|reason| !reason.is_empty()),
            at_turn_end: false,
        }
    }

    pub fn agent(agent_id: &str, reason: Option<String>) -> Self {
        Self {
            origin: SettingsOrigin::Agent(agent_id.to_string()),
            reason: reason
                .map(|reason| reason.trim().to_string())
                .filter(|reason| !reason.is_empty()),
            at_turn_end: false,
        }
    }

    pub fn startup_default() -> Self {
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
    pub fn settle_settings_change(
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
        let waiting_commands =
            if !active_turn && !worker_applies && agent.remote_execution().is_none() {
                owned.running_background_commands_for_stale_run(agent)
            } else {
                Vec::new()
            };
        let waits_for_command = !waiting_commands.is_empty();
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
                    &waiting_commands,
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
        SettingChange::new(field, old, new)
    }

    fn view(provider: &str, account: &str, account_id: &str) -> AgentSettingsView {
        AgentSettingsView {
            provider: provider.into(),
            account: account.into(),
            account_id: format!("{provider}\0{account_id}"),
            model: "sonnet".into(),
            effort: "default".into(),
            service_tier: "standard".into(),
            mode: "build".into(),
            permission: "default".into(),
            directory: "/repo".into(),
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

    #[test]
    fn account_change_compares_raw_id_and_merges_a_b_a_by_id() {
        let a = view("claude", "Work", "acct-a");
        let b = view("claude", "Work", "acct-b");
        let c = view("claude", "Work", "acct-c");
        let personal = view("claude", "Personal", "acct-p");

        // A -> B with the same person-given label is a real change and survives merge.
        let ab = a.changes_to(&b);
        assert_eq!(ab.len(), 1);
        assert_eq!(ab[0].field, "account");
        assert!(ab[0].has_same_label());
        assert!(ab[0].is_effective());

        let pending = PendingSettingsNotices::default();
        pending.add("s", "a", ab.clone(), &SettingsOrigin::Person);
        let (held, _) = pending.take("s", "a").expect("A -> B stays pending");
        assert_eq!(held, ab);

        // A -> B -> A with the same label cancels out by raw id.
        pending.add("s", "a", a.changes_to(&b), &SettingsOrigin::Person);
        pending.add("s", "a", b.changes_to(&a), &SettingsOrigin::Person);
        let (reverted, _) = pending.take("s", "a").unwrap_or_default();
        assert!(reverted.is_empty(), "A -> B -> A must vanish");

        // A ("Work") -> Personal -> C ("Work") keeps the change because acct-a != acct-c.
        pending.add("s", "a", a.changes_to(&personal), &SettingsOrigin::Person);
        pending.add("s", "a", personal.changes_to(&c), &SettingsOrigin::Person);
        let (ac, _) = pending.take("s", "a").expect("A -> Personal -> C stays");
        assert_eq!(ac.len(), 1);
        assert_eq!(
            ac[0].ids,
            Some(("claude\0acct-a".to_string(), "claude\0acct-c".to_string()))
        );

        // Merging a held change and an incoming change whose id kinds differ counts as a change
        // even when their displayed labels are identical.
        let mut id_then_plain = a.changes_to(&b);
        merge_setting_changes(&mut id_then_plain, vec![change("account", "Work", "Work")]);
        assert_eq!(id_then_plain.len(), 1);
        assert_eq!(id_then_plain[0].field, "account");

        let mut plain_then_id = vec![change("account", "Work", "Work")];
        merge_setting_changes(
            &mut plain_then_id,
            vec![SettingChange::with_ids(
                "account",
                "Work",
                "Work",
                "claude\0acct-a",
                "claude\0acct-a",
            )],
        );
        assert_eq!(plain_then_id.len(), 1);
        assert_eq!(plain_then_id[0].field, "account");
    }

    #[test]
    fn same_label_account_notice_never_repeats_label_or_leaks_internal_id() {
        let a = view("claude", "Claude", "profile-111");
        let b = view("claude", "Claude", "profile-222");
        let changes = a.changes_to(&b);

        let now = format_settings_change_notice(&changes, "you", false, false).unwrap();
        assert_eq!(now, "Account changed by you.");
        let continuing = format_settings_change_notice(&changes, "you", false, true).unwrap();
        assert_eq!(continuing, "Account changed by you, continuing.");
        let turn_end = format_settings_change_notice(&changes, "you", true, false).unwrap();
        assert_eq!(turn_end, "Account changes by you when this turn ends.");
        let after_cmd = format_settings_change_after_command_notice(
            &changes,
            "you",
            &[crate::app::RunningBackgroundCall {
                id: "call-1".into(),
                name: "cargo test".into(),
                pid: None,
                is_process_backed: true,
            }],
        )
        .unwrap();
        assert_eq!(
            after_cmd,
            "Account changes by you when its background command ends (cargo test)."
        );
        for line in [&now, &continuing, &turn_end, &after_cmd] {
            assert!(!line.contains("profile-111") && !line.contains("profile-222"));
            assert!(!line.contains("Claude"));
        }

        // Distinct labels still name the target account.
        let named = a.changes_to(&view("claude", "Work", "profile-work"));
        assert_eq!(
            format_settings_change_notice(&named, "you", false, false).unwrap(),
            "Account changed to Work by you."
        );
    }
}
