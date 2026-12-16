//! An assistant of the owner on another machine calls a declared action in the person's open
//! App view on this machine (rows 1176, 1182). Its kernel vouched for it (`OnBehalfOf.assistant`);
//! the call runs attributed to `assistant@<origin kernel>`, never as the person. No agent or Room
//! of this machine holds the call, so an `approval` or `person_confirmed` action the person's
//! standing permission does not cover asks the person on their own kernel-wide card here, the
//! same card a Room shows, in their Inbox on every client. The forwarded call waits on it.

use super::*;
use crate::runtime::client_app_view_confirm::{
    format_confirmation_input, validate_confirmation_preview_for_installation, CANCEL_CHOICE_ID,
    CONFIRM_CHOICE_ID, REMOTE_ASSISTANT_CARD_TIMEOUT_SEC, REMOTE_ASSISTANT_OPERATION,
};
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
use crate::runtime::state::runtime_vault_unlock_state::CloseInteractionOnDrop;

/// The person's step an action needs, as the card and its answers name it.
#[derive(Clone, Copy)]
pub(super) enum PersonStep {
    Approval,
    Confirmation,
}

impl KernelRuntimeState {
    pub(in crate::runtime::state) async fn invoke_person_view_for_remote_assistant(
        &self,
        owner: &str,
        view_id: &str,
        name: &str,
        input: Value,
        actor: &str,
        origin_machine: &str,
    ) -> Result<Value, ViewError> {
        let binding = self.persons_view(owner, view_id)?;
        let (_, declared) = self
            .check_inspected_release(None, &binding)
            .await
            .map_err(|_| stale_release())?;
        let action = declared_actions::find_declared(&declared, name).map_err(action_error)?;
        declared_actions::check_input(action, &input).map_err(action_error)?;
        let input = self
            .pin_standing_account_for_remote(owner, view_id, &binding, action, input, actor)
            .await;
        let step = match action.effect {
            UiActionEffect::Approval => Some(PersonStep::Approval),
            UiActionEffect::PersonConfirmed => Some(PersonStep::Confirmation),
            _ => None,
        };
        if let Some(step) = step {
            if !self.standing_covers_for(&binding, action, &input).await? {
                self.ask_the_person_here(
                    owner,
                    view_id,
                    &binding,
                    action,
                    &input,
                    step,
                    actor,
                    origin_machine,
                )
                .await?;
            }
        }
        // The answer is for the view and release the person saw.
        let current = self.persons_view(owner, view_id)?;
        if current.generation != binding.generation || current.installation != binding.installation
        {
            return Err(stale_release());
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
                approved: step.is_some(),
            },
        )
        .await
        .map_err(|classified| classified.error)
    }

    fn persons_view(&self, owner: &str, view_id: &str) -> Result<AppViewBinding, ViewError> {
        self.app_control()
            .user_views()
            .get(owner, view_id)
            .map(|(binding, _)| binding)
            .ok_or_else(|| {
                failure(
                    "unknown_view",
                    "no open App view of the person has that id; open it with OpenUserAppView",
                )
            })
    }

    /// Returns `Ok` only after the person allowed (approval) or confirmed (person_confirmed)
    /// this call on their kernel-wide card.
    #[allow(clippy::too_many_arguments)]
    async fn ask_the_person_here(
        &self,
        owner: &str,
        view_id: &str,
        binding: &AppViewBinding,
        action: &UiActionDeclaration,
        input: &Value,
        step: PersonStep,
        actor: &str,
        origin_machine: &str,
    ) -> Result<(), ViewError> {
        let mut frame = self
            .app_confirmation_frame(binding, &action.name)
            .await
            .map_err(|error| failure("card_unavailable", error.to_string()))?;
        if let PersonStep::Confirmation = step {
            frame.preview = Some(
                self.remote_preview(owner, view_id, binding, action, input, actor)
                    .await?,
            );
        }
        let card = person_card(step, action, input, frame, origin_machine)?;
        self.wait_for_the_person(owner, step, &action.name, card, input)
            .await
    }

    /// The App's own preview rows of this input, as the Room's confirmation card shows them.
    async fn remote_preview(
        &self,
        owner: &str,
        view_id: &str,
        binding: &AppViewBinding,
        action: &UiActionDeclaration,
        input: &Value,
        actor: &str,
    ) -> Result<Vec<crate::local::AppConfirmationPreviewRow>, ViewError> {
        let preview_tool = action.confirmation_view.clone().ok_or_else(|| {
            failure(
                "confirmation_unavailable",
                "The signed action names no preview for the person to confirm",
            )
        })?;
        let mut tracked = self
            .app_control()
            .views()
            .track_call(view_id, view_id, None);
        let prepared = self
            .invoke_user_app_view_call_classified(
                owner,
                view_id,
                binding,
                &preview_tool,
                input.clone(),
                &mut tracked,
                crate::runtime::state::app_view_runtime::ViewCaller::RemoteAssistant {
                    actor,
                    approved: false,
                },
            )
            .await
            .map_err(|classified| classified.error)?;
        validate_confirmation_preview_for_installation(
            &prepared,
            self.app_control().client_view_vault(),
            &binding.owner,
            &binding.installation,
        )
        .map_err(|error| failure(error.code(), error.to_string()))
    }

    /// Shows `card` on the person's kernel-wide board and waits for their answer, the
    /// deadline, or the caller giving up (which withdraws the card).
    pub(super) async fn wait_for_the_person(
        &self,
        owner: &str,
        step: PersonStep,
        action: &str,
        card: RuntimeInteraction,
        input: &Value,
    ) -> Result<(), ViewError> {
        let id = card.id().to_owned();
        // The exact input, for `InspectAppConfirmationInput` while the card is live.
        let _input = matches!(step, PersonStep::Confirmation).then(|| {
            self.app_control().confirmation_inputs().insert(
                id.clone(),
                owner.to_owned(),
                ACCESS_INTERACTION_SCOPE.to_owned(),
                serde_json::to_string_pretty(input).unwrap_or_default(),
            )
        });
        let receiver = self
            .create_kernel_operation_interaction(
                crate::runtime::state::InteractionSurface::named(step.card_type()),
                ACCESS_INTERACTION_SCOPE,
                owner,
                card,
            )
            .await
            .map_err(|error| failure("card_unavailable", error.to_string()))?;
        let _close = CloseInteractionOnDrop {
            state: self.clone(),
            session_id: ACCESS_INTERACTION_SCOPE.to_owned(),
            interaction_id: id.clone(),
            handed_over: None,
        };
        let state = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(
                REMOTE_ASSISTANT_CARD_TIMEOUT_SEC,
            ))
            .await;
            let _ = state
                .timeout_runtime_interaction(ACCESS_INTERACTION_SCOPE, &id)
                .await;
        });
        let answer = receiver.await.ok();
        // The same codes and words as the Room's approval and confirmation cards.
        let (verb, yes, declined, expired) = match step {
            PersonStep::Approval => (
                "approve",
                "allow_once",
                "approval_denied",
                "approval_timed_out",
            ),
            PersonStep::Confirmation => (
                "confirm",
                CONFIRM_CHOICE_ID,
                "confirmation_declined",
                "confirmation_expired",
            ),
        };
        match answer.as_ref().and_then(|answer| answer.explicit_choice()) {
            Some(choice) if choice == yes => Ok(()),
            Some(_) => Err(failure(
                declined,
                format!(
                    "The person did not {verb} {action}. Nothing ran. Do not retry it unless they ask."
                ),
            )),
            None => Err(failure(
                expired,
                format!("The person did not answer about {action} in time. Nothing ran."),
            )),
        }
    }
}

impl PersonStep {
    /// The Room's card type for the same decision, so every client renders it as it does there.
    fn card_type(self) -> &'static str {
        match self {
            Self::Approval => "provider_native_permission",
            Self::Confirmation => "app_view_confirmation",
        }
    }
}

/// The person's card for a remote assistant's call: the Room's App approval or confirmation
/// card, with no agent, naming the machine the assistant asks from.
pub(super) fn person_card(
    step: PersonStep,
    action: &UiActionDeclaration,
    input: &Value,
    mut frame: crate::local::AppConfirmationFrame,
    origin_machine: &str,
) -> Result<RuntimeInteraction, ViewError> {
    let asks = format!(
        "Your assistant on {origin_machine} asks to run {} in {} on this machine.",
        action.name, frame.app_name
    );
    // The Room cards' choices, so an answer means the same on either board.
    let choice = |id: &str, label: &str, value: &str, style| {
        RuntimeInteractionChoice::new(id, label, value, Some(style))
    };
    let card = match step {
        PersonStep::Approval => {
            let id = format!("app-view-action-{:032x}", rand::random::<u128>());
            let shown: String = serde_json::to_string(input)
                .unwrap_or_default()
                .chars()
                .take(2000)
                .collect();
            RuntimeInteraction::for_kernel_operation(
                &id,
                format!("{REMOTE_ASSISTANT_OPERATION}{id}"),
                format!("Approve {} in {}?", action.name, frame.app_name),
                format!(
                    "{asks}\nWhy it needs approval: {}\nInput: {shown}",
                    action
                        .approval_reason
                        .as_deref()
                        .unwrap_or("the App marked it as needing approval"),
                ),
                vec![
                    choice(
                        "allow_once",
                        "Allow once",
                        "allow",
                        RuntimeInteractionChoiceStyle::Primary,
                    ),
                    choice(
                        "deny",
                        "Deny",
                        "deny",
                        RuntimeInteractionChoiceStyle::Danger,
                    ),
                ],
            )
        }
        PersonStep::Confirmation => {
            if frame.preview.is_none() {
                return Err(failure(
                    "confirmation_unavailable",
                    "This action needs a confirmation preview from the App's backend.",
                ));
            }
            let id = format!("app-confirm-{:032x}", rand::random::<u128>());
            frame.input = format_confirmation_input(input, None, None);
            let message = format!(
                "{asks}\n{} by {} asks you to confirm {}.\nInput:\n{}",
                frame.app_name, frame.publisher_name, action.name, frame.input
            );
            RuntimeInteraction::for_kernel_operation(
                &id,
                format!("{REMOTE_ASSISTANT_OPERATION}{id}"),
                format!("Confirm {}", action.name),
                message,
                vec![
                    choice(
                        CONFIRM_CHOICE_ID,
                        "Confirm",
                        CONFIRM_CHOICE_ID,
                        RuntimeInteractionChoiceStyle::Primary,
                    ),
                    choice(
                        CANCEL_CHOICE_ID,
                        "Cancel",
                        CANCEL_CHOICE_ID,
                        RuntimeInteractionChoiceStyle::Danger,
                    ),
                ],
            )
            .as_choice()
            .with_app_confirmation(frame)
        }
    };
    Ok(card.with_timeout_sec(REMOTE_ASSISTANT_CARD_TIMEOUT_SEC))
}

fn stale_release() -> ViewError {
    failure(
        "APP_VIEW_STALE",
        "The signed App release changed; reopen the view",
    )
}
