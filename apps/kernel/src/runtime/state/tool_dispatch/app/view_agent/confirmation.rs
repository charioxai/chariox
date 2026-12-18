//! A `person_confirmed` App action. The App's backend previews the exact input as plain
//! rows; the kernel frames that preview with the verified App and publisher and asks the
//! person on one card. Only the person's Confirm lets the action run: no grant or session
//! approval stands in for it, and no agent may answer the card.
//! A standing permission the owner gave for this repository, account and action class, or a
//! live `/sudo` task of the calling agent, replaces the card (the caller never raises it);
//! never an agent's or the App's word.

use super::*;
use crate::local::AppConfirmationFrame;
use crate::runtime::client_app_view_confirm::{
    format_confirmation_input, resolve_confirmation_outcome,
    validate_confirmation_preview_for_installation, ConfirmationAnswer, DesktopConfirmationError,
    CONFIRMATION_TIMEOUT_SEC,
};

const CONFIRM: &str = "confirm";
const CANCEL: &str = "cancel";

/// The rows a backend answered, within what a card shows: an object with only `rows`, at most
/// twelve of `{label, value}` plain text with nothing else in them.
#[cfg(test)]
pub(super) fn checked_preview(
    answer: Value,
) -> Result<Vec<crate::local::AppConfirmationPreviewRow>, ViewError> {
    crate::runtime::client_app_view_confirm::validate_confirmation_preview(&answer, None, None)
        .map_err(|error| failure(error.code(), error.to_string()))
}

impl KernelRuntimeState {
    /// Returns `Ok` only after the person confirmed this invocation.
    pub(super) async fn confirm_view_action(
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
                        "confirmation_expired",
                        "The confirmation belongs to a turn that has ended",
                    )
                })
        };
        current_turn()?;
        context.authority.check()?;
        let mut frame = self
            .app_confirmation_frame(&context.binding, &action.name)
            .await
            .map_err(|error| failure("confirmation_unavailable", error.to_string()))?;
        let registrations = self.view_call(context, BackendCall::Registrations).await?;
        declared_actions::check_registered(&context.declared, &registrations, &action.name)
            .map_err(action_error)?;
        let prepared = self
            .view_call(
                context,
                BackendCall::PrepareConfirmation(&action.name, input.clone()),
            )
            .await?;
        let vault = self.app_control().client_view_vault();
        let validated = validate_confirmation_preview_for_installation(
            &prepared,
            vault,
            &context.binding.owner,
            &context.binding.installation,
        );
        frame.preview = Some(validated.map_err(|error| failure(error.code(), error.to_string()))?);
        self.ask_person_to_confirm(run_id, agent, context, frame, input)
            .await?;
        current_turn()?;
        self.ensure_context_current(context).await?;
        context.authority.check()?;
        Ok(())
    }

    pub(super) async fn ask_person_to_confirm(
        &self,
        run_id: &str,
        agent: &crate::agent::AgentInstance,
        context: &ViewContext,
        frame: AppConfirmationFrame,
        input: &Value,
    ) -> Result<(), ViewError> {
        let unavailable =
            |error: DaemonError| failure("confirmation_unavailable", error.to_string());
        if frame.preview.is_none() {
            return Err(failure(
                "confirmation_unavailable",
                "This action needs a confirmation preview from the App's backend.",
            ));
        }
        let session_id = agent.session_id();
        let id = format!("app-confirm-{:032x}", rand::random::<u128>());
        let action_name = frame.action_name.clone();
        // Store the exact kernel-held confirmed input JSON for paginated read-only
        // inspection via `InspectAppConfirmationInput` while this card is live: the guard goes
        // with the card, so it outlives a dropped call and leaves when the card closes.
        let full_input = serde_json::to_string_pretty(input).unwrap_or_default();
        let input_guard = self.app_control().confirmation_inputs().insert(
            id.clone(),
            context.binding.owner.clone(),
            session_id.to_owned(),
            full_input,
        );
        // The exact input is formatted here once: the card's frame carries it to every client,
        // and the message below repeats it for one that reads no frame.
        let frame = AppConfirmationFrame {
            input: format_confirmation_input(input, None, None),
            ..frame
        };
        let shown = frame.input.clone();
        let interaction = RuntimeInteraction::new(
            id.clone(),
            agent.id(),
            RuntimeInteractionKind::Choice,
            RuntimeInteractionLevel::Warning,
            Some(format!("Confirm {action_name}")),
            format!(
                "{} by {} asks you to confirm {action_name}.\nInput:\n{shown}",
                frame.app_name, frame.publisher_name
            ),
            vec![
                RuntimeInteractionChoice::new(
                    CONFIRM,
                    "Confirm",
                    CONFIRM,
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                RuntimeInteractionChoice::new(
                    CANCEL,
                    "Cancel",
                    CANCEL,
                    Some(RuntimeInteractionChoiceStyle::Danger),
                ),
            ],
            None,
            Some(CONFIRMATION_TIMEOUT_SEC),
            Some(CANCEL.into()),
        )
        .with_app_confirmation(frame)
        .with_native_origin(self.owned.capture_native_interaction_origin(
            session_id,
            agent.id(),
            run_id,
        ));
        let card_label = interaction
            .title()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Confirm {action_name}"));
        let receiver = self
            .create_runtime_interaction(
                crate::runtime::state::InteractionSurface::named("app_view_confirmation"),
                session_id,
                interaction,
            )
            .await
            .map_err(unavailable)?;
        // Row 1216: the card outlives the call and the turn. A Confirm that arrives after them
        // runs exactly this input then, after the same checks, and the agent reads the outcome.
        let late = LateConfirmation {
            agent_id: agent.id().to_owned(),
            context: context.clone(),
            action_name: action_name.clone(),
            input: input.clone(),
        };
        let mut card = self
            .card_call(
                session_id,
                Some(agent.id()),
                &id,
                &card_label,
                receiver,
                None,
            )
            .after_call({
                let late = late.clone();
                Box::new(move |state, resolution| {
                    Box::pin(async move {
                        // The card has closed: its input leaves the inspection store with it.
                        drop(input_guard);
                        Some(state.run_late_confirmation(late, resolution).await)
                    })
                })
            });
        let state = self.clone();
        let (timeout_session, timeout_id) = (session_id.to_owned(), id);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(CONFIRMATION_TIMEOUT_SEC)).await;
            let _ = state
                .timeout_runtime_interaction(&timeout_session, &timeout_id)
                .await;
        });
        let answered = tokio::select! {
            resolution = card.answer() => Some(resolution),
            () = context.authority.cancelled() => None,
        };
        let Some(resolution) = answered else {
            // The grant ended: the action can no longer run, so the card goes with the call.
            card.close();
            return Err(app_view_authority::not_granted());
        };
        if !card.turn_still_runs() {
            // The turn ended while the call still waited: its result would reach no one.
            let outcome = self.run_late_confirmation(late, resolution).await;
            card.deliver(outcome);
            return Err(failure(
                "confirmation_expired",
                "The confirmation belongs to a turn that has ended; its outcome is in your inbox",
            ));
        }
        drop(card);
        let answer = match resolution {
            Ok(answer) => match answer.explicit_choice() {
                Some(choice) => ConfirmationAnswer::Choice(choice.to_owned()),
                None => ConfirmationAnswer::TimedOut,
            },
            Err(_) => ConfirmationAnswer::TimedOut,
        };
        resolve_confirmation_outcome(context.binding.generation, context.binding.generation, answer)
            .map_err(|error| match error {
                DesktopConfirmationError::Declined => failure(
                    error.code(),
                    format!(
                        "The person did not confirm {action_name}. Nothing ran. Do not retry it unless they ask."
                    ),
                ),
                DesktopConfirmationError::Expired | DesktopConfirmationError::Canceled => failure(
                    error.code(),
                    format!("The person did not confirm {action_name} in time. Nothing ran."),
                ),
                other => failure(other.code(), other.to_string()),
            })
    }
}

/// What a Confirm that arrives after its call runs: exactly the input the card showed.
#[derive(Clone)]
struct LateConfirmation {
    agent_id: String,
    context: ViewContext,
    action_name: String,
    input: Value,
}

/// The inbox payload holds at most this much of an action's answer.
const LATE_RESULT_LIMIT: usize = 4_096;

impl KernelRuntimeState {
    /// Runs a confirmed action whose call is gone, after the checks the call would have made
    /// (the agent still exists, its grant, the App's binding and generation are current), and
    /// says what happened in the Room and in the agent's inbox. A refused run starts nothing.
    async fn run_late_confirmation(
        &self,
        late: LateConfirmation,
        resolution: crate::runtime::state::card_call::Resolution,
    ) -> Value {
        let LateConfirmation {
            agent_id,
            context,
            action_name,
            input,
        } = late;
        let session = context.session.clone();
        let confirmed =
            matches!(&resolution, Ok(answer) if answer.explicit_choice() == Some(CONFIRM));
        let (status, message, result) = if !confirmed {
            let message = match &resolution {
                Ok(answer) if answer.explicit_choice() == Some(CANCEL) => format!(
                    "The person did not confirm {action_name}. Nothing ran. Do not retry it unless they ask."
                ),
                _ => format!("The person did not confirm {action_name} in time. Nothing ran."),
            };
            ("not_confirmed", message, None)
        } else if self
            .owned
            .agent_store
            .get_agent(&agent_id)
            .map_or(true, |agent| agent.archived())
        {
            (
                "refused",
                format!(
                    "The person confirmed {action_name}, but its agent is gone, so nothing ran."
                ),
                None,
            )
        } else {
            let approved = ViewContext {
                approved: true,
                ..context
            };
            match self.run_in_view(&approved, &action_name, input).await {
                Ok(answer) => (
                    "ran",
                    format!("The person confirmed {action_name} after your call ended; the kernel ran it with the confirmed input."),
                    Some(answer),
                ),
                Err(error) => (
                    "refused",
                    format!(
                        "The person confirmed {action_name} after your call ended, but it did not run ({}): {}",
                        error.code, error.message
                    ),
                    None,
                ),
            }
        };
        if confirmed {
            self.owned.record_notice_for_agent(
                &session,
                None,
                Some(&agent_id),
                self.owned
                    .attachment_store
                    .list_session_attachment_ids(&session),
                message.clone(),
            );
        }
        let mut payload = json!({ "status": status, "message": message, "action": action_name });
        if let Some(answer) = result {
            if serde_json::to_vec(&answer).map_or(0, |bytes| bytes.len()) <= LATE_RESULT_LIMIT {
                payload["result"] = answer;
            } else {
                payload["result_note"] =
                    "The action's answer is too large for the inbox; read the App's state with chariox.app_view_state.".into();
            }
        }
        payload
    }
}
