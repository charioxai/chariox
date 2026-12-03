//! A `person_confirmed` App action. The App previews the exact input, either in its own
//! signed component in an App Tab or, when its backend serves the view and no Tab exists,
//! as plain rows its backend answers; the kernel frames that preview with the verified App
//! and publisher and asks the person on one card. Only the person's Confirm lets the action
//! run: no grant or session approval stands in for it, and no agent may answer the card.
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

/// The App's own Tab and origin: a preview is shown from there only.
fn confirmation_tab(context: &ViewContext) -> Result<(String, u64, String), ViewError> {
    let ViewHost::User { retained, .. } = &context.host else {
        return Err(failure(
            "confirmation_unavailable",
            "This action needs the person's confirmation in an App Tab: open the App in a Tab first.",
        ));
    };
    let view = &retained.1;
    let browser = view.browser.as_ref().ok_or_else(|| {
        failure(
            "confirmation_unavailable",
            "This action needs a declared confirmationView tool or an App Tab for confirmation.",
        )
    })?;
    Ok((
        browser.tab_id.clone(),
        browser.generation,
        view.origin.clone(),
    ))
}

/// Whether this confirmation runs on the tabless Desktop/backend `confirmationView` rows path
/// (either a backend-served view or a Desktop client view with no browser Tab and a declared
/// `confirmationView` tool).
fn uses_backend_confirmation_preview(context: &ViewContext, action: &UiActionDeclaration) -> bool {
    match &context.host {
        ViewHost::Backend { .. } => true,
        ViewHost::User { retained, .. } => {
            retained.1.browser.is_none()
                && action
                    .confirmation_view
                    .as_deref()
                    .is_some_and(|tool| !tool.trim().is_empty())
        }
        ViewHost::Room => false,
    }
}

/// An abandoned call (the turn ended while the card waited) still removes its preview, in
/// the view's turn so a later preview is not cleared by mistake.
struct PreviewCleanup {
    state: KernelRuntimeState,
    context: Option<ViewContext>,
}

impl Drop for PreviewCleanup {
    fn drop(&mut self) {
        let (Some(context), Ok(handle)) =
            (self.context.take(), tokio::runtime::Handle::try_current())
        else {
            return;
        };
        let state = self.state.clone();
        handle.spawn(async move {
            if let Ok(_turn) = state.view_turn(&context).await {
                let _ = state
                    .view_call(&context, ViewAgentCallKind::ClearConfirmation, None, None)
                    .await;
            }
        });
    }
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
    /// Returns `Ok` only after the person confirmed this invocation. The caller holds the
    /// view's turn, so nothing else runs in the page while its preview is shown.
    pub(super) async fn confirm_view_action(
        &self,
        run_id: &str,
        agent: &crate::agent::AgentInstance,
        context: &ViewContext,
        action: &UiActionDeclaration,
        input: &Value,
    ) -> Result<(), ViewError> {
        let uses_preview_rows = uses_backend_confirmation_preview(context, action);
        if !uses_preview_rows {
            confirmation_tab(context)?;
        }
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
        self.view_still_bound(context)?;
        let mut frame = self
            .app_confirmation_frame(&context.binding, &action.name)
            .await
            .map_err(|error| failure("confirmation_unavailable", error.to_string()))?;
        let registrations = self
            .view_call(context, ViewAgentCallKind::Registrations, None, None)
            .await?;
        declared_actions::check_registered(&context.declared, &registrations, &action.name)
            .map_err(action_error)?;
        let prepared = self
            .view_call(
                context,
                ViewAgentCallKind::PrepareConfirmation,
                Some((&action.name, input.clone())),
                None,
            )
            .await?;
        if uses_preview_rows {
            let vault = self.app_control().client_view_vault();
            let validated = match &context.host {
                ViewHost::User { owner, view_id, .. } => {
                    let scope = VaultMaskScopeKey {
                        owner_id: owner.clone(),
                        installation_id: context.binding.installation.clone(),
                        view_id: view_id.clone(),
                    };
                    validate_confirmation_preview(&prepared, Some(vault), Some(&scope))
                }
                ViewHost::Backend { .. } | ViewHost::Room => {
                    validate_confirmation_preview_for_installation(
                        &prepared,
                        vault,
                        &context.binding.owner,
                        &context.binding.installation,
                    )
                }
            };
            frame.preview =
                Some(validated.map_err(|error| failure(error.code(), error.to_string()))?);
        }
        let mut preview = PreviewCleanup {
            state: self.clone(),
            context: (!uses_preview_rows).then(|| context.clone()),
        };
        let decision = self
            .ask_person_to_confirm(run_id, agent, context, frame, input)
            .await;
        // Every way out removes the preview from the page, when a page showed it.
        let cleared = self
            .view_call(context, ViewAgentCallKind::ClearConfirmation, None, None)
            .await;
        preview.context = None;
        decision?;
        cleared?;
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
        let session_id = agent.session_id();
        let id = generate_confirmation_id();
        // The App's own page shows the preview in a protected region; a backend or Desktop
        // `confirmationView` preview travels as plain rows in the frame with no browser region.
        let view = if frame.preview.is_some() {
            None
        } else {
            let (tab_id, generation, origin) = confirmation_tab(context)?;
            let (tab_id, origin) = (tab_id.as_str(), origin.as_str());
            let view = self
                .resolve_app_confirmation_view(session_id, agent.id(), &id, tab_id, generation)
                .await
                .map_err(unavailable)?;
            if view.browser_region.origin != origin.trim_end_matches('/') {
                self.release_app_confirmation_view(agent.id(), &id, tab_id)
                    .await;
                return Err(failure(
                    "confirmation_unavailable",
                    "The preview is not shown by the App's own page",
                ));
            }
            Some(view)
        };
        let action_name = frame.action_name.clone();
        // The exact input the agent supplied is formatted verbatim for the owner: Confirm runs
        // this exact payload, so the owner must never see a placeholder for an unrelated value
        // that the action still receives.
        let frame = AppConfirmationFrame {
            input: format_confirmation_input(input, None, None),
            ..frame
        };
        let interaction =
            build_confirmation_interaction(id.clone(), agent.id(), frame, CONFIRMATION_TIMEOUT_SEC)
                .with_native_origin(self.owned.capture_native_interaction_origin(
                    session_id,
                    agent.id(),
                    run_id,
                ));
        let interaction = match view {
            Some(view) => interaction.with_view(view),
            None => interaction,
        };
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
        self.resume_browser_region_cards();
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
