// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! What agents may do with an App, as the person sees and sets it. An agent that acts for the owner
//! sets it too, except that what costs money runs without asking. Any other agent may read it and
//! make it stricter.
use super::KernelRuntimeState;
use crate::durable_state::app_agent_rules::{
    AgentException, AgentRuleCommand, AgentRules, AgentSwitch,
};
use crate::durable_state::DurableKernelStateStore;
use crate::local::{
    AppAgentException, AppAgentGroup, AppAgentRuleChange, AppRequestErrorCode, LocalDaemonRequest,
    LocalDaemonResponse,
};
use crate::runtime::app_agent_decision::{AppFacts, Decision};
use chariox_app_package::v2::{ActionLabel, AgentActionGroup};
use std::collections::{BTreeMap, BTreeSet};

/// Who changes a switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleSetter {
    Person,
    /// `acts_in_the_owners_place`.
    AgentForTheOwner,
    AnotherAgent,
    /// A caller without the owner's consent may neither read nor change owner App rules.
    Guest,
}

impl RuleSetter {
    fn may_set(self, group: &AgentActionGroup, now: AgentSwitch, value: AgentSwitch) -> bool {
        match self {
            Self::Person => true,
            // A payment without the person's word would be the agent's own.
            Self::AgentForTheOwner => {
                value != AgentSwitch::Allow
                    || value == now
                    || !group.labels.contains(&ActionLabel::Spends)
            }
            Self::AnotherAgent => value >= now,
            Self::Guest => false,
        }
    }
}

/// The groups of the active release with the switch each stands at.
pub fn agent_groups(groups: &[AgentActionGroup], rules: &AgentRules) -> Vec<AppAgentGroup> {
    groups
        .iter()
        .map(|group| {
            let mut start = AgentSwitch::at_first(group);
            if rules.no_ask && start == AgentSwitch::Ask {
                start = AgentSwitch::Off;
            }
            AppAgentGroup {
                id: group.id.clone(),
                name: group.name.clone(),
                does: group.does,
                labels: group.labels.iter().copied().collect(),
                start,
                value: rules.switch(group),
            }
        })
        .collect()
}

/// The person's rules for the active release, and that release's groups.
pub fn current_rules(
    store: &DurableKernelStateStore,
    owner: &str,
    installation: &str,
) -> Result<(Vec<AgentActionGroup>, AgentRules), &'static str> {
    let groups = if installation == super::agent_texts::AGENT_TEXTS_ID {
        super::agent_texts::groups()
    } else {
        store
            .active_app_event_catalog(owner, installation)
            .map_err(|_| "NOT_FOUND")?
            .app_catalog()
            .agent_actions()
            .to_vec()
    };
    let rules = store.app_agent_rules(owner, installation, &groups)?;
    Ok((groups, rules))
}

fn change_rules(
    store: &DurableKernelStateStore,
    owner: &str,
    installation: &str,
    setter: RuleSetter,
    change: AppAgentRuleChange,
) -> Result<(), &'static str> {
    if setter == RuleSetter::Guest {
        return Err("PERSON_ONLY");
    }
    match change {
        AppAgentRuleChange::EndException { exception_id } => store.app_agent_rule_command(
            owner,
            installation,
            AgentRuleCommand::EndException { id: exception_id },
        ),
        AppAgentRuleChange::Switch { group, value } => {
            let (groups, rules) = current_rules(store, owner, installation)?;
            if rules.no_ask && value == AgentSwitch::Ask {
                return Err("INVALID_REQUEST");
            }
            let targets: Vec<&AgentActionGroup> = if rules.no_ask && group == "*" {
                if groups.is_empty() {
                    return Err("NOT_FOUND");
                }
                groups.iter().collect()
            } else {
                let declared = groups
                    .iter()
                    .find(|declared| declared.id == group)
                    .ok_or("NOT_FOUND")?;
                vec![declared]
            };
            // All of them are looked at first: a refusal changes none.
            if !targets
                .iter()
                .all(|group| setter.may_set(group, rules.switch(group), value))
            {
                return Err("PERSON_ONLY");
            }
            for declared in targets {
                // An agent that changes nothing writes nothing: the person may set it differently
                // just now, and a payment set to Allow would overwrite that.
                if setter != RuleSetter::Person && value == rules.switch(declared) {
                    continue;
                }
                let group = declared.id.clone();
                let command = match setter {
                    RuleSetter::AnotherAgent => AgentRuleCommand::Tighten { group, value },
                    RuleSetter::AgentForTheOwner
                        if value == AgentSwitch::Ask
                            && declared.labels.contains(&ActionLabel::Spends) =>
                    {
                        AgentRuleCommand::AskAboutSpending { group }
                    }
                    RuleSetter::Person | RuleSetter::AgentForTheOwner => {
                        AgentRuleCommand::SetSwitch { group, value }
                    }
                    RuleSetter::Guest => return Err("PERSON_ONLY"),
                };
                store.app_agent_rule_command(owner, installation, command)?;
            }
            Ok(())
        }
    }
}

/// What the agent is told instead of an action the person turned off. It names no other way,
/// and says that looking for one is not wanted.
pub fn turned_off_text(group: &str) -> String {
    format!("Turned off by the person: {group}. Nothing was done. Tell them if it is needed; do not look for another way.")
}

impl KernelRuntimeState {
    /// The person's switch for one action of an App, with its group's name, for a way to the
    /// same thing that does not go through the App. Allow where the App is not installed.
    pub async fn agent_switch_of_app(
        &self,
        owner: &str,
        app_id: &'static str,
        agent_id: &str,
        action: &'static str,
    ) -> Result<(AgentSwitch, String), crate::error::DaemonError> {
        let store = self.owned.durable_state_store.clone();
        let (owner, agent_id) = (owner.to_owned(), agent_id.to_owned());
        tokio::task::spawn_blocking(move || {
            let mut strictest = (AgentSwitch::Allow, String::new());
            for installation in store.active_app_installations_of(&owner, app_id)? {
                let catalog = store
                    .active_app_event_catalog(&owner, &installation)
                    .map_err(|_| "NOT_FOUND")?;
                let facts = AppFacts::of(catalog.app_catalog());
                let rules = store.app_agent_rules(&owner, &installation, &facts.groups)?;
                let input = serde_json::Value::Null;
                let found = match facts.decide(&rules, &agent_id, action, &input) {
                    Decision::Run(_) => continue,
                    Decision::Ask(group) => (AgentSwitch::Ask, group.name.clone()),
                    Decision::Off(group) => (AgentSwitch::Off, group.name.clone()),
                };
                if found.0 > strictest.0 {
                    strictest = found;
                }
            }
            Ok::<_, &'static str>(strictest)
        })
        .await
        .unwrap_or(Err("STORAGE_UNAVAILABLE"))
        .map_err(|_| crate::error::DaemonError::LocalTransport {
            operation: "app.agent_rules",
            message: "What the person allows could not be read; retry".into(),
        })
    }

    /// Enforces the person's `Off` switches on kernel-level App account and sign-in control
    /// requests sent by an agent (local Room agent, Assistant, external agent, `/sudo`, or
    /// forwarded from another machine). Never adds cards or warnings when switches are Allow/Ask.
    pub async fn enforce_app_control_agent_rules(
        &self,
        command: &crate::runtime::command::KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Result<(), crate::error::DaemonError> {
        if !super::device_runtime::is_agent_caller(command) {
            return Ok(());
        }
        let Ok(owner) = crate::runtime::app_control::owner(command) else {
            return Ok(());
        };
        let (installation, security) = match request {
            LocalDaemonRequest::StartAppOAuth(req) => (req.installation_id.clone(), true),
            LocalDaemonRequest::GrantAppAccount(req) => (req.installation_id.clone(), true),
            LocalDaemonRequest::RevokeAppAccount(req) => (req.installation_id.clone(), true),
            LocalDaemonRequest::ListAppAccounts(req) => (req.installation_id.clone(), false),
            LocalDaemonRequest::GetAppOAuthStatus(req) => {
                let Some(snap) = self
                    .app_control()
                    .oauth_flows()
                    .get_flow(&owner, &req.flow_id)
                else {
                    return Ok(());
                };
                (snap.installation_id, false)
            }
            LocalDaemonRequest::CancelAppOAuth(req) => {
                let Some(snap) = self
                    .app_control()
                    .oauth_flows()
                    .get_flow(&owner, &req.flow_id)
                else {
                    return Ok(());
                };
                (snap.installation_id, true)
            }
            _ => return Ok(()),
        };
        let store = self.owned.durable_state_store.clone();
        let turned_off = tokio::task::spawn_blocking(move || {
            let catalog = match store.active_app_event_catalog(&owner, &installation) {
                Ok(catalog) => catalog,
                Err(crate::durable_state::app_active_release::ActiveReleaseError::NotActive) => {
                    return Ok(None);
                }
                Err(_) => return Err("STORAGE_UNAVAILABLE"),
            };
            let facts = AppFacts::of(catalog.app_catalog());
            let rules = store.app_agent_rules(&owner, &installation, &facts.groups)?;
            let blocked = if security {
                facts.security_turned_off(&rules)
            } else {
                facts.overview_turned_off(&rules)
            };
            Ok::<_, &'static str>(blocked.map(|group| group.name.clone()))
        })
        .await
        .unwrap_or(Err("STORAGE_UNAVAILABLE"))
        .map_err(|_| crate::error::DaemonError::LocalTransport {
            operation: "app.agent_rules",
            message: "What the person allows could not be read; retry".into(),
        })?;
        if let Some(group) = turned_off {
            return Err(super::device_runtime::refusal(
                "TURNED_OFF",
                turned_off_text(&group),
            ));
        }
        Ok(())
    }

    pub async fn app_agent_rule_request(
        &self,
        owner: String,
        installation: String,
        setter: RuleSetter,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        if setter == RuleSetter::Guest {
            return Err(AppRequestErrorCode::PersonOnly);
        }
        let change = match request {
            LocalDaemonRequest::SetAppAgentRule(request) => Some(request.change),
            LocalDaemonRequest::ListAppAgentRules(_) => None,
            _ => return Err(AppRequestErrorCode::InvalidRequest),
        };
        let is_camera_alias = installation == crate::durable_state::app_agent_rules::CAMERA_APP_ID;
        // The phone's texts and Camera access belong to the machine owner, whichever name they had before signing in.
        let owner = match installation == super::agent_texts::AGENT_TEXTS_ID || is_camera_alias {
            true if !self.is_gateway_owner(&owner) => {
                return Err(AppRequestErrorCode::Unauthorized)
            }
            true => self.kernel_owner_user_id(),
            false => owner,
        };
        let changes_a_list = change.is_some();
        let store = self.owned.durable_state_store.clone();
        let permit = self.app_control().try_admit()?;
        let app = installation.clone();
        let person = owner.clone();
        let (target_ids, groups, rules) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let targets = if is_camera_alias {
                let ids = store.active_app_installations_of(
                    &owner,
                    crate::durable_state::app_agent_rules::CAMERA_APP_ID,
                )?;
                if ids.is_empty() {
                    return Err("NOT_FOUND");
                }
                ids
            } else {
                vec![app]
            };
            if let Some(change) = change {
                for target in &targets {
                    change_rules(&store, &owner, target, setter, change.clone())?;
                }
            }
            let (groups, rules) = current_rules(&store, &owner, &targets[0])?;
            Ok::<_, &'static str>((targets, groups, rules))
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(|code| match code {
            "NOT_FOUND" => AppRequestErrorCode::NotFound,
            "LIMIT_EXCEEDED" => AppRequestErrorCode::LimitExceeded,
            "PERSON_ONLY" => AppRequestErrorCode::PersonOnly,
            "INVALID_REQUEST" => AppRequestErrorCode::InvalidRequest,
            _ => AppRequestErrorCode::StorageUnavailable,
        })?;
        if changes_a_list {
            // An action that is off leaves the agents' lists, one that is on again comes back.
            super::notify_mcp_catalog_changed();
            for target in &target_ids {
                self.refresh_leased_app_lists(&person, target);
            }
        }
        let wire_groups = agent_groups(&groups, &rules);
        let mut resolved: Vec<(AgentException, String)> = rules
            .exceptions
            .into_iter()
            .map(|exception| {
                let name = self.exception_agent_name(&exception);
                (exception, name)
            })
            .collect();
        let mut ids_by_name: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (exception, name) in &resolved {
            if !name.is_empty() {
                ids_by_name
                    .entry(name.clone())
                    .or_default()
                    .insert(exception.agent_id.clone());
            }
        }
        let exceptions = resolved
            .drain(..)
            .map(|(exception, mut agent_name)| {
                if !agent_name.is_empty()
                    && ids_by_name
                        .get(&agent_name)
                        .is_some_and(|ids| ids.len() > 1)
                {
                    if let Some(suffix) = remote_exception_suffix(&exception.agent_id) {
                        agent_name = format!("{agent_name} ({suffix})");
                    }
                }
                AppAgentException {
                    exception_id: exception.id,
                    group: exception.group,
                    agent_name,
                    agent_id: exception.agent_id,
                    scope: exception.scope,
                    created_at_ms: exception.created_at_ms,
                    uses: exception.uses,
                    last_used_ms: exception.last_used_ms,
                }
            })
            .collect();
        Ok(LocalDaemonResponse::AppAgentRules {
            installation_id: target_ids[0].clone(),
            groups: wire_groups,
            exceptions,
        })
    }

    fn exception_agent_name(&self, exception: &AgentException) -> String {
        if let Some(label) = exception
            .agent_label
            .as_deref()
            .map(str::trim)
            .filter(|label| !label.is_empty())
        {
            return label.to_owned();
        }
        if self
            .owned
            .agent_store
            .get_agent(&exception.agent_id)
            .is_ok()
        {
            return self.app_prompt_agent_label(&exception.agent_id);
        }
        self.remote_exception_fallback_name(&exception.agent_id)
            .unwrap_or_default()
    }

    fn remote_exception_fallback_name(&self, agent_id: &str) -> Option<String> {
        if let Some(rest) = agent_id.strip_prefix("assistant@") {
            return Some(match rest.split_once(':') {
                Some((machine, _)) => format!("Assistant on {machine}"),
                None => format!("Assistant on {rest} (older)"),
            });
        }
        if let Some(rest) = agent_id.strip_prefix("agent@") {
            let machine = rest.split_once(':').map_or(rest, |(machine, _)| machine);
            return Some(format!("Agent on {machine}"));
        }
        if let Some(rest) = agent_id.strip_prefix("outside@") {
            return Some(match rest.split_once(':') {
                Some((machine, _)) => format!("External agent on {machine}"),
                None => match self.access_grant_summary(rest) {
                    Some(grant) => crate::runtime::kernel_access::requester::harness_name(
                        grant.holder_harness.as_deref(),
                    )
                    .map_or_else(
                        || crate::runtime::kernel_gateway::harness_name(&grant),
                        str::to_owned,
                    ),
                    None => format!("External agent ({rest})"),
                },
            });
        }
        None
    }
}

fn remote_exception_suffix(agent_id: &str) -> Option<&str> {
    if let Some(rest) = agent_id
        .strip_prefix("assistant@")
        .or_else(|| agent_id.strip_prefix("agent@"))
    {
        return rest
            .split_once(':')
            .map(|(_, suffix)| suffix)
            .filter(|suffix| !suffix.is_empty());
    }
    if let Some(rest) = agent_id.strip_prefix("outside@") {
        let suffix = rest.split_once(':').map_or(rest, |(_, suffix)| suffix);
        return (!suffix.is_empty()).then_some(suffix);
    }
    None
}
