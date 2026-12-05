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
    build_confirmation_interaction, format_confirmation_input, generate_confirmation_id,
    resolve_confirmation_outcome, validate_confirmation_preview,
    validate_confirmation_preview_for_installation, ConfirmationAnswer, DesktopConfirmationError,
    CONFIRMATION_TIMEOUT_SEC,
};
use crate::runtime::client_app_view_vault::VaultMaskScopeKey;
use crate::runtime::state::runtime_vault_unlock_state::CloseInteractionOnDrop;

const CONFIRMATION_TIMEOUT_SEC: u64 = 300;
/// What a backend's preview may hold, so a card stays readable whatever the App answers.
const PREVIEW_MAX_ROWS: usize = 12;
const PREVIEW_MAX_LABEL_CHARS: usize = 48;
const PREVIEW_MAX_VALUE_CHARS: usize = 400;
/// How much of the exact input a card carries; the rest is counted, not cut silently.
const INPUT_MAX_BYTES: usize = 4096;
const CONFIRM: &str = "confirm";
const CANCEL: &str = "cancel";

/// The input the kernel will run, as the card states it for every client: sorted keys,
/// pretty-printed and unmasked: the calling agent supplied it, Confirm runs it as is, and the
/// person can only approve what they can read. Cut at a character boundary with the byte
/// count of what is left out.
pub(super) fn shown_input(input: &Value) -> String {
    let text = serde_json::to_string_pretty(input).unwrap_or_default();
    if text.len() <= INPUT_MAX_BYTES {
        return text;
    }
    let mut end = INPUT_MAX_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… {} more bytes", &text[..end], text.len() - end)
}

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
        // inspection via `InspectAppConfirmationInput` while this card is live.
        let full_input = serde_json::to_string_pretty(input).unwrap_or_default();
        let _input_guard = self.app_control().confirmation_inputs().insert(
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
        let receiver = self
            .create_runtime_interaction(
                crate::runtime::state::InteractionSurface::named("app_view_confirmation"),
                session_id,
                interaction,
            )
            .await
            .map_err(unavailable)?;
        // An abandoned call withdraws its card instead of leaving a dead one.
        let _close = CloseInteractionOnDrop {
            state: self.clone(),
            session_id: session_id.to_owned(),
            interaction_id: id.clone(),
        };
        let state = self.clone();
        let (timeout_session, timeout_id) = (session_id.to_owned(), id);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(CONFIRMATION_TIMEOUT_SEC)).await;
            let _ = state
                .timeout_runtime_interaction(&timeout_session, &timeout_id)
                .await;
        });
        let resolution = tokio::select! {
            resolution = receiver => resolution,
            () = context.authority.cancelled() => return Err(app_view_authority::not_granted()),
        };
        let answer = match resolution {
            Ok(answer) if answer.status == "answered" => {
                ConfirmationAnswer::Choice(answer.choice_id.unwrap_or_default())
            }
            _ => ConfirmationAnswer::TimedOut,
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
