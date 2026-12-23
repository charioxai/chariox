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
            None,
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
        self.wait_for_the_person(owner, view_id, step, &action.name, card, input)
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
                None,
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
        view_id: &str,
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
        // The call is using the person's view while it waits (`keep_view_leased`).
        let answer = tokio::select! {
            answer = receiver => answer.ok(),
            never = self.keep_view_leased(owner, view_id) => match never {},
        };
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
    // Every word comes from the card's registered copy (docs/runtime-card-types.json).
    let card_type = step.card_type();
    let copy = |key: &str, values: &[(&str, &str)]| {
        crate::runtime::state::calls_runtime::card_copy(card_type, key, values)
    };
    // The Room cards' choices, so an answer means the same on either board.
    let choice = |id: &str, key: &str, value: &str, style| {
        RuntimeInteractionChoice::new(id, copy(key, &[]), value, Some(style))
    };
    let names = [
        ("machine", origin_machine),
        ("action", action.name.as_str()),
        ("app", frame.app_name.as_str()),
    ];
    let card = match step {
        PersonStep::Approval => {
            let id = format!("app-view-action-{:032x}", rand::random::<u128>());
            let shown: String = serde_json::to_string(input)
                .unwrap_or_default()
                .chars()
                .take(2000)
                .collect();
            let reason = action
                .approval_reason
                .clone()
                .unwrap_or_else(|| copy("remote_assistant_app_reason", &[]));
            let mut body = names.to_vec();
            body.extend([("reason", reason.as_str()), ("input", shown.as_str())]);
            RuntimeInteraction::for_kernel_operation(
                &id,
                format!("{REMOTE_ASSISTANT_OPERATION}{id}"),
                copy("remote_assistant_app_title", &names),
                copy("remote_assistant_app_body", &body),
                vec![
                    choice(
                        "allow_once",
                        "allow_once",
                        "allow",
                        RuntimeInteractionChoiceStyle::Primary,
                    ),
                    choice(
                        "deny",
                        "deny",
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
            let shown = format_confirmation_input(input, None, None);
            frame.input = shown.clone();
            let (title, message, choices) = if let Some(parts) =
                crate::runtime::client_app_view_confirm::mail_send_card_parts(&frame)
            {
                parts
            } else {
                let mut body = names.to_vec();
                body.extend([
                    ("publisher", frame.publisher_name.as_str()),
                    ("input", shown.as_str()),
                ]);
                (
                    copy("remote_assistant_title", &names),
                    copy("remote_assistant_body", &body),
                    vec![
                        choice(
                            CONFIRM_CHOICE_ID,
                            "confirm",
                            CONFIRM_CHOICE_ID,
                            RuntimeInteractionChoiceStyle::Primary,
                        ),
                        choice(
                            CANCEL_CHOICE_ID,
                            "cancel",
                            CANCEL_CHOICE_ID,
                            RuntimeInteractionChoiceStyle::Danger,
                        ),
                    ],
                )
            };
            RuntimeInteraction::for_kernel_operation(
                &id,
                format!("{REMOTE_ASSISTANT_OPERATION}{id}"),
                title,
                message,
                choices,
            )
            .into_choice()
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
