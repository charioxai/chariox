// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! One current App tool projection for ordinary, Meta and remote/native agents.
//! The same installation binding is intersected with actual activated owners;
//! the metadata grants no authority to a later invocation.

use super::AppControlService;
use crate::{
    agent::AgentInstance,
    durable_state::app_agent_rules::AgentSwitch,
    durable_state::app_tools::AppToolsError,
    extension::{
        ExtensionAuthority, ExtensionDefinitionOrigin, ExtensionExecutionLocation, ExtensionKind,
        RemoteExtensionTool,
    },
    runtime::app_agent_decision::{AppFacts, Decision},
};
use chariox_app_runtime::app_catalog::CatalogError;
use std::{collections::BTreeSet, io};

const MAX_TOOLS: usize = 1024;
const MAX_ENCODED_BYTES: usize = 8 * 1024 * 1024;

/// What the person turned off in one App: the groups by name, and the listed names of their
/// functions.
struct TurnedOff {
    groups: Vec<String>,
    tools: BTreeSet<String>,
}

/// Plain-language note for an App or action group switched off by the person, used by
/// `chariox.tools.find` and `chariox.list_extensions` so an assistant tells the person what is
/// off and where in `Settings > Apps` to turn it on instead of claiming it has no access.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchedOffAppNote {
    pub installation_id: String,
    pub app_name: String,
    pub group_name: Option<String>,
    pub tool_names: BTreeSet<String>,
    pub message: String,
}

/// An installed active App visible in the agent's Room that the agent does not yet have
/// access to, returned as a discovery hint by `chariox.tools.find` so the agent can call
/// `chariox.request_extension` without guessing or falling back to a screen open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableAppHint {
    pub installation_id: String,
    pub app_id: String,
    pub app_name: String,
    /// `(canonical_tool_name, local_tool_name, description)` declared by the App.
    pub tools: Vec<(String, String, String)>,
    /// Plain-language group and UI action names/descriptions declared by the App.
    pub action_descriptions: Vec<String>,
}

impl AppControlService {
    /// One single installation set for an agent: its explicit `ExtensionKind::App` grants, plus
    /// (only when `include_installed` is true for an eligible local Assistant) the person's active
    /// installed Apps visible on this machine (excluding workflow deployment copies).
    pub fn accessible_installations(
        &self,
        agent: &AgentInstance,
        include_installed: bool,
    ) -> Result<BTreeSet<String>, AppToolsError> {
        let mut apps = Self::explicit_app_grants(agent);
        if !include_installed {
            return Ok(apps);
        }
        let owner = agent.owner_user_id();
        let mut cursor: Option<String> = None;
        for _ in 0..8 {
            let page = self
                .store
                .list_app_installations_without_copies(owner, cursor.as_deref(), 100)
                .map_err(installed_list_error)?;
            for installation in page.installations {
                if installation.active.is_some()
                    && installation.visible_in_room(Some(agent.session_id()))
                {
                    apps.insert(installation.installation_id);
                }
            }
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        Ok(apps)
    }

    /// Whether `installation` is an active, Room-visible App of `owner` that is not a workflow
    /// deployment copy, so an eligible local Assistant may use it without an explicit grant.
    pub fn assistant_can_use_installation(
        &self,
        owner: &str,
        session_id: &str,
        installation: &str,
    ) -> Result<bool, AppToolsError> {
        let Some(record) = self
            .store
            .get_app_installation_without_copies(owner, installation)
            .map_err(installed_list_error)?
        else {
            return Ok(false);
        };
        Ok(record.active.is_some() && record.visible_in_room(Some(session_id)))
    }

    fn explicit_app_grants(agent: &AgentInstance) -> BTreeSet<String> {
        agent
            .extension_grants()
            .iter()
            .filter(|grant| grant.kind == ExtensionKind::App)
            .map(|grant| grant.name.clone())
            .collect()
    }

    fn accessible_installations_or_grants(
        &self,
        agent: &AgentInstance,
        include_installed: bool,
    ) -> BTreeSet<String> {
        match self.accessible_installations(agent, include_installed) {
            Ok(apps) => apps,
            Err(error) => {
                tracing::warn!(%error, "could not read installed Apps list");
                Self::explicit_app_grants(agent)
            }
        }
    }

    /// `agent` and the occupied runtime namespace come from the existing kernel
    /// stores, never App request data. All callers share this projection instead
    /// of creating an MCP server or a second remote installation registry.
    /// A listing (a leased agent's manifest, the synchronous tool listing):
    /// see `note_listing`.
    pub fn app_extension_tools_for_agent(
        &self,
        agent: &AgentInstance,
        occupied: &BTreeSet<String>,
    ) -> Result<Vec<RemoteExtensionTool>, AppToolsError> {
        self.app_extension_tools_for_agent_with_installed(agent, occupied, false)
    }

    pub fn app_extension_tools_for_agent_with_installed(
        &self,
        agent: &AgentInstance,
        occupied: &BTreeSet<String>,
        include_installed: bool,
    ) -> Result<Vec<RemoteExtensionTool>, AppToolsError> {
        if !include_installed
            && !agent
                .extension_grants()
                .iter()
                .any(|grant| grant.kind == ExtensionKind::App)
        {
            return Ok(Vec::new());
        }
        // Seeding reads releases, so it runs under an App admission slot.
        let Ok(permit) = self.try_admit() else {
            // Saturated: an agent whose Apps neither run nor are dormant gets
            // no App tools now, as before seeding; a running App's tools must
            // not silently disappear.
            if self.has_active_apps_for_agent_with_installed(agent, include_installed) {
                return Err(crate::runtime::app_worker::AppWorkerError::Busy.into());
            }
            self.note_listing(agent, &BTreeSet::new());
            return Ok(Vec::new());
        };
        self.app_extension_listing_admitted_with_installed(
            agent,
            occupied,
            &permit,
            include_installed,
        )
    }

    /// The tools an agent's provider lists, under the caller's App admission
    /// permit (see `app_extension_tools_for_agent_admitted`); it records which
    /// bound Apps the listing left out (`note_listing`).
    pub fn app_extension_listing_admitted(
        &self,
        agent: &AgentInstance,
        occupied: &BTreeSet<String>,
        permit: &tokio::sync::OwnedSemaphorePermit,
    ) -> Result<Vec<RemoteExtensionTool>, AppToolsError> {
        self.app_extension_listing_admitted_with_installed(agent, occupied, permit, false)
    }

    pub fn app_extension_listing_admitted_with_installed(
        &self,
        agent: &AgentInstance,
        occupied: &BTreeSet<String>,
        _permit: &tokio::sync::OwnedSemaphorePermit,
        include_installed: bool,
    ) -> Result<Vec<RemoteExtensionTool>, AppToolsError> {
        let apps = self.accessible_installations(agent, include_installed)?;
        let (mut tools, listed) = self.project_for_agent(agent, &apps, occupied)?;
        self.note_listing(agent, &listed);
        let off = self.turned_off(agent, &listed);
        tools.retain(|tool| !off.iter().any(|app| app.tools.contains(&tool.tool_name)));
        Ok(tools)
    }

    /// What the person turned off in these Apps. A listing without it stays a listing: the
    /// call itself is decided again, with an answer that says so (`view_agent::gate`).
    fn turned_off(&self, agent: &AgentInstance, apps: &BTreeSet<String>) -> Vec<TurnedOff> {
        apps.iter()
            .filter_map(|installation| {
                let catalog = self
                    .store
                    .active_app_event_catalog(agent.owner_user_id(), installation)
                    .ok()?;
                let facts = AppFacts::of(catalog.app_catalog());
                let rules = self
                    .store
                    .app_agent_rules(agent.owner_user_id(), installation, &facts.groups)
                    .ok()?;
                let is_off = |name: &str| {
                    matches!(
                        facts.decide(&rules, agent.id(), name, &serde_json::Value::Null),
                        Decision::Off(_)
                    )
                };
                let groups = facts
                    .groups
                    .iter()
                    .filter(|group| rules.switch(group) == AgentSwitch::Off)
                    .map(|group| format!("{}: {}", facts.app_name, group.name))
                    .collect::<Vec<_>>();
                (!groups.is_empty()).then(|| TurnedOff {
                    tools: catalog
                        .app_catalog()
                        .tools()
                        .filter(|tool| is_off(&tool.local_name))
                        .map(|tool| tool.name.clone())
                        .collect(),
                    groups,
                })
            })
            .collect()
    }

    /// The groups the person turned off in the agent's Apps, as `App: group`.
    pub fn turned_off_for(&self, agent: &AgentInstance) -> Vec<String> {
        self.turned_off_for_agent(agent, false)
    }

    pub fn turned_off_for_agent(
        &self,
        agent: &AgentInstance,
        include_installed: bool,
    ) -> Vec<String> {
        let apps = self.accessible_installations_or_grants(agent, include_installed);
        self.turned_off(agent, &apps)
            .into_iter()
            .flat_map(|app| app.groups)
            .collect()
    }

    /// Installed active Apps visible in `agent`'s Room that `agent` does not yet have access to.
    /// Excludes workflow deployment copies and Apps turned off by the person.
    pub fn available_ungranted_apps(
        &self,
        agent: &AgentInstance,
        include_installed: bool,
    ) -> Vec<AvailableAppHint> {
        use crate::durable_state::app_worker_lifecycle::StartGate;
        let owner = agent.owner_user_id();
        let accessible = self.accessible_installations_or_grants(agent, include_installed);
        let mut hints = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..8 {
            let Ok(page) =
                self.store
                    .list_app_installations_without_copies(owner, cursor.as_deref(), 100)
            else {
                break;
            };
            for installation in page.installations {
                let visible = installation.visible_in_room(Some(agent.session_id()));
                let id = installation.installation_id;
                if installation.active.is_none()
                    || !visible
                    || accessible.contains(&id)
                    || !matches!(
                        self.store.app_worker_start_gate(owner, &id),
                        Ok(StartGate::Allowed)
                    )
                {
                    continue;
                }
                let catalog = self.store.active_app_event_catalog(owner, &id).ok();
                let app_name = catalog
                    .as_ref()
                    .map(|c| c.app_catalog().app_name().to_owned())
                    .unwrap_or_else(|| installation.app_id.clone());
                let tools = catalog
                    .as_ref()
                    .map(|c| {
                        let confirmation_views: BTreeSet<&str> = c
                            .app_catalog()
                            .ui_actions()
                            .iter()
                            .filter_map(|action| action.confirmation_view.as_deref())
                            .collect();
                        c.app_catalog()
                            .tools()
                            .filter(|tool| {
                                !confirmation_views.contains(tool.local_name.as_str())
                                    && tool
                                        .action
                                        .as_ref()
                                        .and_then(|action| action.critical_validation.as_ref())
                                        .is_none()
                            })
                            .map(|tool| {
                                (
                                    tool.name.clone(),
                                    tool.local_name.clone(),
                                    tool.description.clone(),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let mut action_descriptions = Vec::new();
                if let Some(c) = catalog.as_ref() {
                    for group in c.app_catalog().agent_actions() {
                        if !group.name.trim().is_empty() {
                            action_descriptions.push(group.name.clone());
                        }
                    }
                    for action in c.app_catalog().ui_actions() {
                        if !action.name.trim().is_empty() {
                            action_descriptions.push(action.name.clone());
                        }
                        if !action.description.trim().is_empty() {
                            action_descriptions.push(action.description.clone());
                        }
                    }
                }
                hints.push(AvailableAppHint {
                    installation_id: id,
                    app_id: installation.app_id,
                    app_name,
                    tools,
                    action_descriptions,
                });
            }
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        hints
    }

    /// Plain-language notes for Apps the person stopped (`UserStopped`) or action groups the
    /// person turned off (`AgentSwitch::Off`), naming where in `Settings > Apps` to turn them on.
    pub fn switched_off_notes(
        &self,
        agent: &AgentInstance,
        include_installed: bool,
    ) -> Vec<SwitchedOffAppNote> {
        use crate::durable_state::app_worker_lifecycle::StartGate;
        let owner = agent.owner_user_id();
        let apps = self.accessible_installations_or_grants(agent, include_installed);
        let mut notes = Vec::new();
        for installation in &apps {
            let catalog = self
                .store
                .active_app_event_catalog(owner, installation)
                .ok();
            let app_name = catalog
                .as_ref()
                .map(|c| AppFacts::of(c.app_catalog()).app_name)
                .unwrap_or_else(|| installation.clone());
            if matches!(
                self.store.app_worker_start_gate(owner, installation),
                Ok(StartGate::UserStopped)
            ) {
                let tool_names = catalog
                    .as_ref()
                    .map(|c| {
                        c.app_catalog()
                            .tools()
                            .map(|tool| tool.name.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                notes.push(SwitchedOffAppNote {
                    installation_id: installation.clone(),
                    app_name: app_name.clone(),
                    group_name: None,
                    tool_names,
                    message: format!(
                        "{app_name} is turned off by the person. They can turn it on in Settings > Apps."
                    ),
                });
                continue;
            }
            let Some(catalog) = catalog else {
                continue;
            };
            let facts = AppFacts::of(catalog.app_catalog());
            let Ok(rules) = self
                .store
                .app_agent_rules(owner, installation, &facts.groups)
            else {
                continue;
            };
            for group in facts
                .groups
                .iter()
                .filter(|group| rules.switch(group) == AgentSwitch::Off)
            {
                let tool_names = catalog
                    .app_catalog()
                    .tools()
                    .filter(|tool| {
                        matches!(
                            facts.decide(
                                &rules,
                                agent.id(),
                                &tool.local_name,
                                &serde_json::Value::Null
                            ),
                            Decision::Off(found) if found.name == group.name
                        )
                    })
                    .map(|tool| tool.name.clone())
                    .collect();
                notes.push(SwitchedOffAppNote {
                    installation_id: installation.clone(),
                    app_name: facts.app_name.clone(),
                    group_name: Some(group.name.clone()),
                    tool_names,
                    message: format!(
                        "{}: {} is turned off by the person. They can turn it on in Settings > Apps > {}.",
                        facts.app_name, group.name, facts.app_name
                    ),
                });
            }
        }
        notes
    }

    /// Caller obtained this AppControl service's shared permit before entering
    /// its bounded blocking task. This avoids a second semaphore acquisition.
    /// A dispatch resolving a tool: nothing is listed, so nothing is recorded.
    pub fn app_extension_tools_for_agent_admitted(
        &self,
        agent: &AgentInstance,
        occupied: &BTreeSet<String>,
        permit: &tokio::sync::OwnedSemaphorePermit,
    ) -> Result<Vec<RemoteExtensionTool>, AppToolsError> {
        self.app_extension_tools_for_agent_admitted_with_installed(agent, occupied, permit, false)
    }

    pub fn app_extension_tools_for_agent_admitted_with_installed(
        &self,
        agent: &AgentInstance,
        occupied: &BTreeSet<String>,
        _permit: &tokio::sync::OwnedSemaphorePermit,
        include_installed: bool,
    ) -> Result<Vec<RemoteExtensionTool>, AppToolsError> {
        let apps = self.accessible_installations(agent, include_installed)?;
        Ok(self.project_for_agent(agent, &apps, occupied)?.0)
    }

    /// The agent's App tools and the installations they come from. The caller
    /// holds an App admission slot.
    fn project_for_agent(
        &self,
        agent: &AgentInstance,
        apps: &BTreeSet<String>,
        occupied: &BTreeSet<String>,
    ) -> Result<(Vec<RemoteExtensionTool>, BTreeSet<String>), AppToolsError> {
        if apps.is_empty() {
            return Ok(Default::default());
        }
        self.seed_dormant_for_apps(agent.owner_user_id(), apps);
        let leases = self.bound_app_leases(agent.owner_user_id(), apps);
        let dormant = self.bound_dormant_catalogs(agent.owner_user_id(), apps);
        let catalogs = leases
            .iter()
            .map(|lease| lease.catalog().clone())
            .chain(dormant.iter().cloned())
            .collect::<Vec<_>>();
        if catalogs.is_empty() {
            return Ok(Default::default());
        }
        let current = self
            .store
            .current_app_catalogs(agent.owner_user_id(), &catalogs)?;
        self.project_app_tools(current, leases, &dormant, occupied)
    }

    /// A listing showed the agent the bound Apps in `listed`: the others are
    /// remembered, so the agent's catalog is refreshed once one starts; a
    /// listed App needs no refresh. Only explicit `ExtensionKind::App` grants
    /// participate; local Assistants discover installed Apps live via
    /// `chariox.tools.find` without provider restarts.
    pub fn note_listing(&self, agent: &AgentInstance, listed: &BTreeSet<String>) {
        for grant in agent.extension_grants() {
            if grant.kind != ExtensionKind::App {
                continue;
            }
            if listed.contains(&grant.name) {
                self.workers
                    .forget_unlisted(agent.owner_user_id(), &grant.name, agent.id());
            } else {
                self.workers
                    .note_unlisted(agent.owner_user_id(), &grant.name, agent.id());
            }
        }
    }

    /// A revoked binding needs no refresh when its App starts.
    pub fn forget_unlisted_binding(&self, agent: &AgentInstance, installation: &str) {
        self.workers
            .forget_unlisted(agent.owner_user_id(), installation, agent.id());
    }

    /// A binding saved while its App neither runs nor is dormant lists no
    /// tools yet: the agent's catalog is refreshed once the App starts.
    pub fn note_unlisted_binding(&self, agent: &AgentInstance, installation: &str) {
        let owner = agent.owner_user_id();
        if self.active_app_lease(owner, installation).is_none()
            && !self.is_app_dormant(owner, installation)
        {
            self.workers.note_unlisted(owner, installation, agent.id());
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn app_unlisted(&self, owner: &str, installation: &str, agent: &str) -> bool {
        self.workers.is_unlisted(owner, installation, agent)
    }

    /// Agents due a catalog refresh because an App their listing left out
    /// has started since.
    pub fn take_started_app_refreshes(&self) -> Vec<String> {
        self.workers.take_due()
    }

    /// Notified when an App starts that an agent's listing left out.
    pub fn started_app_refreshes_signal(&self) -> std::sync::Arc<tokio::sync::Notify> {
        self.workers.due_signal()
    }

    /// A bound App that neither runs nor is dormant, but may start on demand,
    /// gets a dormant catalog from its verified active release: its tools are
    /// listed before the first call starts it, also after a kernel restart. A
    /// user stop, a failed generation or a revoked publisher keeps it unlisted.
    /// The caller holds an App admission slot.
    pub fn seed_bound_dormant(&self, agent: &AgentInstance) {
        let apps = Self::explicit_app_grants(agent);
        self.seed_dormant_for_apps(agent.owner_user_id(), &apps);
    }

    fn seed_dormant_for_apps(&self, owner: &str, apps: &BTreeSet<String>) {
        for installation in apps {
            self.seed_dormant(owner, installation);
        }
    }

    /// One installation of `seed_bound_dormant`. The dormant catalog is the
    /// owner's; only agents bound to the installation list it. The caller
    /// holds an App admission slot.
    pub fn seed_dormant(&self, owner: &str, installation: &str) {
        if self.active_app_lease(owner, installation).is_some()
            || self.is_app_dormant(owner, installation)
            || !matches!(
                self.store.app_worker_start_gate(owner, installation),
                Ok(crate::durable_state::app_worker_lifecycle::StartGate::Allowed)
            )
        {
            return;
        }
        if let Ok(catalog) = self.store.active_app_event_catalog(owner, installation) {
            super::AppWorkerPublisher::new(self.workers.clone(), self.event_pump.clone())
                .retain_dormant(owner, catalog);
        }
    }

    pub fn has_active_apps_for_agent(&self, agent: &AgentInstance) -> bool {
        self.has_active_apps_for_agent_with_installed(agent, false)
    }

    pub fn has_active_apps_for_agent_with_installed(
        &self,
        agent: &AgentInstance,
        include_installed: bool,
    ) -> bool {
        let apps = self.accessible_installations_or_grants(agent, include_installed);
        if apps.is_empty() {
            return false;
        }
        !self
            .bound_app_leases(agent.owner_user_id(), &apps)
            .is_empty()
            || !self
                .bound_dormant_catalogs(agent.owner_user_id(), &apps)
                .is_empty()
    }

    fn bound_dormant_catalogs(
        &self,
        owner: &str,
        apps: &BTreeSet<String>,
    ) -> Vec<std::sync::Arc<chariox_app_runtime::app_outbox::EventCatalog>> {
        self.dormant_app_catalogs(owner)
            .into_iter()
            .filter(|catalog| apps.contains(catalog.installation_id()))
            .collect()
    }

    fn bound_app_leases(
        &self,
        owner: &str,
        apps: &BTreeSet<String>,
    ) -> Vec<crate::runtime::app_worker::AppWorkerLease> {
        let mut leases = Vec::new();
        let mut cursor: Option<(String, String)> = None;
        // The actual owner registry contains at most 64 projections. Four bounded
        // pages are sufficient; unknown/gratuitous grant names allocate no lookup.
        for _ in 0..4 {
            let page =
                self.active_app_leases(cursor.as_ref().map(|(o, i)| (o.as_str(), i.as_str())), 16);
            let full = page.len() == 16;
            cursor = page.last().map(|lease| {
                (
                    lease.owner().to_owned(),
                    lease.catalog().installation_id().to_owned(),
                )
            });
            leases.extend(page.into_iter().filter(|lease| {
                lease.owner() == owner && apps.contains(lease.catalog().installation_id())
            }));
            if !full {
                break;
            }
        }
        leases
    }

    /// The tools, and the installations whose catalog was listed.
    fn project_app_tools(
        &self,
        current: Vec<std::sync::Arc<chariox_app_runtime::app_outbox::EventCatalog>>,
        leases: Vec<crate::runtime::app_worker::AppWorkerLease>,
        dormant: &[std::sync::Arc<chariox_app_runtime::app_outbox::EventCatalog>],
        occupied: &BTreeSet<String>,
    ) -> Result<(Vec<RemoteExtensionTool>, BTreeSet<String>), AppToolsError> {
        let mut names = occupied.clone();
        let mut output = Vec::new();
        let mut listed = BTreeSet::new();
        let mut encoded = EncodingBudget(0);
        for catalog in current {
            if !leases.iter().any(|lease| {
                std::sync::Arc::ptr_eq(lease.catalog(), &catalog) && !lease.is_stopped()
            }) && !dormant
                .iter()
                .any(|stopped| std::sync::Arc::ptr_eq(stopped, &catalog))
            {
                continue;
            }
            listed.insert(catalog.installation_id().to_owned());
            // Confirmation-view previews are Chariox's own card hooks (APPS_V2_CONTRACTS §8),
            // never direct agent tools: exposing them would let an agent read/mutate App state
            // around the person's switches.
            let confirmation_views: BTreeSet<&str> = catalog
                .app_catalog()
                .ui_actions()
                .iter()
                .filter_map(|action| action.confirmation_view.as_deref())
                .collect();
            for tool in catalog.app_catalog().tools() {
                if confirmation_views.contains(tool.local_name.as_str())
                    || tool
                        .action
                        .as_ref()
                        .and_then(|action| action.critical_validation.as_ref())
                        .is_some()
                {
                    continue;
                }
                if !names.insert(tool.name.clone()) {
                    return Err(CatalogError::NameCollision.into());
                }
                if output.len() == MAX_TOOLS {
                    return Err(CatalogError::Limit.into());
                }
                let value = RemoteExtensionTool {
                    kind: ExtensionKind::App,
                    name: catalog.installation_id().into(),
                    tool_name: tool.name.clone(),
                    description: tool.description.clone(),
                    input_schema: tool.input_schema.clone(),
                    authority: ExtensionAuthority::Home,
                    definition_origin: ExtensionDefinitionOrigin::Home,
                    execution_location: ExtensionExecutionLocation::Home,
                    safety: None,
                    // The run has its own deadline; the person's answer before it takes minutes.
                    timeout_sec: None,
                    version_hash: Some(format!(
                        "{}:{}",
                        catalog.generation(),
                        catalog.app_catalog().catalog_digest()
                    )),
                };
                serde_json::to_writer(&mut encoded, &value).map_err(|_| CatalogError::Limit)?;
                output.push(value);
            }
        }
        Ok((output, listed))
    }
}

struct EncodingBudget(usize);
impl io::Write for EncodingBudget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let next = self
            .0
            .checked_add(bytes.len())
            .ok_or_else(|| io::Error::other("catalog bound"))?;
        if next > MAX_ENCODED_BYTES {
            return Err(io::Error::other("catalog bound"));
        }
        self.0 = next;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn installed_list_error(error: crate::durable_state::apps::AppRegistryError) -> AppToolsError {
    AppToolsError::Storage(crate::error::DaemonError::LocalTransport {
        operation: "app.tools",
        message: format!("Could not read installed Apps list: {error}"),
    })
}
