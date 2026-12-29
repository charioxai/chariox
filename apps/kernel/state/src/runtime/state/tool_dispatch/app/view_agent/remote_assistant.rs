// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! An assistant of the owner on another machine calls a declared action in the person's open
//! App view on this machine (rows 1176, 1182). Its kernel vouched for it (`OnBehalfOf.assistant`);
//! the call runs attributed to `assistant@<origin kernel>`, never as the person. The person's
//! switches hold for it as for any agent. No agent or Room of this machine holds the call, so a
//! call they have to be asked about asks on their own kernel-wide card here, the same card a Room
//! shows, in their Inbox on every client. The forwarded call waits on it.

use super::gate::{named_account, refused, turned_off, unanswered, unnamed_account, Call, Door};
use super::*;
use crate::runtime::client_app_view_confirm::{
    card_parts, format_confirmation_input, validate_confirmation_preview_for_installation, Asker,
    ALWAYS_CHOICE_ID, CONFIRM_CHOICE_ID, REMOTE_ASSISTANT_CARD_TIMEOUT_SEC,
    REMOTE_ASSISTANT_OPERATION,
};
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
use crate::runtime::state::app_view_runtime::ViewCaller;
use crate::runtime::state::runtime_vault_unlock_state::CloseInteractionOnDrop;
use chariox_app_package::v2::AgentActionGroup;

/// The assistant's call, as this machine knows it.
#[derive(Clone, Copy)]
pub struct RemoteCall<'a> {
    pub owner: &'a str,
    pub view_id: &'a str,
    pub actor: &'a str,
    pub origin_machine: &'a str,
}

impl KernelRuntimeState {
    pub async fn invoke_person_view_for_remote_assistant(
        &self,
        owner: &str,
        view_id: &str,
        name: &str,
        input: Value,
        actor: &str,
        origin_machine: &str,
    ) -> Result<Value, ViewError> {
        let call = RemoteCall {
            owner,
            view_id,
            actor,
            origin_machine,
        };
        let binding = self.persons_view(owner, view_id)?;
        let (_, facts) = self
            .check_inspected_release(None, &binding)
            .await
            .map_err(|_| stale_release())?;
        self.app_control()
            .user_views()
            .renew(owner, view_id, tokio::time::Instant::now());
        if name == "chariox.lease" {
            let lease_ms = self
                .app_control()
                .user_views()
                .lease_duration(view_id)
                .unwrap_or(crate::runtime::user_app_views::ASSISTANT_LEASE)
                .as_millis();
            return Ok(json!({ "lease_ms": lease_ms }));
        }
        if name == "chariox.methods" {
            let rules = self.agent_rules_for(&binding, &facts).await?;
            return Ok(assistant_methods_payload(&binding, &facts, &rules));
        }
        let action = declared_actions::find_declared(&facts.declared, name)
            .map_err(|err| with_methods_discovery_hint(action_error(err)))?;
        declared_actions::check_input(action, &input).map_err(action_error)?;
        let (input, by_person) = match self
            .remote_door(call, &binding, &facts, name, input.into())
            .await?
        {
            Door::Open(admitted) => (admitted.input, admitted.by_person),
            Door::Off(group) => return Err(turned_off(&group)),
            Door::Ask { group, call: asked } => {
                let always = self
                    .ask_the_person_here(call, &binding, &facts, &group, name, &asked.input)
                    .await?;
                // First the release: rules read with an old one's groups would be carried back.
                self.check_inspected_release(None, &binding)
                    .await
                    .map_err(|_| stale_release())?;
                if self.agent_rules_for(&binding, &facts).await?.switch(&group) == AgentSwitch::Off
                {
                    return Err(turned_off(&group));
                }
                if always {
                    self.except_agent(&binding, &group, call.actor, &asked)
                        .await?;
                }
                (asked.input, true)
            }
        };
        // The answer is for the view and release the person saw.
        let current = self.persons_view(owner, view_id)?;
        if current.generation != binding.generation || current.installation != binding.installation
        {
            return Err(stale_release());
        }
        self.run_for_remote(call, &binding, name, input, by_person)
            .await
    }

    async fn remote_door(
        &self,
        call: RemoteCall<'_>,
        binding: &AppViewBinding,
        facts: &AppFacts,
        name: &str,
        asked: Call,
    ) -> Result<Door, ViewError> {
        let door = self.door(binding, facts, call.actor, name, asked).await?;
        let Door::Ask { group, call: asked } = &door else {
            return Ok(door);
        };
        let Some((field, known)) = unnamed_account(group, &asked.input) else {
            return Ok(door);
        };
        let answer = self
            .run_for_remote(call, binding, backend::ACCOUNT_TOOL, known, false)
            .await;
        let Some(account) = named_account(field, answer) else {
            return Ok(door);
        };
        let asked = asked.clone().with_account(facts, name, account);
        self.door(binding, facts, call.actor, name, asked).await
    }

    /// Runs a function of the App through the person's own view, as the assistant's call.
    async fn run_for_remote(
        &self,
        call: RemoteCall<'_>,
        binding: &AppViewBinding,
        tool: &str,
        input: Value,
        approved: bool,
    ) -> Result<Value, ViewError> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(answer) = backend::test_backend::answer(call.view_id, tool, &input, approved) {
            return answer;
        }
        let mut tracked = self
            .app_control()
            .views()
            .track_call(call.view_id, call.view_id, None);
        self.invoke_user_app_view_call_classified(
            call.owner,
            call.view_id,
            binding,
            tool,
            input,
            &mut tracked,
            ViewCaller::RemoteAssistant {
                actor: call.actor,
                approved,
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

    /// Returns `Ok` only after the person said yes to this call on their kernel-wide card, with
    /// `true` when they said it for later calls about the same thing too.
    async fn ask_the_person_here(
        &self,
        call: RemoteCall<'_>,
        binding: &AppViewBinding,
        facts: &AppFacts,
        group: &AgentActionGroup,
        name: &str,
        input: &Value,
    ) -> Result<bool, ViewError> {
        let mut frame = self
            .app_confirmation_frame(binding, group, name)
            .await
            .map_err(|error| failure("card_unavailable", error.to_string()))?;
        if let Some(preview_tool) = facts.preview_of(name) {
            let prepared = self
                .run_for_remote(call, binding, preview_tool, input.clone(), false)
                .await?;
            let rows = validate_confirmation_preview_for_installation(
                &prepared,
                self.app_control().client_view_vault(),
                &binding.owner,
                &binding.installation,
            );
            frame.preview = Some(rows.map_err(|error| failure(error.code(), error.to_string()))?);
        }
        let card = person_card(input, frame, call.origin_machine);
        match self
            .wait_for_the_person(call, card, input)
            .await?
            .as_deref()
        {
            Some(CONFIRM_CHOICE_ID) => Ok(false),
            Some(ALWAYS_CHOICE_ID) => Ok(true),
            Some(_) => Err(refused(&group.name)),
            None => Err(unanswered(
                &group.name,
                REMOTE_ASSISTANT_CARD_TIMEOUT_SEC / 60,
            )),
        }
    }

    /// Shows `card` on the person's kernel-wide board and waits for their choice, the
    /// deadline, or the caller giving up (which withdraws the card).
    pub async fn wait_for_the_person(
        &self,
        call: RemoteCall<'_>,
        card: RuntimeInteraction,
        input: &Value,
    ) -> Result<Option<String>, ViewError> {
        let id = card.id().to_owned();
        // The exact input, for `InspectAppConfirmationInput` while the card is live.
        let _input = self.app_control().confirmation_inputs().insert(
            id.clone(),
            call.owner.to_owned(),
            ACCESS_INTERACTION_SCOPE.to_owned(),
            serde_json::to_string_pretty(input).unwrap_or_default(),
        );
        let receiver = self
            .create_kernel_operation_interaction(
                crate::runtime::state::InteractionSurface::named("app_view_confirmation"),
                ACCESS_INTERACTION_SCOPE,
                call.owner,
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
            never = self.keep_view_leased(call.owner, call.view_id) => match never {},
        };
        Ok(answer
            .as_ref()
            .and_then(|answer| answer.explicit_choice())
            .map(str::to_owned))
    }
}

/// The person's card for a remote assistant's call: the Room's card, with no agent, naming the
/// machine the assistant asks from.
pub fn person_card(
    input: &Value,
    mut frame: crate::local::AppConfirmationFrame,
    origin_machine: &str,
) -> RuntimeInteraction {
    let id = format!("app-confirm-{:032x}", rand::random::<u128>());
    frame.input = format_confirmation_input(input, None, None);
    let (title, message, choices) = card_parts(&frame, Asker::AssistantOn(origin_machine));
    RuntimeInteraction::for_kernel_operation(
        &id,
        format!("{REMOTE_ASSISTANT_OPERATION}{id}"),
        title,
        message,
        choices,
    )
    .into_choice()
    .with_app_confirmation(frame)
    .with_timeout_sec(REMOTE_ASSISTANT_CARD_TIMEOUT_SEC)
}

fn stale_release() -> ViewError {
    failure(
        "APP_VIEW_STALE",
        "The signed App release changed; reopen the view",
    )
}
