//! Apps v2 A2: the runtime MCP tools through which an agent reads and drives
//! backend-served App views. The kernel decides what may run from the signed
//! declarations (`chariox_app_package::v2`); the App's backend answers.
//! Each call is bound to the acting agent's App grant, runs as that agent,
//! and reaches the model only after known secret values are scrubbed.

use super::*;
use crate::durable_state::app_standing::StandingCommand;
use crate::local::AppViewChannelError as ViewError;
use crate::runtime::{
    app_view_authority::{self, AppViewAuthority},
    app_views::AppViewBinding,
};
use crate::session::{
    RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle,
    RuntimeInteractionKind, RuntimeInteractionLevel,
};
use chariox_app_package::v2::{
    self as declared_actions, StandingUse, UiActionDeclaration, UiActionEffect,
};
use serde::Deserialize;
use serde_json::{json, Value};

pub(in crate::runtime::state) const CATALOG: &str = "chariox.app_view_catalog";
const INVOKE: &str = "chariox.app_view_invoke";
const STATE: &str = "chariox.app_view_state";
const CHANGES: &str = "chariox.app_view_changes";
const BATCH: &str = "chariox.app_view_batch";
const TOOLS: [&str; 5] = [CATALOG, INVOKE, STATE, CHANGES, BATCH];

const CHANGES_MAX_WAIT_MS: u64 = 10_000;
const MAX_BATCH_STEPS: usize = 32;
const APPROVAL_TIMEOUT_SEC: u64 = 300;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InvokeArguments {
    view: String,
    action: String,
    #[serde(default = "empty_input")]
    input: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewArguments {
    view: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangesArguments {
    view: String,
    #[serde(default)]
    since: u64,
    #[serde(default)]
    wait_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchArguments {
    view: String,
    steps: Vec<BatchStep>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchStep {
    action: String,
    #[serde(default = "empty_input")]
    input: Value,
}

pub(super) enum BackendCall<'a> {
    Registrations,
    State,
    Invoke(&'a str, Value),
    PrepareConfirmation(&'a str, Value),
    Changes(u64, u64),
}

/// Whether a call of an action with this effect that has passed its gates was decided by a person:
/// the card, the standing permission and the confirmation each are that decision, a plain write is not.
fn person_decided(effect: &UiActionEffect) -> bool {
    matches!(
        effect,
        UiActionEffect::Approval | UiActionEffect::PersonConfirmed
    )
}

fn empty_input() -> Value {
    json!({})
}

fn failure(code: &str, message: impl Into<String>) -> ViewError {
    ViewError {
        code: code.into(),
        message: message.into(),
    }
}

fn action_error(error: declared_actions::ViewActionError) -> ViewError {
    failure(error.code, error.message)
}

/// Live tabless Desktop `UserAppView` bound to a view-agent call so closing it cancels the call.
#[derive(Clone)]
pub(super) struct BoundUserView {
    pub(super) owner: String,
    pub(super) view_id: String,
    pub(super) retained: Box<(AppViewBinding, crate::local::UserAppView)>,
}

/// Everything one call needs from a backend-served view, fixed when the call begins.
#[derive(Clone)]
struct ViewContext {
    agent_id: String,
    /// The agent's Room, retained for approvals and Room-view secret scope.
    session: String,
    /// Whether the App's backend also exposes a revisioned `view_changes` feed.
    changes: bool,
    /// When resolved through an open Desktop `UserAppView`, binds lifecycle & cancellation to it.
    user_view: Option<BoundUserView>,
    binding: AppViewBinding,
    authority: AppViewAuthority,
    declared: Vec<UiActionDeclaration>,
    /// A person approved the action this context runs: set only once the approval,
    /// the standing permission or the confirmation has been given.
    approved: bool,
}

pub(super) fn specs() -> Vec<RuntimeToolSpec> {
    let view = json!({"type": "string", "description": "A view id from chariox.app_view_catalog"});
    let input =
        json!({"type": "object", "description": "The action's input, as its inputSchema declares"});
    vec![
        RuntimeToolSpec {
            name: CATALOG.into(),
            description: "List granted backend-served Apps in this Room: each view's declared actions (name, description, effect, input schema) and current state. Run actions with chariox.app_view_invoke.".into(),
            input_schema: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        RuntimeToolSpec {
            name: INVOKE.into(),
            description: "Run one declared action in a granted App view, as you. Read and write actions run at once; an approval action asks the user first (unless /sudo or an existing approval covers it); a person_confirmed action runs only after the person confirms this exact input on a card (unless /sudo or a standing permission covers it), and nothing else can answer it. Read the changed state with chariox.app_view_state.".into(),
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
            description: format!("Run several declared actions in order in one view. Every step is checked before the first runs. It stops at the first error and at the first approval or person_confirmed action, which it does not run (run that one with chariox.app_view_invoke); it reports the steps that completed. Nothing is rolled back. At most {MAX_BATCH_STEPS} steps."),
            input_schema: json!({"type": "object", "properties": {"view": view, "steps": {"type": "array", "maxItems": MAX_BATCH_STEPS,
                "items": {"type": "object", "properties": {"action": {"type": "string"}, "input": input}, "required": ["action"], "additionalProperties": false}}},
                "required": ["view", "steps"], "additionalProperties": false}),
        },
    ]
}

fn view_result(result: Result<Value, ViewError>) -> RuntimeToolResult {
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
    pub(in crate::runtime::state) fn app_view_tool_specs(
        &self,
        runs: &[crate::provider::RuntimeProviderRun],
    ) -> Vec<RuntimeToolSpec> {
        let [run] = runs else {
            return Vec::new();
        };
        let granted = self.app_agent_for_provider_run(run).is_ok_and(|agent| {
            agent
                .extension_grants()
                .iter()
                .any(|grant| grant.kind == ExtensionKind::App)
        });
        if granted {
            specs()
        } else {
            Vec::new()
        }
    }

    pub(in crate::runtime::state) async fn try_app_view_tool(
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

    async fn app_view_tool(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        agent: &crate::agent::AgentInstance,
        name: &str,
        arguments: Value,
    ) -> Result<Value, ViewError> {
        self.app_view_tool_for_run_id(run.id(), agent, name, arguments)
            .await
    }

    async fn app_view_tool_for_run_id(
        &self,
        run_id: &str,
        agent: &crate::agent::AgentInstance,
        name: &str,
        arguments: Value,
    ) -> Result<Value, ViewError> {
        let malformed = |error: serde_json::Error| failure("invalid_arguments", error.to_string());
        match name {
            CATALOG => Ok(self.view_catalog(agent).await),
            INVOKE => {
                let call: InvokeArguments = serde_json::from_value(arguments).map_err(malformed)?;
                self.view_invoke(run_id, agent, &call.view, &call.action, call.input)
                    .await
            }
            STATE => {
                let call: ViewArguments = serde_json::from_value(arguments).map_err(malformed)?;
                let context = self.view_context(agent, &call.view).await?;
                self.view_call(&context, BackendCall::State).await
            }
            CHANGES => {
                let call: ChangesArguments =
                    serde_json::from_value(arguments).map_err(malformed)?;
                let context = self.view_context(agent, &call.view).await?;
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
    async fn view_catalog(&self, agent: &crate::agent::AgentInstance) -> Value {
        let mut views = Vec::new();
        for installation in agent.granted_extension_names(ExtensionKind::App) {
            let entry = match self.view_context(agent, &installation).await {
                Ok(context) => {
                    let state = self.view_call(&context, BackendCall::State).await;
                    json!({"view": installation, "app": installation, "generation": context.binding.generation,
                        "actions": context.declared, "state": state.unwrap_or_else(|error| json!({"unavailable": error}))})
                }
                Err(error) => {
                    json!({"view": installation, "app": installation, "unavailable": error})
                }
            };
            views.push(entry);
        }
        json!({"views": views})
    }

    /// Row 1176: whether `agent` uses the App `installation`: its own App grant, or, for an
    /// assistant, the person's App permissions (it acts as the person).
    fn uses_app(&self, agent: &crate::agent::AgentInstance, installation: &str) -> bool {
        agent.has_extension_grant(ExtensionKind::App, installation)
            || self.owned.is_assistant_agent(agent)
    }

    /// Row 1176: an assistant calls an action in the person's open App view `view_id` (from
    /// `OpenUserAppView`). The same gates as any agent's App call: an `approval` action needs the
    /// person's standing permission or their approval card; a `person_confirmed` one the person's
    /// confirmation card; the call runs with the assistant's attribution.
    pub(in crate::runtime::state) async fn invoke_person_view_as_assistant(
        &self,
        run_id: &str,
        assistant: &crate::agent::AgentInstance,
        view_id: &str,
        name: &str,
        input: Value,
    ) -> Result<Value, ViewError> {
        let context = self
            .bound_user_view(assistant, view_id)
            .await?
            .ok_or_else(|| {
                failure(
                    "unknown_view",
                    "no open App view of the person has that id; open it with OpenUserAppView",
                )
            })?;
        self.invoke_declared(run_id, assistant, &context, name, input)
            .await
    }

    /// Row 1176: an assistant of the owner on another machine (vouched for by its kernel) calls a
    /// declared action in the person's open App view `view_id` on this machine. With no agent or
    /// Room here for a card, an `approval` or `person_confirmed` action runs only under the
    /// person's standing permission; otherwise it is refused with the reason, naming `machine`.
    pub(in crate::runtime::state) async fn invoke_person_view_for_remote_assistant(
        &self,
        owner: &str,
        view_id: &str,
        name: &str,
        input: Value,
        actor: &str,
        machine: &str,
    ) -> Result<Value, ViewError> {
        let Some((binding, _)) = self.app_control().user_views().get(owner, view_id) else {
            return Err(failure(
                "unknown_view",
                "no open App view of the person has that id; open it with OpenUserAppView",
            ));
        };
        let (_, declared) = self
            .check_inspected_release(None, &binding)
            .await
            .map_err(|_| {
                failure(
                    "APP_VIEW_STALE",
                    "The signed App release changed; reopen the view",
                )
            })?;
        let action = declared_actions::find_declared(&declared, name).map_err(action_error)?;
        declared_actions::check_input(action, &input).map_err(action_error)?;
        let input = self
            .pin_standing_account_for_remote(owner, view_id, &binding, action, input, actor)
            .await;
        let person_step = match action.effect {
            UiActionEffect::Approval => Some("approval"),
            UiActionEffect::PersonConfirmed => Some("confirmation"),
            _ => None,
        };
        let standing = self.standing_covers_for(&binding, action, &input).await?;
        if let (Some(step), false) = (person_step, standing) {
            return Err(failure(
                "needs_the_person",
                format!(
                    "`{name}` needs the person's {step} on {machine}: ask them there, or use the assistant on {machine}"
                ),
            ));
        }
        let mut tracked = self
            .app_control()
            .views()
            .track_call(view_id, view_id, None);
        self.invoke_user_app_view_call_classified(
            owner,
            view_id,
            &binding,
            name,
            input,
            &mut tracked,
            crate::runtime::state::app_view_runtime::ViewCaller::RemoteAssistant {
                actor,
                approved: person_step.is_some(),
            },
        )
        .await
        .map_err(|classified| classified.error)
    }

    async fn view_invoke(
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

    /// Declared, well-formed, approved when it must be, then run in the backend:
    /// every gate comes before the App sees the call.
    async fn invoke_declared(
        &self,
        run_id: &str,
        agent: &crate::agent::AgentInstance,
        context: &ViewContext,
        name: &str,
        input: Value,
    ) -> Result<Value, ViewError> {
        let action =
            declared_actions::find_declared(&context.declared, name).map_err(action_error)?;
        declared_actions::check_input(action, &input).map_err(action_error)?;
        let input = self.pin_standing_account(context, action, input).await;
        let standing = self.standing_covers(context, action, &input).await?;
        if action.effect == UiActionEffect::Approval && !standing {
            self.approve_view_action(run_id, agent, context, action, &input)
                .await?;
        }
        context.authority.check()?;
        // A sudo task the owner started for this work is the person's consent to it; the action
        // itself still checks the pull request's state and head.
        if action.effect == UiActionEffect::PersonConfirmed
            && !standing
            && !self
                .sudo_task_authorizes_agent(agent.session_id(), agent.id())
                .await
        {
            self.confirm_view_action(run_id, agent, context, action, &input)
                .await?;
        }
        // Past the card, the standing permission or the confirmation, the person has decided.
        let approved = ViewContext {
            approved: person_decided(&action.effect),
            ..context.clone()
        };
        self.run_in_view(&approved, name, input).await
    }

    /// A call that names no account runs as the one its App picks (the repository's, the default,
    /// else the first known). A backend-served App says which, and the input then names it, so the
    /// permission is judged for, and the call runs as, the same account. An App that cannot say
    /// leaves the input as it was: the account it names, else the only one bound, decides.
    /// While a call waits on the person, it is using the view: a view nobody's client renders
    /// (one an assistant opened) would otherwise lose its 60 s client lease long before the
    /// card's answer and close under it. Never returns; select it beside the wait.
    pub(super) async fn keep_view_leased(
        &self,
        owner: &str,
        view_id: &str,
    ) -> std::convert::Infallible {
        let mut renew = tokio::time::interval(crate::runtime::user_app_views::CLIENT_LEASE / 2);
        loop {
            renew.tick().await;
            self.app_control()
                .user_views()
                .renew(owner, view_id, tokio::time::Instant::now());
        }
    }

    /// `keep_view_leased` for the person's view a call is bound to; nothing for any other call.
    async fn keep_bound_view_leased(&self, context: &ViewContext) -> std::convert::Infallible {
        match &context.user_view {
            Some(BoundUserView { owner, view_id, .. }) => {
                self.keep_view_leased(owner, view_id).await
            }
            None => std::future::pending().await,
        }
    }

    async fn pin_standing_account(
        &self,
        context: &ViewContext,
        action: &UiActionDeclaration,
        input: Value,
    ) -> Value {
        let Some((field, repo)) = unpinned_standing_account(action, &input) else {
            return input;
        };
        // Not `view_call`: the run itself checks the release, and a label that is not a bound
        // account covers nothing, so only the secret scrub applies here.
        let answer = self
            .backend_view_call(
                context,
                BackendCall::Invoke(backend::ACCOUNT_TOOL, json!({ "repo": repo })),
            )
            .await;
        pinned(input, &field, self.scrub_answer(context, answer))
    }

    /// The remote-assistant twin of `pin_standing_account`: the App names the account through
    /// the person's own view, as the assistant's (row 1176).
    async fn pin_standing_account_for_remote(
        &self,
        owner: &str,
        view_id: &str,
        binding: &AppViewBinding,
        action: &UiActionDeclaration,
        input: Value,
        actor: &str,
    ) -> Value {
        let Some((field, repo)) = unpinned_standing_account(action, &input) else {
            return input;
        };
        #[cfg(test)]
        if let Some(answer) = backend::test_backend::answer(
            view_id,
            backend::ACCOUNT_TOOL,
            &json!({ "repo": repo }),
            false,
        ) {
            return pinned(input, &field, answer);
        }
        let mut tracked = self
            .app_control()
            .views()
            .track_call(view_id, view_id, None);
        let answer = self
            .invoke_user_app_view_call_classified(
                owner,
                view_id,
                binding,
                backend::ACCOUNT_TOOL,
                json!({ "repo": repo }),
                &mut tracked,
                crate::runtime::state::app_view_runtime::ViewCaller::RemoteAssistant {
                    actor,
                    approved: false,
                },
            )
            .await
            .map_err(|classified| classified.error);
        pinned(input, &field, answer)
    }

    /// Whether the owner's standing permission for this repository, account and action class
    /// covers the call, so its card is not raised. Only what the signed declaration names can be covered,
    /// read from the validated input; the use is counted for the owner to see.
    async fn standing_covers(
        &self,
        context: &ViewContext,
        action: &UiActionDeclaration,
        input: &Value,
    ) -> Result<bool, ViewError> {
        self.standing_covers_for(&context.binding, action, input)
            .await
    }

    /// Whether a standing permission of the person covers `action` with `input` in the App of
    /// `binding`.
    async fn standing_covers_for(
        &self,
        binding: &AppViewBinding,
        action: &UiActionDeclaration,
        input: &Value,
    ) -> Result<bool, ViewError> {
        let Some(StandingUse {
            class,
            repo,
            account,
        }) = action.standing_use(input)
        else {
            return Ok(false);
        };
        let store = self.owned.durable_state_store.clone();
        let (owner, installation) = (binding.owner.clone(), binding.installation.clone());
        let covering = tokio::task::spawn_blocking(move || {
            store.app_standing_command(StandingCommand::Use {
                owner,
                installation,
                repo,
                class,
                account,
                now_ms: crate::session::unix_epoch_ms(),
            })
        })
        .await
        .map_err(|_| {
            failure(
                "storage_unavailable",
                "Standing permissions could not be read; retry",
            )
        })?
        .map_err(|_| {
            failure(
                "storage_unavailable",
                "Standing permissions could not be read; retry",
            )
        })?;
        Ok(covering.is_some())
    }

    async fn view_batch(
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
        let plan = match declared_actions::plan_batch(&context.declared, &steps) {
            Ok(plan) => plan,
            Err((at, error)) => {
                return Ok(
                    json!({"completed": [], "stopped": {"at": at, "reason": "refused", "error": action_error(error)}}),
                );
            }
        };
        let mut completed = Vec::new();
        context.authority.check()?;
        for (at, step) in call.steps[..plan.run].iter().enumerate() {
            match self
                .run_in_view(&context, &step.action, step.input.clone())
                .await
            {
                Ok(value) => completed.push(json!({"action": step.action, "value": value})),
                Err(error) => {
                    return Ok(json!({"completed": completed,
                        "stopped": {"at": at, "action": step.action, "reason": "error", "error": error}}));
                }
            }
        }
        let stopped = plan.approval.map(|action| match action.effect {
            UiActionEffect::PersonConfirmed => {
                json!({"at": plan.run, "action": action.name, "reason": "person_confirmation"})
            }
            _ => json!({"at": plan.run, "action": action.name, "reason": "approval",
                "approvalReason": action.approval_reason}),
        });
        Ok(json!({"completed": completed, "stopped": stopped}))
    }

    /// The backend-served view (or open tabless Desktop `UserAppView`), the agent's grant on its
    /// App, and the signed declarations of the active release.
    async fn view_context(
        &self,
        agent: &crate::agent::AgentInstance,
        requested: &str,
    ) -> Result<ViewContext, ViewError> {
        if let Some(context) = self.bound_user_view(agent, requested).await? {
            return Ok(context);
        }
        if !agent.has_extension_grant(ExtensionKind::App, requested) {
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

    async fn bound_user_view(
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
                // An assistant holds no App grant: it acts in the person's view with the person's
                // App permissions, so no grant of its own is retained (row 1176).
                let assistant = self.owned.is_assistant_agent(agent);
                let authority = AppViewAuthority::new(
                    self.owned.agent_store.clone(),
                    (!assistant).then_some(agent),
                    &binding.installation,
                    None,
                    Some(self.app_binding_epoch(agent.id(), &binding.installation)),
                );
                authority.check()?;
                let (_, signed_actions) = self
                    .check_inspected_release(None, binding)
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
                .map_err(|_| failure("APP_UNAVAILABLE", "The App is not installed"))?;
                if !matches_view && !backend::serves_view(catalog.app_catalog()) {
                    continue;
                }
                let declared = catalog.app_catalog().ui_actions().to_vec();
                if catalog.generation() != binding.generation || declared != signed_actions {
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
                    declared,
                    approved: false,
                }));
            }
        }
        Ok(None)
    }

    async fn app_not_installed(&self, owner: &str, installation: &str) -> bool {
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
    async fn run_in_view(
        &self,
        context: &ViewContext,
        name: &str,
        input: Value,
    ) -> Result<Value, ViewError> {
        let registrations = self.view_call(context, BackendCall::Registrations).await?;
        declared_actions::check_registered(&context.declared, &registrations, name)
            .map_err(action_error)?;
        self.view_call(context, BackendCall::Invoke(name, input))
            .await
    }

    /// A backend answer on its way to the model: known secret values are
    /// scrubbed from the value and from an App's error message alike.
    async fn view_call(
        &self,
        context: &ViewContext,
        call: BackendCall<'_>,
    ) -> Result<Value, ViewError> {
        self.ensure_context_current(context).await?;
        let answer = self.backend_view_call(context, call).await;
        self.ensure_context_current(context).await?;
        self.scrub_answer(context, answer)
    }

    fn scrub_answer(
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

    async fn ensure_context_current(&self, context: &ViewContext) -> Result<(), ViewError> {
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
        let (_, signed_actions) = self
            .check_inspected_release(None, &context.binding)
            .await
            .map_err(|_| {
                failure(
                    "APP_VIEW_STALE",
                    "The signed App release changed; reopen the view",
                )
            })?;
        if signed_actions != context.declared {
            return Err(failure(
                "APP_VIEW_STALE",
                "The signed App actions changed; reopen the view",
            ));
        }
        context.authority.check()?;
        Ok(())
    }

    /// An approval action asks through the existing kernel interaction, shown
    /// on every client of the Room; /sudo answers it like any provider permission.
    async fn approve_view_action(
        &self,
        run_id: &str,
        agent: &crate::agent::AgentInstance,
        context: &ViewContext,
        action: &UiActionDeclaration,
        input: &Value,
    ) -> Result<(), ViewError> {
        let current_turn = || {
            self.authorize_room_provider_epoch(Some(agent.id()), Some(run_id))
                .map_err(|_| {
                    failure(
                        "approval_expired",
                        "The approval belongs to a turn that has ended",
                    )
                })
        };
        current_turn()?;
        context.authority.check()?;
        if self.app_control().views().action_approved(
            &context.session,
            &context.agent_id,
            &context.binding,
            &action.name,
        ) {
            return Ok(());
        }
        let shown = serde_json::to_string(input).unwrap_or_default();
        let shown: String = shown.chars().take(2000).collect();
        let interaction = RuntimeInteraction::new(
            format!("app-view-action-{:032x}", rand::random::<u128>()),
            agent.id(),
            RuntimeInteractionKind::Permission,
            RuntimeInteractionLevel::Warning,
            Some(format!("Approve {} in an App view?", action.name)),
            format!(
                "Agent {} asks to run `{}` in the {} view.\nWhy it needs approval: {}\nInput: {shown}",
                agent.agent_ref(),
                action.name,
                context.binding.installation,
                action.approval_reason.as_deref().unwrap_or("the App marked it as needing approval"),
            ),
            vec![
                RuntimeInteractionChoice::new("allow_once", "Allow once", "allow", Some(RuntimeInteractionChoiceStyle::Primary)),
                RuntimeInteractionChoice::new("allow_session", "Allow for session", "allow_session", Some(RuntimeInteractionChoiceStyle::Secondary)),
                RuntimeInteractionChoice::new("deny", "Deny", "deny", Some(RuntimeInteractionChoiceStyle::Danger)),
            ],
            None,
            Some(APPROVAL_TIMEOUT_SEC),
            Some("deny".into()),
        )
        .with_native_origin(self.owned.capture_native_interaction_origin(agent.session_id(), agent.id(), run_id));
        let answer = tokio::select! {
            answer = crate::runtime::native_interaction_bridge::request_provider_native_interaction(
                self, agent.session_id(), interaction, "app_view_action_approval") => {
                answer.map_err(|error| failure("approval_unavailable", error.to_string()))?
            }
            () = context.authority.cancelled() => return Err(app_view_authority::not_granted()),
            never = self.keep_bound_view_leased(context) => match never {},
        };
        if !matches!(
            answer.explicit_choice(),
            Some("allow_once" | "allow_session")
        ) {
            if answer.is_timed_out() || answer.explicit_choice().is_none() {
                return Err(failure(
                    "approval_timed_out",
                    format!(
                        "The approval request for {} timed out before the user answered.",
                        action.name
                    ),
                ));
            }
            return Err(failure(
                "approval_denied",
                format!(
                    "The user did not approve {}. Do not retry it unless they ask.",
                    action.name
                ),
            ));
        }
        current_turn()?;
        context.authority.check()?;
        if answer.explicit_choice() == Some("allow_session") {
            self.app_control().views().approve_action(
                &context.session,
                &context.agent_id,
                &context.binding,
                &action.name,
                context.authority.clone(),
            );
        }
        Ok(())
    }
}

/// A standing call that names no account: the input field the account goes in and the
/// repository whose account the App must name (APPS_V2_CONTRACTS section 9).
fn unpinned_standing_account(
    action: &UiActionDeclaration,
    input: &Value,
) -> Option<(String, String)> {
    let declared = action.standing.as_ref()?;
    match action.standing_use(input)? {
        StandingUse {
            repo,
            account: None,
            ..
        } => Some((declared.account.clone(), repo)),
        _ => None,
    }
}

/// `input` with the account the App named in `answer`; unchanged when it named none.
fn pinned(mut input: Value, field: &str, answer: Result<Value, ViewError>) -> Value {
    match answer {
        Ok(answer) => match answer["account"].as_str().filter(|label| !label.is_empty()) {
            Some(label) => input[field] = json!(label),
            None => tracing::debug!("the App answered no account for a standing call"),
        },
        Err(error) => {
            tracing::debug!(message = %error.message, "the App could not say which account runs a standing call")
        }
    }
    input
}

mod backend;
mod confirmation;
mod remote;

#[cfg(test)]
mod tests;
