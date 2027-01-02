// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Apps v2 A2: the runtime MCP tools through which an agent reads and drives
//! backend-served App views. The kernel decides what may run from the signed
//! declarations (`chariox_app_package::v2`); the App's backend answers.
//! Each call is bound to the acting agent's App grant, runs as that agent,
//! and reaches the model only after known secret values are scrubbed.

use super::*;
use crate::durable_state::app_agent_rules::AgentSwitch;
use crate::local::AppViewChannelError as ViewError;
use crate::runtime::{
    app_agent_decision::{AppFacts, Decision},
    app_view_authority::{self, AppViewAuthority},
    app_views::AppViewBinding,
};
use crate::session::RuntimeInteraction;
use chariox_app_package::v2::{self as declared_actions, group_of};
use serde::Deserialize;
use serde_json::{json, Value};

pub const CATALOG: &str = "chariox.app_view_catalog";
pub const INVOKE: &str = "chariox.app_view_invoke";
pub const STATE: &str = "chariox.app_view_state";
pub const CHANGES: &str = "chariox.app_view_changes";
pub const BATCH: &str = "chariox.app_view_batch";
pub const TOOLS: [&str; 5] = [CATALOG, INVOKE, STATE, CHANGES, BATCH];

pub const CHANGES_MAX_WAIT_MS: u64 = 10_000;
pub const MAX_BATCH_STEPS: usize = 32;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvokeArguments {
    pub view: String,
    pub action: String,
    #[serde(default = "empty_input")]
    pub input: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewArguments {
    pub view: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangesArguments {
    pub view: String,
    #[serde(default)]
    pub since: u64,
    #[serde(default)]
    pub wait_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchArguments {
    pub view: String,
    pub steps: Vec<BatchStep>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchStep {
    pub action: String,
    #[serde(default = "empty_input")]
    pub input: Value,
}

pub enum BackendCall<'a> {
    Registrations,
    State,
    Invoke(&'a str, Value),
    PrepareConfirmation(&'a str, Value),
    Changes(u64, u64),
}

pub fn empty_input() -> Value {
    json!({})
}

pub fn failure(code: &str, message: impl Into<String>) -> ViewError {
    ViewError {
        code: code.into(),
        message: message.into(),
    }
}

pub fn action_error(error: declared_actions::ViewActionError) -> ViewError {
    failure(error.code, error.message)
}

pub(super) fn with_methods_discovery_hint(error: ViewError) -> ViewError {
    if error.code == "unknown_action" {
        failure(
            "unknown_action",
            format!(
                "{}. Call method \"chariox.methods\" with {{}} to inspect each method's description, effect, and inputSchema.",
                error.message
            ),
        )
    } else {
        error
    }
}

pub(super) fn assistant_methods_payload(
    binding: &AppViewBinding,
    facts: &AppFacts,
    rules: &crate::durable_state::app_agent_rules::AgentRules,
) -> Value {
    let off = |name: &str| {
        group_of(&facts.groups, name).is_some_and(|group| rules.switch(group) == AgentSwitch::Off)
    };
    let groups: Vec<Value> = facts
        .groups
        .iter()
        .map(|group| {
            let mut said = json!({
                "name": group.name,
                "does": group.does,
                "labels": group.labels,
                "switch": rules.switch(group),
            });
            if rules.switch(group) != AgentSwitch::Off {
                said["actions"] = json!(group.actions);
            }
            said
        })
        .collect();
    let methods: Vec<chariox_app_package::v2::UiActionDeclaration> = facts
        .declared
        .iter()
        .filter(|action| !off(&action.name))
        .cloned()
        .collect();
    crate::runtime::state::user_app_view_runtime::declared_methods_payload(
        binding,
        &methods,
        Some(groups),
    )
}

/// Live tabless Desktop `UserAppView` bound to a view-agent call so closing it cancels the call.
#[derive(Clone)]
pub struct BoundUserView {
    pub owner: String,
    pub view_id: String,
    pub retained: Box<(AppViewBinding, crate::local::UserAppView)>,
}

/// Everything one call needs from a backend-served view, fixed when the call begins.
#[derive(Clone)]
pub struct ViewContext {
    pub agent_id: String,
    /// The agent's Room, retained for approvals and Room-view secret scope.
    pub session: String,
    /// Whether the App's backend also exposes a revisioned `view_changes` feed.
    pub changes: bool,
    /// When resolved through an open Desktop `UserAppView`, binds lifecycle & cancellation to it.
    pub user_view: Option<BoundUserView>,
    pub binding: AppViewBinding,
    pub authority: AppViewAuthority,
    pub facts: AppFacts,
    /// The App's page lists its actions, so a call is checked against that list too. Not when
    /// an agent calls a function by its own name.
    pub registered: bool,
    /// The person decided about the action this context runs: on the card, with their switch,
    /// with an exception or with `/sudo`.
    pub approved: bool,
}

pub fn specs() -> Vec<RuntimeToolSpec> {
    let view = json!({"type": "string", "description": "A view id from chariox.app_view_catalog"});
    let input =
        json!({"type": "object", "description": "The action's input, as its inputSchema declares"});
    vec![
        RuntimeToolSpec {
            name: CATALOG.into(),
            description: "List granted backend-served Apps in this Room: each view's declared actions (name, description, input schema), what they do, the person's switch for them, and the current state. Run actions with chariox.app_view_invoke.".into(),
            input_schema: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        RuntimeToolSpec {
            name: INVOKE.into(),
            description: "Run one declared action in a granted App view, as you. The person decides per group of actions: allowed ones run at once, others wait for the person's yes on a card, which nobody else can give (/sudo covers it), and an action they turned off is refused. Read the changed state with chariox.app_view_state.".into(),
            input_schema: json!({"type": "object", "properties": {"view": view, "action": {"type": "string"}, "input": input}, "required": ["view", "action"], "additionalProperties": false}),
        },
        RuntimeToolSpec {
            name: STATE.into(),
            description: "Read a granted App view's current state snapshot.".into(),
            input_schema: json!({"type": "object", "properties": {"view": view}, "required": ["view"], "additionalProperties": false}),
        },
        RuntimeToolSpec {
            name: CHANGES.into(),
            description: "Read the changes a granted App view announced after `since` (0 for all buffered). With wait_ms, wait for the first one. `dropped: true` means some were lost: read the state again.".into(),
            input_schema: json!({"type": "object", "properties": {"view": view, "since": {"type": "integer", "minimum": 0},
                "wait_ms": {"type": "integer", "minimum": 0, "maximum": CHANGES_MAX_WAIT_MS}}, "required": ["view"], "additionalProperties": false}),
        },
        RuntimeToolSpec {
            name: BATCH.into(),
            description: format!("Run several declared actions in order in one view. Every step is checked before the first runs. It stops at the first error and at the first action the person has to be asked about, which it does not run (run that one with chariox.app_view_invoke); it reports the steps that completed. Nothing is rolled back. At most {MAX_BATCH_STEPS} steps."),
            input_schema: json!({"type": "object", "properties": {"view": view, "steps": {"type": "array", "maxItems": MAX_BATCH_STEPS,
                "items": {"type": "object", "properties": {"action": {"type": "string"}, "input": input}, "required": ["action"], "additionalProperties": false}}},
                "required": ["view", "steps"], "additionalProperties": false}),
        },
    ]
}

/// The view tools, with one sentence about what the person turned `off`: those functions
/// left the agent's list, so it says why.
pub fn specs_naming(off: &[String]) -> Vec<RuntimeToolSpec> {
    let mut specs = specs();
    if !off.is_empty() {
        for spec in specs.iter_mut().filter(|spec| spec.name == CATALOG) {
            spec.description.push_str(&format!(
                " Turned off by the person: {}. They can turn it on in Settings > Apps.",
                off.join("; ")
            ));
        }
    }
    specs
}

pub fn view_result(result: Result<Value, ViewError>) -> RuntimeToolResult {
    match result {
        Ok(payload) => RuntimeToolResult { ok: true, payload },
        Err(error) => RuntimeToolResult {
            ok: false,
            payload: json!({"code": error.code, "message": error.message}),
        },
    }
}

impl KernelRuntimeState {
    /// The view tools of an agent that holds at least one App grant.
    pub fn app_view_tool_specs(
        &self,
        runs: &[crate::provider::RuntimeProviderRun],
    ) -> Vec<RuntimeToolSpec> {
        let [run] = runs else {
            return Vec::new();
        };
        let Some(agent) = self.app_agent_for_provider_run(run).ok().filter(|agent| {
            self.assistant_uses_person_apps(agent)
                || agent
                    .extension_grants()
                    .iter()
                    .any(|grant| grant.kind == ExtensionKind::App)
        }) else {
            return Vec::new();
        };
        let include_installed = self.assistant_uses_person_apps(&agent);
        specs_naming(
            &self
                .app_control()
                .turned_off_for_agent(&agent, include_installed),
        )
    }

    pub async fn try_app_view_tool(
        &self,
        auth_token: &str,
        name: &str,
        arguments: Value,
    ) -> Option<Result<RuntimeToolResult, DaemonError>> {
        if !TOOLS.contains(&name) {
            return None;
        }
        let runs = self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token);
        let [run] = runs.as_slice() else {
            return Some(Err(unavailable()));
        };
        if run
            .remote_extension_manifest()
            .home_proxy_tool(name)
            .is_some_and(|tool| tool.kind == ExtensionKind::App)
        {
            return Some(
                self.try_dispatch_remote_home_extension_runtime_tool_call(run, name, arguments)
                    .await
                    .and_then(|result| result.ok_or_else(unavailable)),
            );
        }
        let agent = match self.app_agent_for_provider_run(run) {
            Ok(agent) => agent,
            Err(error) => return Some(Err(error)),
        };
        Some(Ok(view_result(
            self.app_view_tool(run, &agent, name, arguments).await,
        )))
    }

    pub async fn app_view_tool(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        agent: &crate::agent::AgentInstance,
        name: &str,
        arguments: Value,
    ) -> Result<Value, ViewError> {
        self.app_view_tool_for_run_id(run.id(), agent, name, arguments)
            .await
    }

    pub async fn app_view_tool_for_run_id(
        &self,
        run_id: &str,
        agent: &crate::agent::AgentInstance,
        name: &str,
        arguments: Value,
    ) -> Result<Value, ViewError> {
        let malformed = |error: serde_json::Error| failure("invalid_arguments", error.to_string());
        match name {
            CATALOG => self.try_view_catalog(agent).await,
            INVOKE => {
                let call: InvokeArguments = serde_json::from_value(arguments).map_err(malformed)?;
                self.view_invoke(run_id, agent, &call.view, &call.action, call.input)
                    .await
            }
            STATE => {
                let call: ViewArguments = serde_json::from_value(arguments).map_err(malformed)?;
                let context = self.view_context(agent, &call.view).await?;
                self.admit(run_id, agent, &context, backend::STATE_TOOL, json!({}))
                    .await?;
                self.view_call(&context, BackendCall::State).await
            }
            CHANGES => {
                let call: ChangesArguments =
                    serde_json::from_value(arguments).map_err(malformed)?;
                let context = self.view_context(agent, &call.view).await?;
                self.admit(run_id, agent, &context, backend::CHANGES_TOOL, json!({}))
                    .await?;
                let wait = call.wait_ms.min(CHANGES_MAX_WAIT_MS);
                self.view_call(&context, BackendCall::Changes(call.since, wait))
                    .await
            }
            _ => {
                let call: BatchArguments = serde_json::from_value(arguments).map_err(malformed)?;
                self.view_batch(agent, call).await
            }
        }
    }

    /// List granted backend-served Apps with their actions and state. A view that cannot
    /// be read is listed with the reason instead of failing the others.
    pub async fn try_view_catalog(
        &self,
        agent: &crate::agent::AgentInstance,
    ) -> Result<Value, ViewError> {
        let mut views = Vec::new();
        let include_installed = self.assistant_uses_person_apps(agent);
        let installations = self
            .app_control()
            .accessible_installations(agent, include_installed)
            .map_err(|error| failure("app_catalog_unavailable", error.to_string()))?;
        for installation in installations {
            let entry = match self.catalog_entry(agent, &installation).await {
                Ok(entry) => entry,
                Err(error) => {
                    json!({"view": installation, "app": installation, "unavailable": error})
                }
            };
            views.push(entry);
        }
        Ok(json!({"views": views}))
    }

    pub async fn view_catalog(&self, agent: &crate::agent::AgentInstance) -> Value {
        self.try_view_catalog(agent)
            .await
            .unwrap_or_else(|error| json!({"views": [], "error": error}))
    }

    /// An App in the catalog. Listing raises no card: a state the person has to be asked about
    /// says so instead, and what they turned off is named without its actions.
    pub async fn catalog_entry(
        &self,
        agent: &crate::agent::AgentInstance,
        installation: &str,
    ) -> Result<Value, ViewError> {
        let context = self.view_context(agent, installation).await?;
        let rules = self.agent_rules(&context).await?;
        // Listing the views never waits: the other Apps work on the locked phone.
        let waits = crate::runtime::action_facts::waits_while_locked(
            &context.facts.action_facts(backend::STATE_TOOL),
        ) && self.turn_waits_for_unlock(agent.session_id(), agent.id());
        let state = match context
            .facts
            .decide(&rules, agent.id(), backend::STATE_TOOL, &json!({}))
        {
            Decision::Run(_) if waits => Err(failure(
                "phone_locked",
                "The phone is locked. Calling this view waits for the unlock.",
            )),
            Decision::Run(_) => self.view_call(&context, BackendCall::State).await,
            Decision::Ask(group) => Err(failure(
                "ASKS_THE_PERSON",
                format!(
                    "{} asks the person; chariox.app_view_state does so",
                    group.name
                ),
            )),
            Decision::Off(group) => Err(gate::turned_off(group)),
        };
        let off = |name: &str| {
            group_of(&context.facts.groups, name)
                .is_some_and(|group| rules.switch(group) == AgentSwitch::Off)
        };
        let groups: Vec<_> = context
            .facts
            .groups
            .iter()
            .map(|group| {
                let mut said = json!({"name": group.name, "does": group.does, "labels": group.labels,
                    "switch": rules.switch(group)});
                if rules.switch(group) != AgentSwitch::Off {
                    said["actions"] = json!(group.actions);
                }
                said
            })
            .collect();
        let actions: Vec<_> = context
            .facts
            .declared
            .iter()
            .filter(|action| !off(&action.name))
            .collect();
        Ok(
            json!({"view": installation, "app": installation, "generation": context.binding.generation,
                "groups": groups, "actions": actions,
                "state": state.unwrap_or_else(|error| json!({"unavailable": error}))}),
        )
    }

    /// Whether `agent` uses the App `installation`: its own App grant, or the person's App
    /// permissions.
    pub fn uses_app(&self, agent: &crate::agent::AgentInstance, installation: &str) -> bool {
        agent.has_extension_grant(ExtensionKind::App, installation)
            || self.uses_app_for_the_owner(agent, installation)
    }

    /// Whether `agent` uses the App `installation` with the person's App permissions: their
    /// assistant (row 1176), and any agent of theirs without a grant of its own while it acts for
    /// them (row 2823).
    pub fn uses_app_for_the_owner(
        &self,
        agent: &crate::agent::AgentInstance,
        installation: &str,
    ) -> bool {
        self.owned.is_assistant_agent(agent)
            || (!agent.has_extension_grant(ExtensionKind::App, installation)
                && self.agent_acts_in_the_owners_place(agent.id()))
    }

    /// Rows 1176, 2823: an agent calls an action in the person's open App view `view_id` (from
    /// `OpenUserAppView`). The person's switches hold as for any agent; the
    /// call runs with the agent's attribution.
    pub async fn invoke_person_view_as_agent(
        &self,
        run_id: &str,
        agent: &crate::agent::AgentInstance,
        view_id: &str,
        name: &str,
        input: Value,
    ) -> Result<Value, ViewError> {
        let mut context = self.bound_user_view(agent, view_id).await?.ok_or_else(|| {
            failure(
                "unknown_view",
                "no open App view of the person has that id; open it with OpenUserAppView",
            )
        })?;
        // CallUserAppView invokes a signed declared action on the person's open view (matching
        // `remote_assistant::invoke_for_remote`), not a backend-registered `view_actions` tool.
        context.registered = false;
        if let Some(uv) = &context.user_view {
            self.app_control().user_views().renew(
                &uv.owner,
                &uv.view_id,
                tokio::time::Instant::now(),
            );
        }
        if name == "chariox.lease" {
            let lease_ms = context
                .user_view
                .as_ref()
                .and_then(|uv| self.app_control().user_views().lease_duration(&uv.view_id))
                .unwrap_or(crate::runtime::user_app_views::ASSISTANT_LEASE)
                .as_millis();
            return Ok(json!({ "lease_ms": lease_ms }));
        }
        if name == "chariox.methods" {
            let rules = self.agent_rules(&context).await?;
            return Ok(assistant_methods_payload(
                &context.binding,
                &context.facts,
                &rules,
            ));
        }
        self.invoke_declared(run_id, agent, &context, name, input)
            .await
            .map_err(with_methods_discovery_hint)
    }

    pub async fn view_invoke(
        &self,
        run_id: &str,
        agent: &crate::agent::AgentInstance,
        view: &str,
        name: &str,
        input: Value,
    ) -> Result<Value, ViewError> {
        let context = self.view_context(agent, view).await?;
        self.invoke_declared(run_id, agent, &context, name, input)
            .await
    }

    /// Declared, well-formed, admitted by the person's rules, then run in the backend:
    /// every gate comes before the App sees the call.
    pub async fn invoke_declared(
        &self,
        run_id: &str,
        agent: &crate::agent::AgentInstance,
        context: &ViewContext,
        name: &str,
        input: Value,
    ) -> Result<Value, ViewError> {
        let action =
            declared_actions::find_declared(&context.facts.declared, name).map_err(action_error)?;
        declared_actions::check_input(action, &input).map_err(action_error)?;
        let admitted = self.admit(run_id, agent, context, name, input).await?;
        let context = ViewContext {
            approved: admitted.by_person,
            ..context.clone()
        };
        self.run_in_view(&context, name, admitted.input).await
    }

    /// While a call waits on the person, it is using the view: a view nobody's client renders
    /// (one an assistant opened) would otherwise lose its 60 s client lease long before the
    /// card's answer and close under it. Never returns; select it beside the wait.
    pub async fn keep_view_leased(&self, owner: &str, view_id: &str) -> std::convert::Infallible {
        let mut renew = tokio::time::interval(crate::runtime::user_app_views::CLIENT_LEASE / 2);
        loop {
            renew.tick().await;
            self.app_control()
                .user_views()
                .renew(owner, view_id, tokio::time::Instant::now());
        }
    }

    /// `keep_view_leased` for the person's view a call is bound to; nothing for any other call.
    pub async fn keep_bound_view_leased(&self, context: &ViewContext) -> std::convert::Infallible {
        match &context.user_view {
            Some(BoundUserView { owner, view_id, .. }) => {
                self.keep_view_leased(owner, view_id).await
            }
            None => std::future::pending().await,
        }
    }

    pub async fn view_batch(
        &self,
        agent: &crate::agent::AgentInstance,
        call: BatchArguments,
    ) -> Result<Value, ViewError> {
        if call.steps.len() > MAX_BATCH_STEPS {
            return Err(failure(
                "invalid_arguments",
                format!("a batch has at most {MAX_BATCH_STEPS} steps"),
            ));
        }
        let context = self.view_context(agent, &call.view).await?;
        let steps: Vec<(&str, &Value)> = call
            .steps
            .iter()
            .map(|step| (step.action.as_str(), &step.input))
            .collect();
        if let Err((at, error)) = declared_actions::check_batch(&context.facts.declared, &steps) {
            return Ok(
                json!({"completed": [], "stopped": {"at": at, "reason": "refused", "error": action_error(error)}}),
            );
        }
        let mut completed = Vec::new();
        for (at, step) in call.steps.into_iter().enumerate() {
            let stopped = |reason: &str, error: Option<ViewError>| json!({"at": at, "action": step.action, "reason": reason, "error": error});
            let admitted = match self
                .admit_unasked(agent, &context, &step.action, step.input.clone())
                .await
            {
                Ok(Some(admitted)) => admitted,
                Ok(None) => {
                    return Ok(
                        json!({"completed": completed, "stopped": stopped("asks_the_person", None)}),
                    )
                }
                Err(error) => {
                    return Ok(
                        json!({"completed": completed, "stopped": stopped("error", Some(error))}),
                    )
                }
            };
            let context = ViewContext {
                approved: admitted.by_person,
                ..context.clone()
            };
            match self
                .run_in_view(&context, &step.action, admitted.input)
                .await
            {
                Ok(value) => completed.push(json!({"action": step.action, "value": value})),
                Err(error) => {
                    return Ok(
                        json!({"completed": completed, "stopped": stopped("error", Some(error))}),
                    )
                }
            }
        }
        Ok(json!({"completed": completed, "stopped": null}))
    }

    /// The backend-served view (or open tabless Desktop `UserAppView`), the agent's grant on its
    /// App, and the signed declarations of the active release.
    pub async fn view_context(
        &self,
        agent: &crate::agent::AgentInstance,
        requested: &str,
    ) -> Result<ViewContext, ViewError> {
        if let Some(context) = self.bound_user_view(agent, requested).await? {
            return Ok(context);
        }
        if !self.agent_can_use_app(agent, requested) {
            return Err(failure(
                "unknown_view",
                "no such view is available in this Room; list them with chariox.app_view_catalog",
            ));
        }
        if let Some(context) = self.backend_view(agent, requested).await? {
            return Ok(context);
        }
        if self
            .app_not_installed(agent.owner_user_id(), requested)
            .await
        {
            return Err(failure(
                "APP_NOT_INSTALLED",
                "The App is not installed. Reinstall it to use it again.",
            ));
        }
        Err(failure(
            "view_unavailable",
            "This App does not expose backend view actions or state.",
        ))
    }

    pub async fn bound_user_view(
        &self,
        agent: &crate::agent::AgentInstance,
        requested: &str,
    ) -> Result<Option<ViewContext>, ViewError> {
        let canonical_owner = agent.owner_user_id().to_owned();
        let views = self.app_control().user_views().clone();
        for owner in self.user_domain_owner_aliases(&canonical_owner) {
            for listed in views.list(&owner) {
                let matches_view = listed.view_id == requested;
                let matches_installation = listed.installation_id == requested;
                if !matches_view && !matches_installation {
                    continue;
                }
                if !self.uses_app(agent, &listed.installation_id) {
                    continue;
                }
                let Some(retained) = views.get(&owner, &listed.view_id) else {
                    continue;
                };
                let (binding, view) = &retained;
                if binding.owner != owner
                    || binding.installation != view.installation_id
                    || view.generation.parse::<u64>().ok() != Some(binding.generation)
                {
                    return Err(failure(
                        "APP_VIEW_STALE",
                        "The App view binding changed; reopen it before using App actions",
                    ));
                }
                // Whoever acts with the person's App permissions holds no grant that could be
                // retained.
                let for_the_owner = self.uses_app_for_the_owner(agent, &binding.installation);
                let authority = AppViewAuthority::new(
                    self.owned.agent_store.clone(),
                    (!for_the_owner).then_some(agent),
                    &binding.installation,
                    None,
                    Some(self.app_binding_epoch(agent.id(), &binding.installation)),
                );
                authority.check()?;
                let (_, signed) =
                    self.check_inspected_release(None, binding)
                        .await
                        .map_err(|_| {
                            failure(
                                "APP_VIEW_STALE",
                                "The signed App release changed; reopen the view",
                            )
                        })?;
                let store = self.owned.durable_state_store.clone();
                let (catalog_owner, catalog_app) =
                    (binding.owner.clone(), binding.installation.clone());
                let catalog = tokio::task::spawn_blocking(move || {
                    store.active_app_event_catalog(&catalog_owner, &catalog_app)
                })
                .await
                .map_err(|_| failure("APP_UNAVAILABLE", "The App catalog is unavailable"))?
                .map_err(|error| match error {
                    crate::durable_state::app_active_release::ActiveReleaseError::IncompatibleContract => {
                        let (code, message) = crate::runtime::app_call_errors::needs_update();
                        failure(&code, message)
                    }
                    _ => failure("APP_UNAVAILABLE", "The App is not installed"),
                })?;
                if !matches_view && !backend::serves_view(catalog.app_catalog()) {
                    continue;
                }
                let facts = AppFacts::of(catalog.app_catalog());
                if catalog.generation() != binding.generation || facts != signed {
                    return Err(failure(
                        "APP_VIEW_STALE",
                        "The App release changed; reopen its view",
                    ));
                }
                if views.get(&owner, &view.view_id).as_ref() != Some(&retained) {
                    return Err(failure(
                        "APP_VIEW_STALE",
                        "The App view changed; retry the action",
                    ));
                }
                authority.check()?;
                let changes = catalog
                    .app_catalog()
                    .tools()
                    .any(|tool| tool.local_name == "view_changes");
                let view_id = view.view_id.clone();
                let context_binding = binding.clone();
                return Ok(Some(ViewContext {
                    agent_id: agent.id().to_owned(),
                    session: agent.session_id().to_owned(),
                    changes,
                    user_view: Some(BoundUserView {
                        owner,
                        view_id,
                        retained: Box::new(retained),
                    }),
                    binding: context_binding,
                    authority,
                    facts,
                    registered: true,
                    approved: false,
                }));
            }
        }
        Ok(None)
    }

    pub async fn app_not_installed(&self, owner: &str, installation: &str) -> bool {
        let store = self.owned.durable_state_store.clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        tokio::task::spawn_blocking(move || {
            store
                .get_app_installation(&owner, &installation)
                .is_ok_and(|installation| installation.active.is_none())
        })
        .await
        .unwrap_or(false)
    }

    /// One action, with the backend's registration checked against the signed
    /// declaration first.
    pub async fn run_in_view(
        &self,
        context: &ViewContext,
        name: &str,
        input: Value,
    ) -> Result<Value, ViewError> {
        self.check_registered(context, name).await?;
        self.view_call(context, BackendCall::Invoke(name, input))
            .await
    }

    pub async fn check_registered(
        &self,
        context: &ViewContext,
        name: &str,
    ) -> Result<(), ViewError> {
        if !context.registered {
            return Ok(());
        }
        let registrations = self.view_call(context, BackendCall::Registrations).await?;
        declared_actions::check_registered(&context.facts.declared, &registrations, name)
            .map_err(action_error)
    }

    /// A backend answer on its way to the model: known secret values are
    /// scrubbed from the value and from an App's error message alike.
    pub async fn view_call(
        &self,
        context: &ViewContext,
        call: BackendCall<'_>,
    ) -> Result<Value, ViewError> {
        self.ensure_context_current(context).await?;
        let answer = self.backend_view_call(context, call).await;
        self.ensure_context_current(context).await?;
        self.scrub_answer(context, answer)
    }

    pub fn scrub_answer(
        &self,
        context: &ViewContext,
        answer: Result<Value, ViewError>,
    ) -> Result<Value, ViewError> {
        let protection = &self.owned.room_secret_observations;
        let scope = &context.session;
        let scrubbed = match answer {
            Ok(value) => protection.scrub(scope, value).map_err(|_| {
                failure(
                    "withheld",
                    "Secret protection is unavailable, so the App view's answer was withheld",
                )
            }),
            Err(error) => Err(ViewError {
                message: protection.scrub_text_or_withhold(scope, &error.message),
                ..error
            }),
        };
        self.mask_desktop_vault_answer(context, scrubbed)
    }

    pub async fn ensure_context_current(&self, context: &ViewContext) -> Result<(), ViewError> {
        context.authority.check()?;
        if let Some(BoundUserView {
            owner,
            view_id,
            retained,
        }) = &context.user_view
        {
            let user_views = self.app_control().user_views();
            if user_views.get(owner, view_id).as_ref() != Some(&**retained) {
                return Err(failure("unknown_view", "The App view closed; reopen it"));
            }
            let (binding, view) = &**retained;
            if binding != &context.binding
                || view_id != &view.view_id
                || view.generation.parse::<u64>().ok() != Some(binding.generation)
            {
                return Err(failure(
                    "APP_VIEW_STALE",
                    "The App view binding changed; reopen it before using App actions",
                ));
            }
        }
        let (_, signed) = self
            .check_inspected_release(None, &context.binding)
            .await
            .map_err(|_| {
                failure(
                    "APP_VIEW_STALE",
                    "The signed App release changed; reopen the view",
                )
            })?;
        if signed != context.facts {
            return Err(failure(
                "APP_VIEW_STALE",
                "The signed App actions changed; reopen the view",
            ));
        }
        context.authority.check()?;
        Ok(())
    }
}

pub mod backend;
pub mod confirmation;
pub mod gate;
pub mod remote;
pub mod remote_assistant;
