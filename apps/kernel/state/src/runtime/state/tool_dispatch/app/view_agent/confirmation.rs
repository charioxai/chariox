//! The one card for an agent's call the person has to be asked about. The kernel frames it with
//! the verified App and publisher, the group's name and what its facts mean; the App's backend
//! previews the exact input as plain rows, where it can. Only the person's answer lets the
//! action run: no agent may answer the card.

use super::gate::Call;
use super::*;
use crate::local::AppConfirmationFrame;
use crate::runtime::client_app_view_confirm::{
    build_confirmation_interaction, format_confirmation_input,
    validate_confirmation_preview_for_installation, ALWAYS_CHOICE_ID, CONFIRMATION_TIMEOUT_SEC,
    CONFIRM_CHOICE_ID,
};
use chariox_app_package::v2::AgentActionGroup;

/// The rows a backend answered, within what a card shows: an object with only `rows`, at most
/// twelve of `{label, value}` plain text with nothing else in them.
#[cfg(any(test, feature = "test-support"))]
pub fn checked_preview(
    answer: Value,
) -> Result<Vec<crate::local::AppConfirmationPreviewRow>, ViewError> {
    crate::runtime::client_app_view_confirm::validate_confirmation_preview(&answer, None, None)
        .map_err(|error| failure(error.code(), error.to_string()))
}

impl KernelRuntimeState {
    /// Returns `Ok` only after the person said yes to this call, with `true` when they said it
    /// for later calls about the same thing too.
    pub async fn ask_person(
        &self,
        run_id: &str,
        agent: &crate::agent::AgentInstance,
        context: &ViewContext,
        group: &AgentActionGroup,
        name: &str,
        call: &Call,
    ) -> Result<bool, ViewError> {
        let current_turn = || {
            self.authorize_room_provider_epoch(Some(agent.id()), Some(run_id))
                .map_err(|_| {
                    failure(
                        "confirmation_expired",
                        "The question belongs to a turn that has ended",
                    )
                })
        };
        current_turn()?;
        context.authority.check()?;
        let mut frame = self
            .app_confirmation_frame(&context.binding, group, name)
            .await
            .map_err(|error| failure("confirmation_unavailable", error.to_string()))?;
        if context.facts.preview_of(name).is_some() {
            self.check_registered(context, name).await?;
            let prepared = self
                .view_call(
                    context,
                    BackendCall::PrepareConfirmation(name, call.input.clone()),
                )
                .await?;
            let rows = validate_confirmation_preview_for_installation(
                &prepared,
                self.app_control().client_view_vault(),
                &context.binding.owner,
                &context.binding.installation,
            );
            frame.preview = Some(rows.map_err(|error| failure(error.code(), error.to_string()))?);
        }
        let always = self
            .wait_for_answer(run_id, agent, context, group, frame, call)
            .await?;
        current_turn()?;
        self.ensure_context_current(context).await?;
        context.authority.check()?;
        Ok(always)
    }

    pub async fn wait_for_answer(
        &self,
        run_id: &str,
        agent: &crate::agent::AgentInstance,
        context: &ViewContext,
        group: &AgentActionGroup,
        frame: AppConfirmationFrame,
        call: &Call,
    ) -> Result<bool, ViewError> {
        let unavailable =
            |error: DaemonError| failure("confirmation_unavailable", error.to_string());
        let session_id = agent.session_id();
        let id = format!("app-confirm-{:032x}", rand::random::<u128>());
        let action_name = frame.action_name.clone();
        // Store the exact kernel-held confirmed input JSON for paginated read-only
        // inspection via `InspectAppConfirmationInput` while this card is live: the guard goes
        // with the card, so it outlives a dropped call and leaves when the card closes.
        let full_input = serde_json::to_string_pretty(&call.input).unwrap_or_default();
        let input_guard = self.app_control().confirmation_inputs().insert(
            id.clone(),
            context.binding.owner.clone(),
            session_id.to_owned(),
            full_input,
        );
        // The exact input is formatted here once: the card's frame carries it to every client,
        // and `build_confirmation_interaction` formats the card's title, message, and choices.
        let frame = AppConfirmationFrame {
            input: format_confirmation_input(&call.input, None, None),
            ..frame
        };
        let interaction =
            build_confirmation_interaction(id.clone(), agent.id(), frame, CONFIRMATION_TIMEOUT_SEC)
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
            .unwrap_or_else(|| group.name.clone());
        let receiver = self
            .create_runtime_interaction(
                crate::runtime::state::InteractionSurface::named("app_view_confirmation"),
                session_id,
                interaction,
            )
            .await
            .map_err(unavailable)?;
        // Row 1216: the card outlives the call and the turn. A yes that arrives after them
        // runs exactly this input then, after the same checks, and the agent reads the outcome.
        let late = LateConfirmation {
            agent_id: agent.id().to_owned(),
            context: context.clone(),
            group: group.clone(),
            action_name,
            call: call.clone(),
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
            never = self.keep_bound_view_leased(context) => match never {},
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
                "The question belongs to a turn that has ended; its outcome is in your inbox",
            ));
        }
        drop(card);
        match resolution
            .ok()
            .as_ref()
            .and_then(|answer| answer.explicit_choice())
        {
            Some(CONFIRM_CHOICE_ID) => Ok(false),
            Some(ALWAYS_CHOICE_ID) => Ok(true),
            Some(_) => Err(gate::refused(&group.name)),
            None => Err(gate::unanswered(&group.name, CONFIRMATION_TIMEOUT_SEC / 60)),
        }
    }
}

/// What a yes that arrives after its call runs: exactly the input the card showed.
#[derive(Clone)]
struct LateConfirmation {
    agent_id: String,
    context: ViewContext,
    group: AgentActionGroup,
    action_name: String,
    call: Call,
}

/// The inbox payload holds at most this much of an action's answer.
const LATE_RESULT_LIMIT: usize = 4_096;

impl KernelRuntimeState {
    /// Runs an allowed action whose call is gone, after the checks the call would have made (the
    /// agent still exists, its grant, the App's binding and generation are current, the person
    /// did not turn it off since), and
    /// says what happened in the Room and in the agent's inbox. A refused run starts nothing.
    async fn run_late_confirmation(
        &self,
        late: LateConfirmation,
        resolution: crate::runtime::state::card_call::Resolution,
    ) -> Value {
        let LateConfirmation {
            agent_id,
            context,
            group,
            action_name,
            call,
        } = late;
        let session = context.session.clone();
        let choice = resolution
            .as_ref()
            .ok()
            .and_then(|answer| answer.explicit_choice());
        let confirmed = matches!(choice, Some(CONFIRM_CHOICE_ID | ALWAYS_CHOICE_ID));
        let (status, message, result) = if !confirmed {
            let answer = match choice {
                Some(_) => gate::refused(&group.name),
                None => gate::unanswered(&group.name, CONFIRMATION_TIMEOUT_SEC / 60),
            };
            ("not_confirmed", answer.message, None)
        } else if self
            .owned
            .agent_store
            .get_agent(&agent_id)
            .map_or(true, |agent| agent.archived())
        {
            (
                "refused",
                format!(
                    "The person said yes to {}, but its agent is gone, so nothing ran.",
                    group.name
                ),
                None,
            )
        } else {
            let approved = ViewContext {
                approved: true,
                ..context
            };
            let run = async {
                // First the release: rules read with an old one's groups would be carried back.
                self.ensure_context_current(&approved).await?;
                if self.agent_rules(&approved).await?.switch(&group) == AgentSwitch::Off {
                    return Err(gate::turned_off(&group));
                }
                if choice == Some(ALWAYS_CHOICE_ID) {
                    self.except_agent(&approved.binding, &group, &agent_id, None, &call)
                        .await?;
                }
                self.run_in_view(&approved, &action_name, call.input).await
            };
            match run.await {
                Ok(answer) => (
                    "ran",
                    format!("The person said yes to {} after your call ended; {action_name} ran with the input of the card.", group.name),
                    Some(answer),
                ),
                Err(error) => (
                    "refused",
                    format!(
                        "The person said yes to {} after your call ended, but it did not run ({}): {}",
                        group.name, error.code, error.message
                    ),
                    None,
                ),
            }
        };
        if confirmed {
            let notice_kind = if status == "refused" {
                crate::history::RuntimeNoticeKind::Error
            } else {
                crate::history::RuntimeNoticeKind::Internal
            };
            self.owned.record_notice_for_agent_with_kind(
                &session,
                None,
                Some(&agent_id),
                self.owned
                    .attachment_store
                    .list_session_attachment_ids(&session),
                notice_kind,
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
