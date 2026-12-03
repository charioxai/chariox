//! Protocol 1025 (C0): the runtime tools through which an agent reads and drives the person's open shell. A call
//! goes to the screen the agent names, else the screen the turn's prompt came from, else the only open one. The
//! gates are those of App views without the card: declared in the compiled catalogue, input schema, registered by
//! that screen, then one queue per screen. The agent's Stop withdraws a call; the person's own input never does.

use std::time::Duration;

use chariox_app_package::v2 as declared_actions;
use serde::Deserialize;
use serde_json::{json, Value};

use super::*;
use crate::local::UiActionAgent;
use crate::runtime::ui_surface::{
    self, refusal, UiSurfaceError, UiSurfaces, UiTarget, CALL_DEADLINE, HIGHLIGHT, POINT,
};
use crate::transport::runtime_tools::{RuntimeToolResult, RuntimeToolSpec};

const CLIENTS: &str = "chariox.ui_clients";
const STATE: &str = "chariox.ui_state";
const CATALOG: &str = "chariox.ui_catalog";
const INVOKE: &str = "chariox.ui_invoke";
const POINT_TOOL: &str = "chariox.ui_point";
const HIGHLIGHT_TOOL: &str = "chariox.ui_highlight";
const TOOLS: [&str; 6] = [CLIENTS, STATE, CATALOG, INVOKE, POINT_TOOL, HIGHLIGHT_TOOL];
/// How often a waiting call looks whether the agent's turn was stopped.
const STOP_POLL: Duration = Duration::from_millis(100);

pub(super) fn is_ui_tool(name: &str) -> bool {
    TOOLS.contains(&name)
}

pub(super) fn specs() -> Vec<RuntimeToolSpec> {
    let target = json!({"type": "object", "description": "Which screen: omit for the screen this prompt came from (or the only open one); else by client id, name or kind, as chariox.ui_clients lists them",
        "properties": {"client": {"type": "string"}, "name": {"type": "string"}, "kind": {"type": "string", "enum": ["desktop", "phone", "tablet"]}},
        "additionalProperties": false});
    let control = json!({"type": "string", "description": "A control id (data-ui-action) from chariox.ui_state"});
    vec![
        RuntimeToolSpec {
            name: CLIENTS.into(),
            description: "List the person's open screens (Chariox shell tabs, by client): client id, name, kind, whether this prompt came from it, and which was focused last.".into(),
            input_schema: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        RuntimeToolSpec {
            name: STATE.into(),
            description: "Read a screen's current shell state: windows, desks, dock, agents panel, selection, viewport, theme.".into(),
            input_schema: json!({"type": "object", "properties": {"target": target}, "additionalProperties": false}),
        },
        RuntimeToolSpec {
            name: CATALOG.into(),
            description: "List the shell actions a screen handles (name, description, effect, input schema). Run them with chariox.ui_invoke.".into(),
            input_schema: json!({"type": "object", "properties": {"target": target}, "additionalProperties": false}),
        },
        RuntimeToolSpec {
            name: INVOKE.into(),
            description: "Run one shell action on the person's screen, as the person's own button does; the screen shows your pointer and name. Fails at once when the screen is not open (UI_CLIENT_NOT_OPEN) or the target is ambiguous (AMBIGUOUS_CLIENT): ask the person, never guess.".into(),
            input_schema: json!({"type": "object", "properties": {"target": target, "action": {"type": "string"}, "input": {"type": "object"}}, "required": ["action"], "additionalProperties": false}),
        },
        RuntimeToolSpec {
            name: POINT_TOOL.into(),
            description: "Show your pointer on the person's screen at a control or at x, y, with an optional label. It only shows; it never clicks.".into(),
            input_schema: json!({"type": "object", "properties": {"target": target, "control": control, "x": {"type": "number"}, "y": {"type": "number"},
                "label": {"type": "string", "maxLength": 200}}, "additionalProperties": false}),
        },
        RuntimeToolSpec {
            name: HIGHLIGHT_TOOL.into(),
            description: "Ring one control on the person's screen to show it.".into(),
            input_schema: json!({"type": "object", "properties": {"target": target, "control": control}, "required": ["control"], "additionalProperties": false}),
        },
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetArguments {
    #[serde(default)]
    target: UiTarget,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InvokeArguments {
    #[serde(default)]
    target: UiTarget,
    action: String,
    #[serde(default = "empty_input")]
    input: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PointArguments {
    #[serde(default)]
    target: UiTarget,
    control: Option<String>,
    x: Option<f64>,
    y: Option<f64>,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HighlightArguments {
    #[serde(default)]
    target: UiTarget,
    control: String,
}

fn empty_input() -> Value {
    json!({})
}

#[derive(Clone)]
struct TurnPrompt {
    id: String,
    active: bool,
}

fn stopping(prompt: &crate::session::PromptQueueItem) -> bool {
    matches!(
        prompt.status(),
        crate::session::PromptStatus::Cancelling | crate::session::PromptStatus::Cancelled
    )
}

/// The calling agent and its current turn, fixed when the tool call begins.
struct UiTurn {
    agent: UiActionAgent,
    session_id: String,
    /// The prompt of the turn the call belongs to, and whether it was already the active one.
    prompt: Option<TurnPrompt>,
    origin: Option<String>,
}

fn malformed(error: serde_json::Error) -> UiSurfaceError {
    refusal("invalid_arguments", error.to_string())
}

fn not_available() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "ui.tools",
        message: "the UI tools need one live agent run".into(),
    }
}

/// `{control}` or `{x, y}`, with an optional label: the input the screen gets for `ui.point`.
fn point_input(call: &PointArguments) -> Result<Value, UiSurfaceError> {
    let place = match (&call.control, call.x, call.y) {
        (Some(control), None, None) => json!({"control": control}),
        (None, Some(x), Some(y)) if x.is_finite() && y.is_finite() => json!({"x": x, "y": y}),
        _ => {
            return Err(refusal(
                "invalid_input",
                "point at a control, or at both x and y; not both",
            ))
        }
    };
    let mut input = place;
    if let Some(label) = &call.label {
        input["label"] = json!(label);
    }
    Ok(input)
}

impl KernelRuntimeState {
    pub(crate) fn ui_surfaces(&self) -> &UiSurfaces {
        &self.ui_surfaces
    }

    pub(in crate::runtime::state) async fn ui_tool(
        &self,
        auth_token: &str,
        name: &str,
        arguments: Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let turn = self.ui_turn(auth_token)?;
        let action = match name {
            INVOKE => arguments.get("action").and_then(Value::as_str).unwrap_or("-"),
            POINT_TOOL => POINT,
            HIGHLIGHT_TOOL => HIGHLIGHT,
            _ => "-",
        }
        .to_owned();
        let target = arguments
            .get("target")
            .map_or_else(|| "-".to_owned(), Value::to_string);
        let result = self.run_ui_tool(&turn, name, arguments).await;
        // One line per outcome, codes only: inputs and values stay out of the log.
        crate::logging::info_with_fields(
            "daemon.ui_tools",
            "ui_tool",
            json!({
                "tool": name.trim_start_matches("chariox."),
                "agent": turn.agent.id,
                "action": action,
                "target": target,
                "origin": turn.origin.as_deref().unwrap_or("-"),
                "outcome": result.as_ref().map_or_else(|error| error.code.as_str(), |_| "ok"),
            }),
        );
        Ok(match result {
            Ok(payload) => RuntimeToolResult { ok: true, payload },
            Err(error) => RuntimeToolResult {
                ok: false,
                payload: json!({"ok": false, "code": error.code, "message": error.message}),
            },
        })
    }

    fn ui_turn(&self, auth_token: &str) -> Result<UiTurn, DaemonError> {
        let runs = self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token);
        let [run] = runs.as_slice() else {
            return Err(not_available());
        };
        let agent_id = run.agent_instance_id().ok_or_else(not_available)?;
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        // The turn is the active prompt; while a stopped turn drains or before the kernel adopts the provider's next
        // turn, it is the prompt queued next, which the provider is being given.
        let (active, next) = self
            .owned
            .prompt_state_owner
            .turn_prompts_snapshot(run.session_id(), agent_id);
        let prompt = match (active, next) {
            (Some(active), _) if !stopping(&active) => Some((active, true)),
            (_, Some(next)) => Some((next, false)),
            (Some(active), None) => Some((active, true)),
            (None, None) => None,
        };
        let origin = prompt
            .as_ref()
            .and_then(|(prompt, _)| self.ui_surfaces.origin_client(prompt.source_attachment_id()));
        let actor = crate::session::EnvironmentActor::new(
            crate::session::agent_environment_actor_id(agent_id),
            crate::session::EnvironmentActorKind::Agent,
            agent.alias().unwrap_or(agent_id),
        );
        Ok(UiTurn {
            agent: UiActionAgent {
                id: agent_id.to_owned(),
                name: actor.display_label,
                colour: actor.presentation_color,
            },
            session_id: run.session_id().to_owned(),
            prompt: prompt.map(|(prompt, active)| TurnPrompt {
                id: prompt.id().to_owned(),
                active,
            }),
            origin,
        })
    }

    async fn run_ui_tool(
        &self,
        turn: &UiTurn,
        name: &str,
        arguments: Value,
    ) -> Result<Value, UiSurfaceError> {
        let surfaces = &self.ui_surfaces;
        let origin = turn.origin.as_deref();
        match name {
            CLIENTS => Ok(surfaces.clients(origin)),
            STATE => {
                let call: TargetArguments = serde_json::from_value(arguments).map_err(malformed)?;
                surfaces.state(&surfaces.resolve(&call.target, origin)?)
            }
            CATALOG => {
                let call: TargetArguments = serde_json::from_value(arguments).map_err(malformed)?;
                let registered = surfaces.registrations(&surfaces.resolve(&call.target, origin)?)?;
                Ok(json!({"actions": registered}))
            }
            INVOKE => {
                let call: InvokeArguments = serde_json::from_value(arguments).map_err(malformed)?;
                let declared = declared_actions::find_declared(ui_surface::catalogue(), &call.action)
                    .map_err(|error| refusal(error.code, error.message))?;
                declared_actions::check_input(declared, &call.input)
                    .map_err(|error| refusal(error.code, error.message))?;
                let surface = surfaces.resolve(&call.target, origin)?;
                if surfaces
                    .registrations(&surface)?
                    .iter()
                    .all(|registered| registered.name != call.action)
                {
                    return Err(refusal(
                        "action_not_registered",
                        format!("that screen does not handle {:?}; read chariox.ui_catalog", call.action),
                    ));
                }
                self.ui_call(turn, &surface, &call.action, call.input).await
            }
            POINT_TOOL => {
                let call: PointArguments = serde_json::from_value(arguments).map_err(malformed)?;
                let input = point_input(&call)?;
                let surface = surfaces.resolve(&call.target, origin)?;
                self.ui_call(turn, &surface, POINT, input).await
            }
            _ => {
                let call: HighlightArguments =
                    serde_json::from_value(arguments).map_err(malformed)?;
                let surface = surfaces.resolve(&call.target, origin)?;
                self.ui_call(turn, &surface, HIGHLIGHT, json!({"control": call.control}))
                    .await
            }
        }
    }

    async fn ui_call(
        &self,
        turn: &UiTurn,
        surface: &str,
        action: &str,
        input: Value,
    ) -> Result<Value, UiSurfaceError> {
        // Only a turn can be stopped; a call outside one could never be withdrawn by the agent's Stop.
        let Some(prompt) = turn.prompt.clone() else {
            return Err(refusal(
                "no_active_turn",
                "UI actions run only within a turn of yours; nothing was sent",
            ));
        };
        let value = self
            .ui_surfaces
            .call(
                surface,
                turn.agent.clone(),
                action,
                input,
                CALL_DEADLINE,
                self.ui_turn_stopped(turn, prompt),
            )
            .await?;
        Ok(json!({"ok": true, "value": value}))
    }

    /// Resolves once the turn the call belongs to is stopped or over. A queued turn prompt may be promoted under a
    /// new id; the call then follows the prompt that became active.
    async fn ui_turn_stopped(&self, turn: &UiTurn, mut prompt: TurnPrompt) {
        loop {
            tokio::time::sleep(STOP_POLL).await;
            let (active, next) = self
                .owned
                .prompt_state_owner
                .turn_prompts_snapshot(&turn.session_id, &turn.agent.id);
            match active {
                Some(active) if prompt.active => {
                    if active.id() != prompt.id || stopping(&active) {
                        return;
                    }
                }
                // The stopped turn before it still drains.
                Some(active) if stopping(&active) => {}
                Some(active) => {
                    prompt = TurnPrompt {
                        id: active.id().to_owned(),
                        active: true,
                    };
                }
                None if prompt.active || next.is_none() => return,
                None => {}
            }
        }
    }
}
