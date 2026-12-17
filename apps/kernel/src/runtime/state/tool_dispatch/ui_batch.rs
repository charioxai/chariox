//! C1: `chariox.ui_batch`, several steps on one screen in one call. Each step is an action call of
//! `chariox.ui_invoke`, `ui_point` or `ui_highlight`: the same gates, the same queue, the same Stop. Every step is
//! checked before the first runs; the steps then run in order and stop at the first failure. Nothing is rolled back.
//! A step that acts on a window may not follow one that changes what the screen shows: its window is not known.

use super::*;

pub(super) const MAX_STEPS: usize = 16;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchArguments {
    #[serde(default)]
    target: UiTarget,
    steps: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionStep {
    action: String,
    #[serde(default = "empty_input")]
    input: Value,
}

#[derive(Deserialize)]
#[serde(tag = "tool", rename_all = "lowercase", deny_unknown_fields)]
enum ToolStep {
    Point {
        control: Option<String>,
        x: Option<f64>,
        y: Option<f64>,
        label: Option<String>,
    },
    Highlight {
        control: String,
    },
}

/// How a checked step relates to what the screen shows.
enum StepScope {
    /// Points or rings; changes nothing the screen shows.
    Keeps,
    /// May change what the screen shows; optionally carries a Room scope for resource-targeted calls.
    Moves(Option<crate::local::UiActionRoomScope>),
    /// Acts on this window, which must show the turn's Room when the step is pushed.
    Window(room_scope::WindowTarget),
}

/// The batch as it will run: its turn, its screen, and each step's action with its checked input.
struct Plan {
    prompt: String,
    surface: String,
    steps: Vec<(String, Result<(Value, StepScope), UiSurfaceError>)>,
}

/// The action a step names, for its report and its log line.
fn step_action(step: &Value) -> String {
    match step.get("tool").and_then(Value::as_str) {
        Some("point") => POINT.to_owned(),
        Some("highlight") => HIGHLIGHT.to_owned(),
        Some(_) => "-".to_owned(),
        None => step
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("-")
            .to_owned(),
    }
}

/// A step's input for the screen, through the gates of the tool it stands for. `state` is the screen's state when
/// it is settled; `moved` is whether an earlier step may change what the screen shows, so no later step's window
/// is known before it runs.
fn checked_step(
    state: &KernelRuntimeState,
    turn: &UiTurn,
    registrations: &[UiActionDeclaration],
    screen: Option<&Value>,
    moved: &mut bool,
    step: Value,
) -> Result<(Value, StepScope), UiSurfaceError> {
    if step.get("tool").is_none() {
        let step: ActionStep = serde_json::from_value(step).map_err(malformed)?;
        declared_input(&step.action, &step.input)?;
        state.checked_room_keys(turn, &step.action, &step.input)?;
        registered(registrations, &step.action)?;
        let own_kernel = state.owned.config_projection.snapshot().daemon_id;
        let Some(target) = room_scope::window_target(&step.action, &step.input) else {
            *moved = true;
            return Ok((
                step.input.clone(),
                StepScope::Moves(room_scope::resource_room_scope(
                    &own_kernel,
                    &turn.session_id,
                    &step.action,
                    &step.input,
                )),
            ));
        };
        if *moved {
            return Err(room_scope::moved_view(&step.action));
        }
        if let Some(screen) = screen {
            room_scope::checked_window(
                screen,
                &own_kernel,
                &turn.session_id,
                &step.action,
                &target,
            )?;
        }
        return Ok((step.input, StepScope::Window(target)));
    }
    let input = match serde_json::from_value(step).map_err(malformed)? {
        ToolStep::Point {
            control,
            x,
            y,
            label,
        } => point_input(&PointArguments {
            target: UiTarget::default(),
            control,
            x,
            y,
            label,
        })?,
        ToolStep::Highlight { control } => json!({"control": control}),
    };
    Ok((input, StepScope::Keeps))
}

fn not_run(action: &str) -> Value {
    json!({"action": action, "outcome": "not_run"})
}

fn failed(action: &str, error: &UiSurfaceError) -> Value {
    json!({"action": action, "outcome": error.code, "message": error.message})
}

impl KernelRuntimeState {
    /// Runs the batch and logs one `ui_tool` line per step, or one for a batch refused as a whole.
    pub(super) async fn ui_batch(&self, turn: &UiTurn, arguments: Value) -> RuntimeToolResult {
        let target = logged_target(&arguments);
        let plan = match self.batch_plan(turn, arguments) {
            Ok(plan) => plan,
            Err(error) => {
                log_ui_tool(turn, BATCH, "-", &target, &error.code);
                return refused(&error);
            }
        };
        let mut reports = Vec::with_capacity(plan.steps.len());
        let mut stopped: Option<(usize, UiSurfaceError)> = None;
        let refused_at = plan.steps.iter().position(|(_, checked)| checked.is_err());
        for (at, (action, checked)) in plan.steps.into_iter().enumerate() {
            let report = match checked {
                Err(error) if stopped.is_none() => {
                    log_ui_tool(turn, BATCH, &action, &target, &error.code);
                    let report = failed(&action, &error);
                    stopped = Some((at, error));
                    report
                }
                Ok((input, step_scope)) if stopped.is_none() && refused_at.is_none() => {
                    let own_kernel = self.owned.config_projection.snapshot().daemon_id;
                    let check = |screen: &Value| match &step_scope {
                        StepScope::Window(target) => room_scope::checked_window(
                            screen,
                            &own_kernel,
                            &turn.session_id,
                            &action,
                            target,
                        ),
                        StepScope::Keeps | StepScope::Moves(_) => {
                            unreachable!("ViewScope::Window only constructed for StepScope::Window")
                        }
                    };
                    let scope = match &step_scope {
                        StepScope::Keeps => ViewScope::Keeps,
                        StepScope::Moves(room) => ViewScope::Moves(room.clone()),
                        StepScope::Window(_) => ViewScope::Window(&check),
                    };
                    match self
                        .ui_call(turn, &plan.prompt, &plan.surface, &action, input, scope)
                        .await
                    {
                        Ok(value) => {
                            log_ui_tool(turn, BATCH, &action, &target, "ok");
                            json!({"action": action, "outcome": "ok", "value": value})
                        }
                        Err(error) => {
                            log_ui_tool(turn, BATCH, &action, &target, &error.code);
                            let report = failed(&action, &error);
                            stopped = Some((at, error));
                            report
                        }
                    }
                }
                // Before the step that was refused, or after the one that stopped the batch: never sent.
                _ => {
                    log_ui_tool(turn, BATCH, &action, &target, "not_run");
                    not_run(&action)
                }
            };
            reports.push(report);
        }
        match stopped {
            None => RuntimeToolResult {
                ok: true,
                payload: json!({"ok": true, "steps": reports}),
            },
            Some((at, error)) => RuntimeToolResult {
                ok: false,
                payload: json!({"ok": false, "stopped_at": at, "code": error.code, "message": error.message, "steps": reports}),
            },
        }
    }

    /// The checks of the batch as a whole (its shape, the turn, the screen), then of each step.
    fn batch_plan(&self, turn: &UiTurn, arguments: Value) -> Result<Plan, UiSurfaceError> {
        let call: BatchArguments = serde_json::from_value(arguments).map_err(malformed)?;
        if call.steps.is_empty() || call.steps.len() > MAX_STEPS {
            return Err(refusal(
                "invalid_arguments",
                format!("a batch has 1 to {MAX_STEPS} steps"),
            ));
        }
        let prompt = self.acting_turn(turn)?;
        let persons_screen = |person: &str| self.turns_person(turn, person);
        let audience = UiAudience {
            origin: turn.origin.as_ref(),
            person: &persons_screen,
        };
        let surface = self.ui_surfaces.resolve(&call.target, &audience)?;
        let registrations = self.ui_surfaces.registrations(&surface)?;
        let screen = self.ui_surfaces.settled_state(&surface)?;
        let mut moved = false;
        let steps = call
            .steps
            .into_iter()
            .map(|step| {
                (
                    step_action(&step),
                    checked_step(
                        self,
                        turn,
                        &registrations,
                        screen.as_ref(),
                        &mut moved,
                        step,
                    ),
                )
            })
            .collect();
        Ok(Plan {
            prompt,
            surface,
            steps,
        })
    }
}
