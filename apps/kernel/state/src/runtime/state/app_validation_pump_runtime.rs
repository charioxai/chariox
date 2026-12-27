//! Shows each pending App validation as a trusted kernel approval (outside App
//! content and the agent-operated Environment) and records the human decision.
//! An App can only request; neither App code, an App view click nor an agent
//! reply can answer a kernel-operation approval.
use super::app_request_card::{one_line_label, AppRequestNames};
use super::KernelRuntimeState;
use crate::durable_state::app_validations::{ValidationCommand, ValidationOperation};
use crate::runtime::app_wake_pump::{AppWakePump, WakePass, REQUESTED_GAP_MS};
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice};

/// Installations considered per pass; each shows its oldest pending operation.
const PAGE: usize = 64;
const CARD_TYPE: &str = "app_validation";

impl KernelRuntimeState {
    pub fn schedule_app_validation_pump(&self) {
        self.begin_app_validation_pump(|pump, now_ms| pump.try_begin(now_ms));
    }

    /// An App just asked, or an answer lets its next request show: the card comes now
    /// rather than on the next periodic tick, which an idle kernel runs every five seconds.
    pub fn request_app_validation_pump(&self) {
        self.begin_app_validation_pump(|pump, now_ms| pump.try_begin_requested(now_ms));
    }

    fn begin_app_validation_pump(&self, begin: impl FnOnce(&AppWakePump, u64) -> Option<WakePass>) {
        if self.is_shutting_down() {
            return;
        }
        let now_ms = crate::session::unix_epoch_ms();
        if self
            .owned
            .durable_state_store
            .require_writer_healthy()
            .is_err()
        {
            return;
        }
        let Some(pass) = begin(self.app_control().validation_pump(), now_ms) else {
            return;
        };
        struct ValidationPumpScope {
            // Drop order: `runtime` drops its store handle BEFORE `pass` marks the pump idle.
            runtime: KernelRuntimeState,
            pass: WakePass,
        }
        let mut scope = ValidationPumpScope {
            runtime: self.clone(),
            pass,
        };
        tokio::spawn(async move {
            let mut now_ms = now_ms;
            loop {
                scope.runtime.app_validation_pass(now_ms).await;
                scope.runtime.app_file_pick_pass(now_ms).await;
                scope.runtime.app_file_export_pass(now_ms).await;
                scope.runtime.app_host_action_pass(now_ms).await;
                scope.runtime.app_folder_request_pass().await;
                // A request made while this pass ran gets a pass of its own.
                if !scope.pass.try_rerun(crate::session::unix_epoch_ms()) {
                    break;
                }
                if scope
                    .pass
                    .sleep_unless_stopped(std::time::Duration::from_millis(REQUESTED_GAP_MS))
                    .await
                {
                    break;
                }
                now_ms = crate::session::unix_epoch_ms();
            }
        });
    }

    pub async fn app_validation_pass(&self, now_ms: u64) {
        let store = self.owned.durable_state_store.clone();
        let Ok(Ok(pending)) = tokio::task::spawn_blocking(move || {
            let _ = store.app_validation(ValidationCommand::Expire { now_ms });
            store.pending_app_validations(PAGE)
        })
        .await
        else {
            return;
        };
        for operation in pending {
            if !self
                .app_control()
                .begin_validation_prompt(&operation.operation_id, &operation.owner)
            {
                continue;
            }
            let Some(session) = self.validation_session(&operation.owner) else {
                // No owner view or Room yet; retain the durable pending request.
                self.app_control()
                    .end_validation_prompt(&operation.operation_id);
                continue;
            };
            // The prompt closes no later than the operation expires.
            let remaining_sec = operation.expires_ms.saturating_sub(now_ms) / 1000;
            let names = self
                .app_request_names(&operation.owner, &operation.installation)
                .await;
            let requested_by =
                requester(&operation.callers, &operation.owner, &names, |agent_id| {
                    let agent = self.owned.agent_store.get_agent(agent_id).ok()?;
                    agent
                        .alias()
                        .and_then(one_line_label)
                        .or_else(|| one_line_label(agent.agent_ref()))
                });
            let interaction = validation_interaction(&operation, &requested_by, &names)
                .with_timeout_sec(remaining_sec.clamp(1, 300));
            let receiver = match self
                .create_kernel_operation_interaction(
                    crate::runtime::state::InteractionSurface::named("app_validation"),
                    &session,
                    &operation.owner,
                    interaction,
                )
                .await
            {
                Ok(receiver) => receiver,
                Err(_) => {
                    self.app_control()
                        .end_validation_prompt(&operation.operation_id);
                    continue;
                }
            };
            let runtime = self.clone();
            tokio::spawn(async move {
                // Abandoned, not answered: a still pending request waits for the periodic pass.
                let Ok(resolution) = receiver.await else {
                    runtime
                        .app_control()
                        .end_validation_prompt(&operation.operation_id);
                    return;
                };
                let decision = match resolution.choice_id.as_deref() {
                    Some("approve") if resolution.status == "answered" => Some(true),
                    Some("deny") if resolution.status == "answered" => Some(false),
                    _ => None,
                };
                if let Some(approved) = decision {
                    let store = runtime.owned.durable_state_store.clone();
                    let operation_id = operation.operation_id.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        store.app_validation(ValidationCommand::Decide {
                            operation_id,
                            approved,
                            now_ms: crate::session::unix_epoch_ms(),
                        })
                    })
                    .await;
                }
                // Undecided (timed out): shown again while the operation is still pending.
                runtime.end_app_card(&operation.operation_id);
            });
        }
    }

    /// Native views route owner decisions to the user domain, even when an
    /// unrelated Room exists. Otherwise the most recently used session hosts it.
    /// Prefer a Room the owner hosts. Collaborators see its decisions, but
    /// only the owner can answer.
    pub fn validation_session(&self, owner: &str) -> Option<String> {
        if !self.app_control().user_views().list(owner).is_empty() {
            return Some(String::new());
        }
        self.owned
            .session_store
            .list_sessions()
            .into_iter()
            .filter(|session| self.is_room_member(session, owner))
            .max_by_key(|session| {
                (
                    session.owner_user_id()
                        == self.room_member_user_id_in(session.owner_user_id(), owner),
                    session
                        .last_prompt_sent_at_ms()
                        .unwrap_or(session.created_at_ms()),
                )
            })
            .map(|session| session.id().to_owned())
    }
}

/// Whom the App was working for when it asked: the callers of the calls it
/// was handling, as the kernel recorded them with the request (never
/// App-supplied). The kernel cannot tell which call, if any, made the App
/// ask, so the text says "while handling" and names every caller.
fn requester(
    callers: &str,
    owner: &str,
    names: &AppRequestNames,
    agent_label: impl Fn(&str) -> Option<String>,
) -> String {
    let copy = |key: &str, values: &[(&str, &str)]| names.copy(CARD_TYPE, key, values);
    // An operation recorded before callers were has none to name.
    let Ok(callers) = serde_json::from_str::<Vec<serde_json::Value>>(callers) else {
        return copy("callers_unknown", &[]);
    };
    let named: Vec<String> = callers
        .iter()
        .filter_map(|actor| {
            let id = actor["id"].as_str()?;
            Some(match actor["kind"].as_str()? {
                "agent" => match agent_label(id) {
                    Some(label) => copy("caller_agent", &[("agent", label.as_str())]),
                    None => copy("caller_agent_unnamed", &[]),
                },
                "human" if id == owner => copy("caller_you", &[]),
                "human" => copy("caller_person", &[]),
                "background" if id.starts_with("inbox:") => copy("caller_event", &[]),
                "background" if id == "schedule" => copy("caller_schedule", &[]),
                "background" => copy("caller_background", &[]),
                _ => return None,
            })
        })
        .collect();
    if named.is_empty() {
        return copy("callers_none", &[]);
    }
    let mut text = copy("callers", &[("callers", named.join("; ").as_str())]);
    if callers.iter().any(|actor| actor["kind"] == "human") {
        text.push(' ');
        text.push_str(&copy("callers_window", &[]));
    }
    text
}

fn validation_interaction(
    operation: &ValidationOperation,
    requested_by: &str,
    names: &AppRequestNames,
) -> RuntimeInteraction {
    let copy = |key: &str, values: &[(&str, &str)]| names.copy(CARD_TYPE, key, values);
    RuntimeInteraction::for_kernel_operation(
        format!("app_validation_{}", operation.operation_id),
        format!("validation:{}", operation.operation_id),
        copy("title", &[]),
        copy(
            "message",
            &[
                ("action", operation.action.as_str()),
                ("details", operation.parameters.as_str()),
                ("callers", requested_by),
            ],
        ),
        vec![
            RuntimeInteractionChoice::new("deny", copy("deny", &[]), "deny", None),
            // A critical approval: the human proves presence with the passkey.
            RuntimeInteractionChoice::new("approve", copy("approve", &[]), "allow", None)
                .requiring_passkey(),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> AppRequestNames {
        AppRequestNames {
            app: "Shop".into(),
            machine: "Desk".into(),
        }
    }

    fn named(callers: &str) -> String {
        requester(callers, "local", &names(), |agent| {
            (agent == "agent-1").then(|| "fresh-todo".into())
        })
    }

    #[test]
    fn the_approval_names_whom_the_app_was_working_for_without_ids() {
        for (callers, text) in [
            (
                r#"[{"kind":"agent","id":"agent-1"}]"#,
                "Shop asked while it was working for the agent fresh-todo.",
            ),
            (
                r#"[{"kind":"agent","id":"agent-9"}]"#,
                "Shop asked while it was working for an agent without a name.",
            ),
            (
                r#"[{"kind":"human","id":"local"}]"#,
                "Shop asked while it was working for you, in the App's window. An agent that uses the App's window is shown the same way.",
            ),
            (
                r#"[{"kind":"background","id":"inbox:steps"}]"#,
                "Shop asked while it was working for an event it received.",
            ),
            (
                r#"[{"kind":"background","id":"schedule"}]"#,
                "Shop asked while it was working for its own schedule.",
            ),
            (
                r#"[{"kind":"agent","id":"agent-1"},{"kind":"background","id":"inbox:steps"}]"#,
                "Shop asked while it was working for the agent fresh-todo; an event it received.",
            ),
            // No named call in progress, or an operation recorded before callers were.
            (
                "[]",
                "Shop asked on its own. It was not working for anyone it can name.",
            ),
            ("", "It was not recorded whom Shop was working for."),
        ] {
            assert_eq!(named(callers), text);
        }
    }

    #[test]
    fn the_approval_shows_the_exact_action_and_no_ids() {
        let operation = ValidationOperation {
            operation_id: "validation-op".into(),
            owner: "local".into(),
            installation: "app_0123".into(),
            action: "orders.pay".into(),
            // The App chooses these: what looks like a placeholder stays as it is.
            parameters: r#"{"note":"{callers}"}"#.into(),
            generation: 1,
            digest: String::new(),
            state: crate::durable_state::app_validations::ValidationState::Pending,
            expires_ms: 1,
            callers: "[]".into(),
        };
        let card = validation_interaction(&operation, "Shop asked on its own.", &names());
        assert_eq!(card.title(), Some("Allow Shop to do this?"));
        assert_eq!(card.message(), "Shop on Desk asks for your approval. Shop asked on its own.\n\nApprove only if you expect exactly this. You need your Chariox passkey to approve.\n\nAction: orders.pay\nDetails: {\"note\":\"{callers}\"}");
    }

    #[test]
    fn an_agent_alias_is_one_bounded_visible_line() {
        use super::one_line_label;
        assert_eq!(one_line_label("fresh-todo").as_deref(), Some("fresh-todo"));
        assert_eq!(
            one_line_label("  line one\nyou (local), in the App's view\t ").as_deref(),
            Some("line one you (local), in the App's view")
        );
        assert_eq!(
            one_line_label("a\u{202e}b\u{200b}c").as_deref(),
            Some("abc")
        );
        assert_eq!(one_line_label(" \u{202e}\n ").as_deref(), None);
        let long = one_line_label(&"x".repeat(100)).unwrap();
        assert_eq!(long.chars().count(), 48);
        assert!(long.ends_with('…'));
    }
}
