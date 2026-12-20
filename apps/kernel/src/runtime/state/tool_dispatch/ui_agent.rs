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
    self, refusal, UiAudience, UiClient, UiSurfaceError, UiSurfaces, UiTarget, CALL_DEADLINE,
    HIGHLIGHT, POINT,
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
            description: "List shell/App actions a screen handles (open/drive Chariox Apps: Camera, Mail, Browser, Store, Messages, Phone, Files, installed Apps). Run via chariox.ui_invoke.".into(),
            input_schema: json!({"type": "object", "properties": {"target": target}, "additionalProperties": false}),
        },
        RuntimeToolSpec {
            name: INVOKE.into(),
            description: "Run a shell/App action on screen (open/drive Chariox Apps: Camera, Mail, Browser, Store, Messages, Phone, Files); shows pointer/name. Fails if closed (UI_CLIENT_NOT_OPEN) or ambiguous (AMBIGUOUS_CLIENT), ask.".into(),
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

/// `app.open` naming a page: the kernel opens it, not the screen (row 1372).
fn opens_a_page(name: &str, arguments: &Value) -> bool {
    name == INVOKE && arguments["action"] == "app.open" && arguments["input"].get("url").is_some()
}

fn page_input() -> UiSurfaceError {
    refusal(
        "invalid_input",
        "a page opens in the Browser: input is {\"app\": \"browser\", \"url\": \"https://...\"}",
    )
}

fn empty_input() -> Value {
    json!({})
}

/// Where the agent's turns stand when a tool call begins.
enum TurnState {
    /// The call belongs to this active prompt's turn.
    Active(String),
    /// The active prompt was stopped and still drains. The kernel makes the next prompt active before it writes it to
    /// the provider, and a Stop restarts the provider's process, so a call now is a late one of the stopped turn.
    Between,
    None,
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
    state: TurnState,
    /// For reads: the active turn's sender, or between turns the sender of the prompt queued next.
    origin: Option<UiClient>,
    /// The person whose screens the turn sees and drives: the sender's, or with no sender the Room's owner.
    person: Option<String>,
}

fn stopped_turn() -> UiSurfaceError {
    refusal(
        "CANCELLED",
        "your turn was stopped; this call belongs to it and was not sent",
    )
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
            INVOKE => arguments
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("-"),
            POINT_TOOL => POINT,
            HIGHLIGHT_TOOL => HIGHLIGHT,
            _ => "-",
        }
        .to_owned();
        let target = arguments
            .get("target")
            .map_or_else(|| "-".to_owned(), Value::to_string);
        let result = if opens_a_page(name, &arguments) {
            self.open_page_for_person(auth_token, &turn, arguments)
                .await
        } else {
            self.run_ui_tool(&turn, name, arguments).await
        };
        // One line per outcome, codes only: inputs and values stay out of the log.
        crate::logging::info_with_fields(
            "daemon.ui_tools",
            "ui_tool",
            json!({
                "tool": name.trim_start_matches("chariox."),
                "agent": turn.agent.id,
                "action": action,
                "target": target,
                "origin": turn.origin.as_ref().map_or("-", |origin| origin.id.as_str()),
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

    /// Row 1372: `app.open` with a `url` asks for a page, not just the Browser window. The screen's `app.open`
    /// opens the window only, so the kernel browser opens the page (in front, for the Assistant, which also shows
    /// the Browser) and the answer is the tab it opened, or why it did not: never a window that only looks right.
    async fn open_page_for_person(
        &self,
        auth_token: &str,
        turn: &UiTurn,
        arguments: Value,
    ) -> Result<Value, UiSurfaceError> {
        let call: InvokeArguments = serde_json::from_value(arguments).map_err(malformed)?;
        let input = call.input.as_object().map_or(0, serde_json::Map::len);
        let Some(url) = call.input["url"].as_str().filter(|_| input == 2) else {
            return Err(page_input());
        };
        if !url::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https")) {
            return Err(refusal(
                "invalid_input",
                "a page for the person is an http or https address",
            ));
        }
        if call.input["app"] != "browser" {
            return Err(page_input());
        }
        if call.target.named() {
            return Err(refusal(
                "invalid_input",
                "a page opens on the screen this prompt came from; leave out target",
            ));
        }
        self.acting_turn(turn)?;
        let assistant = self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token)
            .iter()
            .any(|run| run.is_assistant());
        if !assistant {
            return Err(refusal(
                "invalid_input",
                "only the person's Assistant opens a page in their Browser; a Room agent browses with chariox.kernel_browser in its Room",
            ));
        }
        let not_opened = |reason: String| {
            refusal(
                "page_not_opened",
                format!("the Browser did not open {url}: {reason}"),
            )
        };
        let load = Box::pin(self.dispatch_authenticated_runtime_tool_call(
            auth_token,
            "chariox.load_kernel_browser",
            json!({}),
        ))
        .await
        .map_err(|error| not_opened(error.to_string()))?;
        if !load.ok {
            return Err(not_opened(load.payload.to_string()));
        }
        let opened = Box::pin(self.dispatch_authenticated_runtime_tool_call(
            auth_token,
            "chariox.kernel_browser",
            json!({"command": {"op": "open", "url": url}}),
        ))
        .await
        .map_err(|error| not_opened(error.to_string()))?;
        if !opened.ok {
            return Err(not_opened(opened.payload.to_string()));
        }
        if opened.payload["shown_on_screen"] != true {
            return Err(refusal(
                "UI_CLIENT_NOT_OPEN",
                format!(
                    "{url} loaded in the Browser, but no screen of the person is open to show it"
                ),
            ));
        }
        Ok(json!({"ok": true, "value": opened.payload}))
    }

    /// The person's Assistant opened a page in the Browser: the page loads in a background tab, so the same turn
    /// shows the Browser on the screen the prompt came from, once per turn. `None` when the caller is no
    /// Assistant (a Room agent's browser belongs to its Room and never opens a window). `Some(false)` when
    /// the turn has no open screen to show it on: the open itself is never refused for that.
    pub(in crate::runtime::state) async fn show_browser_for_assistant_open(
        &self,
        auth_token: &str,
    ) -> Option<bool> {
        let runs = self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token);
        let [run] = runs.as_slice() else {
            return None;
        };
        if !run.is_assistant() {
            return None;
        }
        let Ok(turn) = self.ui_turn(auth_token) else {
            return Some(false);
        };
        let Ok(prompt) = self.acting_turn(&turn) else {
            return Some(false);
        };
        if let Some(shown) = self.ui_surfaces.browser_shown_in(&prompt) {
            return Some(shown);
        }
        let shown = self
            .run_ui_tool(
                &turn,
                INVOKE,
                json!({"action": "app.open", "input": {"app": "browser"}}),
            )
            .await;
        crate::logging::info_with_fields(
            "daemon.ui_tools",
            "assistant_browser_shown",
            json!({
                "agent": turn.agent.id,
                "outcome": shown.as_ref().map_or_else(|error| error.code.as_str(), |_| "ok"),
            }),
        );
        let shown = shown.is_ok();
        self.ui_surfaces.note_browser_shown(&prompt, shown);
        Some(shown)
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
        let (active, next) = self
            .owned
            .prompt_state_owner
            .turn_prompts_snapshot(run.session_id(), agent_id);
        let (state, sender) = match (active, next) {
            (Some(active), _) if !stopping(&active) => {
                (TurnState::Active(active.id().to_owned()), Some(active))
            }
            // Only a Stop makes a turn stopping; its late calls are withdrawn.
            (Some(active), next) => (TurnState::Between, next.or(Some(active))),
            // No turn of the kernel's (a provider's own turn, say): reads still see the sender of the prompt queued next.
            (None, next) => (TurnState::None, next),
        };
        let origin = sender.and_then(|prompt| {
            self.ui_surfaces
                .origin_client(prompt.source_attachment_id())
        });
        let person = match &origin {
            Some(origin) => Some(origin.person.clone()),
            None => self
                .owned
                .session_store
                .session_owner_user_id(run.session_id()),
        };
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
            state,
            origin,
            person,
        })
    }

    async fn run_ui_tool(
        &self,
        turn: &UiTurn,
        name: &str,
        arguments: Value,
    ) -> Result<Value, UiSurfaceError> {
        let surfaces = &self.ui_surfaces;
        // The enrolled owner and the `local` owner of a Room made before enrollment are one person.
        let persons_screen = |person: &str| {
            turn.person
                .as_deref()
                .is_some_and(|turns_person| self.same_owner(person, turns_person))
        };
        let audience = UiAudience {
            origin: turn.origin.as_ref(),
            person: &persons_screen,
        };
        match name {
            CLIENTS => Ok(surfaces.clients(&audience)),
            STATE => {
                let call: TargetArguments = serde_json::from_value(arguments).map_err(malformed)?;
                surfaces.state(&surfaces.resolve(&call.target, &audience)?)
            }
            CATALOG => {
                let call: TargetArguments = serde_json::from_value(arguments).map_err(malformed)?;
                let registered =
                    surfaces.registrations(&surfaces.resolve(&call.target, &audience)?)?;
                Ok(json!({"actions": registered}))
            }
            INVOKE => {
                let call: InvokeArguments = serde_json::from_value(arguments).map_err(malformed)?;
                let declared =
                    declared_actions::find_declared(ui_surface::catalogue(), &call.action)
                        .map_err(|error| refusal(error.code, error.message))?;
                declared_actions::check_input(declared, &call.input)
                    .map_err(|error| refusal(error.code, error.message))?;
                let prompt = self.acting_turn(turn)?;
                let surface = surfaces.resolve(&call.target, &audience)?;
                if surfaces
                    .registrations(&surface)?
                    .iter()
                    .all(|registered| registered.name != call.action)
                {
                    return Err(refusal(
                        "action_not_registered",
                        format!(
                            "that screen does not handle {:?}; read chariox.ui_catalog",
                            call.action
                        ),
                    ));
                }
                self.ui_call(turn, &prompt, &surface, &call.action, call.input)
                    .await
            }
            POINT_TOOL => {
                let call: PointArguments = serde_json::from_value(arguments).map_err(malformed)?;
                let input = point_input(&call)?;
                let prompt = self.acting_turn(turn)?;
                let surface = surfaces.resolve(&call.target, &audience)?;
                self.ui_call(turn, &prompt, &surface, POINT, input).await
            }
            _ => {
                let call: HighlightArguments =
                    serde_json::from_value(arguments).map_err(malformed)?;
                let prompt = self.acting_turn(turn)?;
                let surface = surfaces.resolve(&call.target, &audience)?;
                self.ui_call(
                    turn,
                    &prompt,
                    &surface,
                    HIGHLIGHT,
                    json!({"control": call.control}),
                )
                .await
            }
        }
    }

    /// The active prompt an acting call belongs to; its sender is the turn's origin. A late call of a stopped turn
    /// was withdrawn by the Stop (`CANCELLED`) and is never sent, whatever turn comes next.
    fn acting_turn(&self, turn: &UiTurn) -> Result<String, UiSurfaceError> {
        match &turn.state {
            TurnState::Active(prompt) => Ok(prompt.clone()),
            TurnState::Between => Err(stopped_turn()),
            TurnState::None => Err(refusal(
                "no_active_turn",
                "UI actions run only within a turn of yours; nothing was sent",
            )),
        }
    }

    async fn ui_call(
        &self,
        turn: &UiTurn,
        prompt: &str,
        surface: &str,
        action: &str,
        input: Value,
    ) -> Result<Value, UiSurfaceError> {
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

    /// Resolves once the call's turn is stopped or over; it looks at once, then every `STOP_POLL`.
    async fn ui_turn_stopped(&self, turn: &UiTurn, prompt: &str) {
        loop {
            let (active, _) = self
                .owned
                .prompt_state_owner
                .turn_prompts_snapshot(&turn.session_id, &turn.agent.id);
            if active.is_none_or(|active| active.id() != prompt || stopping(&active)) {
                return;
            }
            tokio::time::sleep(STOP_POLL).await;
        }
    }
}
