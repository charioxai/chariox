// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Protocol 1025 (C0): the runtime tools through which an agent reads and drives the person's open shell. A call
//! goes to the screen the agent names, else the screen the turn's prompt came from, else the only open one. The
//! gates are those of App views without the card: declared in the compiled catalogue, input schema, registered by
//! that screen, then one queue per screen. The agent's Stop withdraws a call; the person's own input never does.

#[path = "ui_batch.rs"]
mod batch;
#[path = "ui_catalog.rs"]
mod catalog;

use std::time::Duration;

use chariox_app_package::v2 as declared_actions;
use chariox_app_package::v2::UiActionDeclaration;
use serde::Deserialize;
use serde_json::{json, Value};

use super::*;
use crate::local::UiActionAgent;
use crate::runtime::ui_surface::{
    self, refusal, UiAudience, UiClient, UiSurfaceError, UiSurfaces, UiTarget, CALL_DEADLINE,
    CHANGES_MAX_WAIT_MS, HIGHLIGHT, POINT,
};
use crate::transport::runtime_tools::{RuntimeToolResult, RuntimeToolSpec};

const CLIENTS: &str = "chariox.ui_clients";
const STATE: &str = "chariox.ui_state";
const CHANGES: &str = "chariox.ui_changes";
const CATALOG: &str = "chariox.ui_catalog";
const INVOKE: &str = "chariox.ui_invoke";
const POINT_TOOL: &str = "chariox.ui_point";
const HIGHLIGHT_TOOL: &str = "chariox.ui_highlight";
const BATCH: &str = "chariox.ui_batch";
const TOOLS: [&str; 6] = [CLIENTS, STATE, CATALOG, INVOKE, POINT_TOOL, HIGHLIGHT_TOOL];
const LABEL_MAX_CHARS: usize = 200;
/// How often a waiting call looks whether the agent's turn was stopped.
const STOP_POLL: Duration = Duration::from_millis(100);
/// Row 2493: how long a page opened for the person while the phone is locked waits for unlock.
const PENDING_PERSON_PAGE_TTL: Duration = Duration::from_secs(15 * 60);
/// Best-effort deadline for revealing a deferred page on the newly unlocked screen.
const PENDING_PERSON_PAGE_DEADLINE: Duration = Duration::from_secs(5);

pub fn is_ui_tool(name: &str) -> bool {
    TOOLS.contains(&name)
}

fn strip_ui_subcommand<'a>(raw: &'a str, subcommand: &str) -> Option<&'a str> {
    let after_ui = raw.trim_start().strip_prefix("ui")?;
    if !after_ui.starts_with(char::is_whitespace) {
        return None;
    }
    let after_sub = after_ui.trim_start().strip_prefix(subcommand)?;
    if after_sub.is_empty() || after_sub.starts_with(char::is_whitespace) {
        Some(after_sub.trim())
    } else {
        None
    }
}

fn unquote_single_quoted_json(raw: &str) -> Result<String, DaemonError> {
    let inner = raw
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "ui",
            message: "unterminated single-quoted JSON argument".into(),
        })?;
    let mut out = String::with_capacity(inner.len());
    let mut rest = inner;
    while let Some(idx) = rest.find('\'') {
        out.push_str(&rest[..idx]);
        if let Some(after_escape) = rest[idx..].strip_prefix(r#"'\''"#) {
            out.push('\'');
            rest = after_escape;
        } else {
            return Err(DaemonError::LocalTransport {
                operation: "ui",
                message: "unbalanced single quotes in JSON argument; pass raw JSON (`ui batch {...}`) or escape apostrophes as `'\\''`".into(),
            });
        }
    }
    out.push_str(rest);
    Ok(out)
}

/// Rows 883/908: `ui <changes|batch> '<json>'` (or raw `ui <changes|batch> {...}`) for
/// `chariox.room.run_command`, keeping both off every provider's tool catalog. Returns `None`
/// when the command is not in the `ui` family.
pub fn ui_command(
    raw_command: &str,
    tokens: &[String],
) -> Option<Result<(&'static str, Value), DaemonError>> {
    if tokens.first().map(String::as_str) != Some("ui") {
        return None;
    }
    let (subcommand, tool) = match tokens.get(1).map(String::as_str) {
        Some("changes") => ("changes", CHANGES),
        Some("batch") => ("batch", BATCH),
        _ => {
            return Some(Err(DaemonError::LocalTransport {
                operation: "ui",
                message:
                    "usage: ui <changes|batch> '<json>'; chariox.commands.docs \"ui changes\" lists them"
                        .into(),
            }));
        }
    };
    let usage = || {
        DaemonError::LocalTransport {
        operation: "ui",
        message: format!(
            "usage: ui {subcommand} '<json>'; chariox.commands.docs \"ui {subcommand}\" describes it"
        ),
    }
    };
    let raw_arg = match strip_ui_subcommand(raw_command, subcommand) {
        Some(arg) if !arg.is_empty() => arg,
        _ => return Some(Err(usage())),
    };
    let json_text: std::borrow::Cow<'_, str> = if raw_arg.starts_with('{') {
        std::borrow::Cow::Borrowed(raw_arg)
    } else if raw_arg.starts_with('\'') {
        match unquote_single_quoted_json(raw_arg) {
            Ok(unquoted) => std::borrow::Cow::Owned(unquoted),
            Err(error) => return Some(Err(error)),
        }
    } else if tokens.len() == 3 {
        std::borrow::Cow::Borrowed(tokens[2].as_str())
    } else {
        return Some(Err(usage()));
    };
    let parsed = serde_json::from_str::<serde_json::Map<String, Value>>(&json_text)
        .map(Value::Object)
        .map_err(|error| DaemonError::LocalTransport {
            operation: "ui",
            message: format!("the arguments must be one JSON object: {error}"),
        });
    Some(parsed.map(|args| (tool, args)))
}

pub fn specs() -> Vec<RuntimeToolSpec> {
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
            description: "List shell/App actions a screen handles (open/drive Chariox Apps: Camera, Mail, Browser, Store, Messages, Phone, Files, installed Apps). Filter by action, prefix, or query for full inputSchema; omit filters for compact overview or paginate with cursor/limit. Run via chariox.ui_invoke. Opening \"phone\" only shows the Phone app; placing a phone call uses chariox.call.request (or chariox.call.place).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "target": target,
                    "action": {"type": "string", "description": "Exact action name (e.g. app.open_installed)"},
                    "prefix": {"type": "string", "description": "Action family prefix (e.g. app, room, files)"},
                    "query": {"type": "string", "description": "Case-insensitive search in action name and description"},
                    "include_schemas": {"type": "boolean", "description": "Include full inputSchema (paged under 64 KiB) or compact params"},
                    "cursor": {"type": "integer", "minimum": 0, "description": "0-based offset from previous next_cursor"},
                    "limit": {"type": "integer", "minimum": 1, "description": "Maximum actions to return on this page"}
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: INVOKE.into(),
            description: "Run a shell/App action on screen (open/drive Chariox Apps: Camera, Mail, Browser, Store, Messages, Phone, Files); shows pointer/name. app.open with \"phone\" only opens the Phone screen and never dials a call — to place any phone call, call chariox.call.request (or chariox.call.place) instead. Fails if closed (UI_CLIENT_NOT_OPEN) or ambiguous (AMBIGUOUS_CLIENT), ask.".into(),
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
struct ChangesArguments {
    #[serde(default)]
    target: UiTarget,
    since: u64,
    #[serde(default)]
    wait_ms: u64,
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

fn answered(value: Value) -> Value {
    json!({"ok": true, "value": value})
}

fn refused(error: &UiSurfaceError) -> RuntimeToolResult {
    RuntimeToolResult {
        ok: false,
        payload: json!({"ok": false, "code": error.code, "message": error.message}),
    }
}

fn logged_target(arguments: &Value) -> String {
    arguments
        .get("target")
        .map_or_else(|| "-".to_owned(), Value::to_string)
}

/// One line per outcome, codes only: inputs and values stay out of the log.
fn log_ui_tool(turn: &UiTurn, tool: &str, action: &str, target: &str, outcome: &str) {
    crate::logging::info_with_fields(
        "daemon.ui_tools",
        "ui_tool",
        json!({
            "tool": tool.trim_start_matches("chariox."),
            "agent": turn.agent.id,
            "action": action,
            "target": target,
            "origin": turn.origin.as_ref().map_or("-", |origin| origin.id.as_str()),
            "outcome": outcome,
        }),
    );
}

/// A click on "Run on a VM" is the person's own order: the machine is paid for without the owner's card.
/// An agent orders with its own tool, where that card or the owner's limits for ordering without asking decide.
const VM_FOR_A_WAITING_COMMAND: &str = "Only the person can move a waiting command to a paid VM with this button. To ask for a machine yourself, use chariox.machines.acquire; when you hold it, start the command there with chariox.jobs.run and its allocation_ref as machine. The command keeps waiting here until you cancel it.";

/// `app.open_installed` takes the installed App's name, app_id, or installation_id in `app`.
/// Normalize common aliases (`app_id`, `name`, `installation_id`) onto `app` so callers that pass
/// those keys succeed without failing schema checks, and give a clear refusal naming `app` otherwise.
fn normalize_open_installed_input(action: &str, mut input: Value) -> Value {
    if action != "app.open_installed" {
        return input;
    }
    if let Some(map) = input.as_object_mut() {
        if !map.contains_key("app") {
            let alias = ["app_id", "name", "installation_id"]
                .into_iter()
                .find(|key| {
                    map.get(*key)
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                });
            if let Some(key) = alias {
                if let Some(value) = map.remove(key) {
                    map.insert("app".into(), value);
                }
            }
        }
    }
    input
}

/// The gates before the turn and the screen: the action is declared in the compiled catalogue,
/// which holds none that is the person's alone, and its input is one the declared schema takes.
fn declared_input(action: &str, input: &Value) -> Result<(), UiSurfaceError> {
    if ui_surface::is_person_only_ui_action(action) {
        return Err(refusal(
            "person_only",
            format!("action {action:?} requires the person's decision and cannot run as a shell UI action"),
        ));
    }
    if action == "room.job" && input["action"] == "run_remotely" {
        return Err(refusal("person_only", VM_FOR_A_WAITING_COMMAND));
    }
    let declared = declared_actions::find_declared(ui_surface::catalogue(), action)
        .map_err(|error| refusal(error.code, error.message))?;
    declared_actions::check_input(declared, input).map_err(|error| {
        if action == "app.open_installed" && error.code == "invalid_input" {
            refusal(
                "invalid_input",
                format!(
                    "{} — pass \"app\" with the installed App's name, app_id, or installation_id (for example {{\"app\": \"Sheets\"}} or {{\"app\": \"com.chariox.univer\"}})",
                    error.message
                ),
            )
        } else {
            refusal(error.code, error.message)
        }
    })?;
    Ok(())
}

/// The last gate: the screen registered the action.
fn registered(registrations: &[UiActionDeclaration], action: &str) -> Result<(), UiSurfaceError> {
    if registrations
        .iter()
        .all(|registered| registered.name != action)
    {
        return Err(refusal(
            "action_not_registered",
            format!("that screen does not handle {action:?}; read chariox.ui_catalog"),
        ));
    }
    Ok(())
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
        if label.chars().count() > LABEL_MAX_CHARS {
            return Err(refusal(
                "invalid_input",
                format!("label must be at most {LABEL_MAX_CHARS} characters"),
            ));
        }
        input["label"] = json!(label);
    }
    Ok(input)
}

impl KernelRuntimeState {
    pub fn ui_surfaces(&self) -> &UiSurfaces {
        &self.ui_surfaces
    }

    pub async fn ui_tool(
        &self,
        auth_token: &str,
        name: &str,
        arguments: Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let turn = self.ui_turn(auth_token)?;
        Ok(self
            .ui_tool_with_turn(Some(auth_token), &turn, name, arguments)
            .await)
    }

    pub async fn ui_room_command(
        &self,
        session_id: &str,
        agent_id: &str,
        name: &str,
        arguments: Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let turn = self.ui_turn_for(session_id, agent_id)?;
        Ok(self.ui_tool_with_turn(None, &turn, name, arguments).await)
    }

    async fn ui_tool_with_turn(
        &self,
        auth_token: Option<&str>,
        turn: &UiTurn,
        name: &str,
        arguments: Value,
    ) -> RuntimeToolResult {
        if name == BATCH {
            return self.ui_batch(turn, arguments).await;
        }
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
        let target = logged_target(&arguments);
        let result = if let Some(auth_token) = auth_token.filter(|_| opens_a_page(name, &arguments))
        {
            self.open_page_for_person(auth_token, turn, arguments).await
        } else {
            self.run_ui_tool(turn, name, arguments, true).await
        };
        log_ui_tool(
            turn,
            name,
            &action,
            &target,
            result
                .as_ref()
                .map_or_else(|error| error.code.as_str(), |_| "ok"),
        );
        match result {
            Ok(payload) => RuntimeToolResult { ok: true, payload },
            Err(error) => refused(&error),
        }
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
        let surface_rx = self.ui_surfaces.subscribe_registered();
        let lock_rx = self.device_services().subscribe_lock_changes();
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
            let persons_screen = |person: &str| self.turns_person(turn, person);
            let audience = UiAudience {
                origin: turn.origin.as_ref(),
                person: &persons_screen,
            };
            if let Err(err) = self.ui_surfaces.resolve(&UiTarget::default(), &audience) {
                if matches!(
                    err.code.as_str(),
                    "UI_CLIENT_VERSION_MISMATCH" | "UI_CLIENT_OUTDATED"
                ) {
                    return Err(err);
                }
            }
            let tab_id = opened
                .payload
                .get("tab_id")
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .map(str::to_owned);
            // Row 2493: an earlier own-work browser open while locked may have cached
            // `browser_shown_in(&prompt) == Some(false)` for this turn. Always attempt to show
            // the explicitly requested person page on a live screen before falling back or failing.
            if let (Some(owner), Some(tab_id)) = (turn.person.clone(), tab_id) {
                if self
                    .try_show_person_tab_now(&owner, turn.origin.as_ref(), &turn.agent, &tab_id)
                    .await
                {
                    if let Ok(prompt) = self.acting_turn(turn) {
                        self.ui_surfaces.note_browser_shown(&prompt, true);
                    }
                    let mut payload = opened.payload;
                    if let Some(object) = payload.as_object_mut() {
                        object.insert("shown_on_screen".into(), Value::Bool(true));
                    }
                    return Ok(json!({"ok": true, "value": payload}));
                }
                if self.remote_phone_guarded(&turn.session_id, &turn.agent.id) {
                    return Err(refusal("phone_locked", "Open the page on the phone."));
                }
                if self.device_services().is_locked() {
                    self.schedule_person_page_on_unlock(
                        owner,
                        turn.origin.clone(),
                        turn.agent.clone(),
                        tab_id,
                        surface_rx,
                        lock_rx,
                    );
                    let mut payload = opened.payload;
                    if let Some(object) = payload.as_object_mut() {
                        object.insert("will_show_on_unlock".into(), Value::Bool(true));
                    }
                    return Ok(json!({"ok": true, "value": payload}));
                }
            }
            return Err(refusal(
                "UI_CLIENT_NOT_OPEN",
                format!(
                    "{url} loaded in the Browser, but no screen of the person is open to show it"
                ),
            ));
        }
        Ok(json!({"ok": true, "value": opened.payload}))
    }

    async fn try_show_person_tab_now(
        &self,
        owner: &str,
        origin: Option<&UiClient>,
        agent: &UiActionAgent,
        tab_id: &str,
    ) -> bool {
        let persons_screen = |person: &str| self.same_owner(person, owner);
        let audience = UiAudience {
            origin,
            person: &persons_screen,
        };
        let Ok(surface_id) = self.ui_surfaces.resolve(&UiTarget::default(), &audience) else {
            return false;
        };
        let Ok(registered) = self.ui_surfaces.registrations(&surface_id) else {
            return false;
        };
        let (action, input) = if registered
            .iter()
            .any(|decl| decl.name == "browser.tab_show")
        {
            let daemon_id = self.owned.config_projection.snapshot().daemon_id;
            let input = if daemon_id.trim().is_empty() {
                json!({ "tab_id": tab_id })
            } else {
                json!({ "tab_id": tab_id, "machine": daemon_id })
            };
            ("browser.tab_show", input)
        } else if registered.iter().any(|decl| decl.name == "app.open") {
            ("app.open", json!({ "app": "browser" }))
        } else {
            return false;
        };
        self.ui_surfaces
            .call(
                &surface_id,
                agent.clone(),
                action,
                input,
                PENDING_PERSON_PAGE_DEADLINE,
                std::future::pending(),
            )
            .await
            .is_ok()
    }

    async fn try_show_person_action_now(
        &self,
        owner: &str,
        origin: Option<&UiClient>,
        agent: &UiActionAgent,
        action: &str,
        input: Value,
    ) -> bool {
        let persons_screen = |person: &str| self.same_owner(person, owner);
        let audience = UiAudience {
            origin,
            person: &persons_screen,
        };
        let Ok(surface_id) = self.ui_surfaces.resolve(&UiTarget::default(), &audience) else {
            return false;
        };
        let Ok(registered_actions) = self.ui_surfaces.registrations(&surface_id) else {
            return false;
        };
        if !registered_actions.iter().any(|decl| decl.name == action) {
            return false;
        }
        self.ui_surfaces
            .call(
                &surface_id,
                agent.clone(),
                action,
                input,
                PENDING_PERSON_PAGE_DEADLINE,
                std::future::pending(),
            )
            .await
            .is_ok()
    }

    /// Row 2493 / Row 3425: remembers the latest `app.open` / `app.open_installed` action
    /// requested for the person while the phone is locked and opens it ONCE when the person
    /// unlocks and their screen registers.
    #[allow(clippy::too_many_arguments)]
    fn schedule_person_action_on_unlock(
        &self,
        owner: String,
        origin: Option<UiClient>,
        agent: UiActionAgent,
        action: String,
        input: Value,
        mut surface_rx: tokio::sync::watch::Receiver<u64>,
        mut lock_rx: tokio::sync::watch::Receiver<bool>,
    ) {
        static NEXT_ACTION_REVEAL_ID: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1 << 60);
        let reveal_id = NEXT_ACTION_REVEAL_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let state = self.clone();
        let owner_key = self.provider_account_authority_owner_user_id(&owner);
        let owner_slot = owner_key.clone();
        let handle = tokio::spawn(async move {
            let reveal = async {
                loop {
                    if !state.device_services().is_locked()
                        && state
                            .try_show_person_action_now(
                                &owner,
                                origin.as_ref(),
                                &agent,
                                &action,
                                input.clone(),
                            )
                            .await
                    {
                        break;
                    }
                    tokio::select! {
                        changed = surface_rx.changed() => {
                            if changed.is_err() {
                                break;
                            }
                        }
                        changed = lock_rx.changed() => {
                            if changed.is_err() {
                                break;
                            }
                        }
                    }
                }
            };
            let _ = tokio::time::timeout(PENDING_PERSON_PAGE_TTL, reveal).await;
            let mut slots = state
                .pending_person_pages
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if slots
                .get(&owner_slot)
                .is_some_and(|(id, _)| *id == reveal_id)
            {
                slots.remove(&owner_slot);
            }
        });
        let abort_handle = handle.abort_handle();
        let mut slots = self
            .pending_person_pages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, previous)) = slots.insert(owner_key, (reveal_id, abort_handle)) {
            previous.abort();
        }
    }

    /// Row 2493: remembers the latest page explicitly opened for the person while the phone is
    /// locked and brings that exact Browser tab forward ONCE when the person unlocks and their
    /// screen registers. Pages the assistant opened for its own work never call this.
    fn schedule_person_page_on_unlock(
        &self,
        owner: String,
        origin: Option<UiClient>,
        agent: UiActionAgent,
        tab_id: String,
        mut surface_rx: tokio::sync::watch::Receiver<u64>,
        mut lock_rx: tokio::sync::watch::Receiver<bool>,
    ) {
        static NEXT_REVEAL_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let reveal_id = NEXT_REVEAL_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let state = self.clone();
        let owner_key = self.provider_account_authority_owner_user_id(&owner);
        let owner_slot = owner_key.clone();
        let handle = tokio::spawn(async move {
            let reveal = async {
                loop {
                    if matches!(
                        state.look_at_oauth_tab(&owner_slot, &tab_id).await,
                        crate::runtime::state::app_oauth_presentation::OAuthTabLook::Closed
                    ) {
                        break;
                    }
                    if state
                        .try_show_person_tab_now(&owner, origin.as_ref(), &agent, &tab_id)
                        .await
                    {
                        break;
                    }
                    tokio::select! {
                        changed = surface_rx.changed() => {
                            if changed.is_err() {
                                break;
                            }
                        }
                        changed = lock_rx.changed() => {
                            if changed.is_err() {
                                break;
                            }
                        }
                    }
                }
            };
            let _ = tokio::time::timeout(PENDING_PERSON_PAGE_TTL, reveal).await;
            let mut slots = state
                .pending_person_pages
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if slots
                .get(&owner_slot)
                .is_some_and(|(id, _)| *id == reveal_id)
            {
                slots.remove(&owner_slot);
            }
        });
        let abort_handle = handle.abort_handle();
        let mut slots = self
            .pending_person_pages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, previous)) = slots.insert(owner_key, (reveal_id, abort_handle)) {
            previous.abort();
        }
    }

    /// The person's Assistant opened a page in the Browser: the page loads in a background tab, so the same turn
    /// shows the Browser on the screen the prompt came from, once per turn. `None` when the caller is no
    /// Assistant (a Room agent's browser belongs to its Room and never opens a window). `Some(false)` when
    /// the turn has no open screen to show it on: the open itself is never refused for that.
    pub async fn show_browser_for_assistant_open(&self, auth_token: &str) -> Option<bool> {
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
                false,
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
        self.ui_turn_for(run.session_id(), agent_id)
    }

    fn ui_turn_for(&self, session_id: &str, agent_id: &str) -> Result<UiTurn, DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let (active, next) = self
            .owned
            .prompt_state_owner
            .turn_prompts_snapshot(session_id, agent_id);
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
            None => self.owned.session_store.session_owner_user_id(session_id),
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
            session_id: session_id.to_owned(),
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
        allow_defer_on_lock: bool,
    ) -> Result<Value, UiSurfaceError> {
        let surfaces = &self.ui_surfaces;
        let persons_screen = |person: &str| self.turns_person(turn, person);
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
            CHANGES => {
                let call: ChangesArguments =
                    serde_json::from_value(arguments).map_err(malformed)?;
                if call.wait_ms > CHANGES_MAX_WAIT_MS {
                    return Err(refusal(
                        "invalid_arguments",
                        format!("wait_ms must be at most {CHANGES_MAX_WAIT_MS}"),
                    ));
                }
                let surface = surfaces.resolve(&call.target, &audience)?;
                let wait = Duration::from_millis(call.wait_ms);
                match &turn.state {
                    TurnState::Active(prompt) => {
                        surfaces
                            .changes(
                                &surface,
                                call.since,
                                wait,
                                self.ui_turn_stopped(turn, prompt),
                            )
                            .await
                    }
                    TurnState::Between => Err(stopped_turn()),
                    TurnState::None => {
                        surfaces
                            .changes(&surface, call.since, wait, std::future::pending())
                            .await
                    }
                }
            }
            CATALOG => {
                let call: catalog::CatalogArguments =
                    serde_json::from_value(arguments).map_err(malformed)?;
                let registered =
                    surfaces.registrations(&surfaces.resolve(&call.target, &audience)?)?;
                catalog::render_catalog(&registered, &call)
            }
            INVOKE => {
                let call: InvokeArguments = serde_json::from_value(arguments).map_err(malformed)?;
                let input = normalize_open_installed_input(&call.action, call.input);
                declared_input(&call.action, &input)?;
                let prompt = self.acting_turn(turn)?;
                let surface = match surfaces.resolve(&call.target, &audience) {
                    Ok(surface) => surface,
                    Err(err)
                        if allow_defer_on_lock
                            && err.code == "UI_CLIENT_NOT_OPEN"
                            && !call.target.named()
                            && matches!(
                                call.action.as_str(),
                                "app.open" | "app.open_installed"
                            )
                            && self.device_services().is_locked() =>
                    {
                        if self.remote_phone_guarded(&turn.session_id, &turn.agent.id) {
                            return Err(refusal("phone_locked", "Open it on the phone."));
                        }
                        let owner_allowed = turn
                            .person
                            .as_deref()
                            .is_some_and(|owner| self.acts_for_kernel_owner(owner))
                            && self.owned.agent_store.get_agent(&turn.agent.id).is_ok_and(
                                |agent| {
                                    self.acts_for_kernel_owner(agent.owner_user_id())
                                        && !agent.answers_visitor()
                                        && !agent.works_for_a_guest()
                                        && self
                                            .owned
                                            .session_store
                                            .get_session(&turn.session_id)
                                            .is_ok_and(|session| {
                                                !self.sends_for_a_guest(&session, &agent)
                                            })
                                },
                            )
                            && self
                                .owned
                                .calls
                                .active_agent_call_of(&turn.session_id, &turn.agent.id)
                                .is_none()
                            && !self.owned.calls.is_call_turn(&prompt);
                        if owner_allowed {
                            if let Some(owner) = turn.person.clone() {
                                let surface_rx = self.ui_surfaces.subscribe_registered();
                                let lock_rx = self.device_services().subscribe_lock_changes();
                                self.schedule_person_action_on_unlock(
                                    owner,
                                    turn.origin.clone(),
                                    turn.agent.clone(),
                                    call.action.clone(),
                                    input.clone(),
                                    surface_rx,
                                    lock_rx,
                                );
                                return Ok(json!({
                                    "ok": true,
                                    "value": {
                                        "will_show_on_unlock": true,
                                        "action": call.action,
                                        "input": input,
                                        "note": "The screen is locked; this will open automatically once the phone is unlocked."
                                    }
                                }));
                            }
                        }
                        return Err(err);
                    }
                    Err(err) => return Err(err),
                };
                registered(&surfaces.registrations(&surface)?, &call.action)?;
                self.ui_call(turn, &prompt, &surface, &call.action, input)
                    .await
                    .map(answered)
            }
            POINT_TOOL => {
                let call: PointArguments = serde_json::from_value(arguments).map_err(malformed)?;
                let input = point_input(&call)?;
                let prompt = self.acting_turn(turn)?;
                let surface = surfaces.resolve(&call.target, &audience)?;
                self.ui_call(turn, &prompt, &surface, POINT, input)
                    .await
                    .map(answered)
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
                .map(answered)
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

    /// Whether a screen's person is the one the turn acts for. The enrolled owner and the `local` owner of a Room made
    /// before enrollment are one person.
    fn turns_person(&self, turn: &UiTurn, person: &str) -> bool {
        turn.person
            .as_deref()
            .is_some_and(|turns_person| self.same_owner(person, turns_person))
    }

    /// One call on the screen; the screen's answer value.
    async fn ui_call(
        &self,
        turn: &UiTurn,
        prompt: &str,
        surface: &str,
        action: &str,
        input: Value,
    ) -> Result<Value, UiSurfaceError> {
        self.ui_surfaces
            .call(
                surface,
                turn.agent.clone(),
                action,
                input,
                CALL_DEADLINE,
                self.ui_turn_stopped(turn, prompt),
            )
            .await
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

#[cfg(test)]
mod open_installed_input_tests {
    use super::*;

    #[test]
    fn row_2571_app_open_installed_accepts_app_id_name_and_installation_id_and_names_app_on_refusal(
    ) {
        for (raw, expected) in [
            (json!({"app": "Sheets"}), "Sheets"),
            (
                json!({"app_id": "com.chariox.univer"}),
                "com.chariox.univer",
            ),
            (json!({"name": "Sheets"}), "Sheets"),
            (json!({"installation_id": "app_123"}), "app_123"),
        ] {
            let normalized = normalize_open_installed_input("app.open_installed", raw);
            assert_eq!(normalized["app"], expected);
            declared_input("app.open_installed", &normalized).unwrap();
        }
        let err = declared_input("app.open_installed", &json!({})).unwrap_err();
        assert_eq!(err.code, "invalid_input");
        assert!(
            err.message.contains("\"app\""),
            "refusal should name the right field `app`, got: {}",
            err.message
        );
    }
}
