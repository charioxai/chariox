//! What agents may do with an App, as the person sees and sets it. An agent may read it and make
//! it stricter; everything looser is the person's alone.
use super::KernelRuntimeState;
use crate::durable_state::app_agent_rules::{AgentRuleCommand, AgentRules, AgentSwitch};
use crate::durable_state::DurableKernelStateStore;
use crate::local::{
    AppAgentException, AppAgentGroup, AppAgentRuleChange, AppRequestErrorCode, LocalDaemonRequest,
    LocalDaemonResponse,
};
use crate::runtime::app_agent_decision::{AppFacts, Decision};
use chariox_app_package::v2::AgentActionGroup;

/// The groups of the active release with the switch each stands at.
pub fn agent_groups(groups: &[AgentActionGroup], rules: &AgentRules) -> Vec<AppAgentGroup> {
    groups
        .iter()
        .map(|group| AppAgentGroup {
            id: group.id.clone(),
            name: group.name.clone(),
            does: group.does,
            labels: group.labels.iter().copied().collect(),
            start: AgentSwitch::at_first(group),
            value: rules.switch(group),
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
    by_agent: bool,
    change: AppAgentRuleChange,
) -> Result<(), &'static str> {
    let command = match change {
        AppAgentRuleChange::EndException { exception_id } => {
            AgentRuleCommand::EndException { id: exception_id }
        }
        AppAgentRuleChange::Switch { group, value } => {
            let (groups, rules) = current_rules(store, owner, installation)?;
            let declared = groups
                .iter()
                .find(|declared| declared.id == group)
                .ok_or("NOT_FOUND")?;
            let now = rules.switch(declared);
            if by_agent && value < now {
                return Err("PERSON_ONLY");
            }
            // A switch set to Allow is the person's word; an agent cannot say it for them.
            if by_agent && value == now {
                return Ok(());
            }
            if by_agent {
                AgentRuleCommand::Tighten { group, value }
            } else {
                AgentRuleCommand::SetSwitch { group, value }
            }
        }
    };
    store.app_agent_rule_command(owner, installation, command)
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
        by_agent: bool,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        let change = match request {
            LocalDaemonRequest::SetAppAgentRule(request) => Some(request.change),
            LocalDaemonRequest::ListAppAgentRules(_) => None,
            _ => return Err(AppRequestErrorCode::InvalidRequest),
        };
        // The phone's texts are the machine owner's, whichever name they had before signing in.
        let owner = match installation == super::agent_texts::AGENT_TEXTS_ID {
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
        let (groups, rules) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if let Some(change) = change {
                change_rules(&store, &owner, &app, by_agent, change)?;
            }
            current_rules(&store, &owner, &app)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(|code| match code {
            "NOT_FOUND" => AppRequestErrorCode::NotFound,
            "LIMIT_EXCEEDED" => AppRequestErrorCode::LimitExceeded,
            "PERSON_ONLY" => AppRequestErrorCode::PersonOnly,
            _ => AppRequestErrorCode::StorageUnavailable,
        })?;
        if changes_a_list {
            // An action that is off leaves the agents' lists, one that is on again comes back.
            super::notify_mcp_catalog_changed();
            self.refresh_leased_app_lists(&person, &installation);
        }
        Ok(LocalDaemonResponse::AppAgentRules {
            installation_id: installation,
            groups: agent_groups(&groups, &rules),
            exceptions: rules
                .exceptions
                .into_iter()
                .map(|exception| AppAgentException {
                    exception_id: exception.id,
                    group: exception.group,
                    agent_name: self
                        .owned
                        .agent_store
                        .get_agent(&exception.agent_id)
                        .map(|_| self.app_prompt_agent_label(&exception.agent_id))
                        .unwrap_or_default(),
                    agent_id: exception.agent_id,
                    scope: exception.scope,
                    created_at_ms: exception.created_at_ms,
                    uses: exception.uses,
                    last_used_ms: exception.last_used_ms,
                })
                .collect(),
        })
    }
}
