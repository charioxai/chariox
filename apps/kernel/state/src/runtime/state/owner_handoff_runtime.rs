//! MP-08 / MP-10 / MP-11 A07 (protocol 477): protected owner hand-off.
//!
//! An agent that must not or cannot perform one browser step (a model
//! refusal, a site that disallows automation, a human verification, an owner
//! authorization) asks the owner for exactly one bound action. The kernel
//! validates the observed target, registers a `hand_off` obligation and one
//! kernel-owned interaction on every terminal of the session. Only the owner's
//! Chariox terminal answers it; the first answer is claimed before any I/O.
//! Typed values go from that answer straight to the bound field under
//! observation protection. The agent learns only the safe outcome, through
//! its durable inbox, and must re-read the page to verify the result.
use super::kernel_browser_runtime::host_error;
use super::*;
use crate::local::{HandoffOutcome, HandoffResponseAction, HandoffStatus, RespondToHandoffRequest};
use crate::runtime::browser_controller_action::BrowserLocatorAction;
use crate::runtime::browser_controller_snapshot::BrowserControllerStructuredSnapshot;
use crate::runtime::kernel_browser_host::{KernelBrowserAdmission, KernelBrowserHost};
use crate::session::{
    bounded_display_text, HandoffChangeLine, HandoffKind, HandoffReason, HandoffTarget,
    RuntimeHandoff, RuntimeInteraction, RuntimeInteractionChoice,
};
use crate::transport::runtime_tools::{RuntimeToolResult, RuntimeToolSpec};
use serde_json::json;

pub const HANDOFF: &str = "chariox.handoff.request";
pub const HANDOFF_OBLIGATION_KIND: &str = "hand_off";
pub const DEFAULT_TIMEOUT_SEC: u64 = 900;

pub fn is_handoff_interaction_id(id: &str) -> bool {
    id.starts_with("handoff-")
}

pub mod contract;
use contract::*;

pub mod browser;
pub mod claim;
pub mod lifecycle;
#[cfg(any(test, feature = "test-support"))]
pub use claim::HandoffClaimGuard;

impl KernelRuntimeState {
    /// MP-11 A07: tabs reserved by a pending or in-flight claimed owner hand-off.
    /// Fails closed (`HandoffTabReservation::All`) when reservation state cannot be verified.
    pub fn handoff_reserved_tabs(
        &self,
        user: &str,
    ) -> crate::runtime::kernel_browser_actors::HandoffTabReservation {
        use crate::runtime::kernel_browser_actors::HandoffTabReservation;
        let mut tabs = match self.pending_handoffs_for_owner(user) {
            Ok(handoffs) => handoffs
                .into_iter()
                .map(|handoff| handoff.target.tab_id)
                .collect::<std::collections::BTreeSet<_>>(),
            Err(error) => {
                tracing::error!(%error, "could not verify the owner hand-off tab reservation");
                return HandoffTabReservation::All;
            }
        };
        let Ok(claims) = self
            .owned
            .handoff_claims
            .lock()
            .map(|claims| claims.clone())
        else {
            return HandoffTabReservation::All;
        };
        for id in claims {
            let Some(event) = self
                .owned
                .durable_state_store
                .load_subject_events_by_kind(&id, "handoff.claimed", 1)
                .ok()
                .and_then(|events| events.last().cloned())
            else {
                return HandoffTabReservation::All;
            };
            let Some(room) = event.payload["room"].as_str() else {
                return HandoffTabReservation::All;
            };
            let Ok(session) = self.owned.session_store.get_session(room) else {
                return HandoffTabReservation::All;
            };
            if self.provider_account_authority_owner_user_id(session.owner_user_id()) == user {
                let Ok(handoff) =
                    serde_json::from_value::<RuntimeHandoff>(event.payload["handoff"].clone())
                else {
                    return HandoffTabReservation::All;
                };
                tabs.insert(handoff.target.tab_id);
            }
        }
        HandoffTabReservation::Tabs(tabs)
    }

    /// MP-11 A07: a pending or in-flight owner step reserves its tab against
    /// every model mutation. Observation and authenticated owner input stay live.
    pub fn handoff_model_write_blocked(&self, user: &str, tab: Option<&str>) -> bool {
        match self.handoff_reserved_tabs(user) {
            crate::runtime::kernel_browser_actors::HandoffTabReservation::All => true,
            crate::runtime::kernel_browser_actors::HandoffTabReservation::Tabs(tabs) => match tab {
                Some(tab) => tabs.contains(tab),
                None => !tabs.is_empty(),
            },
        }
    }

    /// The tabs this owner's open hand-off cards bind: the person is asked to act in each.
    pub fn pending_handoff_tabs(&self, user: &str) -> std::collections::BTreeSet<String> {
        match self.pending_handoffs_for_owner(user) {
            Ok(handoffs) => handoffs
                .into_iter()
                .map(|handoff| handoff.target.tab_id)
                .collect(),
            Err(error) => {
                tracing::error!(%error, "could not read the owner hand-offs");
                BTreeSet::new()
            }
        }
    }

    /// Row 952: tabs currently held by an agent's open hand-off or browser-region card,
    /// so another agent does not take over or close a tab while the person is acting in that card.
    pub fn active_browser_card_holders(
        &self,
        user: &str,
    ) -> std::collections::BTreeMap<String, crate::session::EnvironmentActor> {
        let mut holders = std::collections::BTreeMap::new();
        let make_actor = |agent_id: &str| {
            let label = self
                .owned
                .agent_store
                .get_agent(agent_id)
                .ok()
                .and_then(|agent| agent.alias().map(str::to_owned))
                .unwrap_or_else(|| "(no-name)".to_string());
            crate::session::EnvironmentActor::new(
                format!("agent:{agent_id}"),
                crate::session::EnvironmentActorKind::Agent,
                label,
            )
        };
        for session in self.owned.session_store.list_all_sessions() {
            if self.provider_account_authority_owner_user_id(session.owner_user_id()) != user {
                continue;
            }
            for card in session.active_interactions() {
                if let Some(view) = card.view() {
                    if let Some(agent_id) = card.agent_id().filter(|id| !id.is_empty()) {
                        holders
                            .entry(view.browser_region.tab_id.clone())
                            .or_insert_with(|| make_actor(agent_id));
                    }
                }
            }
        }
        if let Ok(handoffs) = self.pending_handoffs_for_owner(user) {
            for handoff in handoffs {
                holders.insert(handoff.target.tab_id, make_actor(&handoff.agent_id));
            }
        }
        holders
    }

    pub fn pending_handoffs_for_owner(
        &self,
        user: &str,
    ) -> Result<Vec<RuntimeHandoff>, DaemonError> {
        Ok(self
            .owned
            .durable_state_store
            .pending_owner_handoffs(crate::session::unix_epoch_ms())?
            .into_iter()
            .filter(|record| {
                self.owned
                    .session_store
                    .get_session(&record.room)
                    .is_ok_and(|session| {
                        self.provider_account_authority_owner_user_id(session.owner_user_id())
                            == user
                    })
            })
            .map(|record| record.handoff)
            .collect())
    }

    pub fn owner_handoff_tool_spec(&self) -> Option<RuntimeToolSpec> {
        self.room_agent_tools_enabled().then(handoff_spec)
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn owner_handoff_spec_for_test() -> RuntimeToolSpec {
    handoff_spec()
}

impl KernelRuntimeState {
    /// The agent side: validate the observed target and create the obligation
    /// plus one owner interaction. Returns only identifiers and expiry.
    pub async fn kernel_browser_handoff(
        &self,
        agent: &crate::agent::AgentInstance,
        arguments: serde_json::Value,
        admission: KernelBrowserAdmission,
    ) -> Result<RuntimeToolResult, DaemonError> {
        if !self.room_agent_tools_enabled() {
            return Err(handoff_error("hand-off needs the room agent tools"));
        }
        let args: HandoffArgs = serde_json::from_value(arguments)
            .map_err(|_| handoff_error("invalid hand-off arguments"))?;
        let timeout_sec = args.timeout_sec.unwrap_or(DEFAULT_TIMEOUT_SEC);
        if !(crate::session::HANDOFF_MIN_TIMEOUT_SEC..=crate::session::HANDOFF_MAX_TIMEOUT_SEC)
            .contains(&timeout_sec)
        {
            return Err(handoff_error("hand-off timeout is out of range"));
        }
        if args.offer_vault_save && args.kind != HandoffKind::Secret {
            return Err(handoff_error("only a secret hand-off can offer Vault save"));
        }
        let explanation = bounded_display_text(
            &args.explanation,
            crate::session::HANDOFF_EXPLANATION_MAX_CHARS,
            true,
        );
        if explanation.is_empty() {
            return Err(handoff_error("hand-off explanation is required"));
        }
        let change = args
            .change
            .into_iter()
            .take(crate::session::HANDOFF_CHANGE_MAX_LINES)
            .map(|line| HandoffChangeLine {
                op: line.op,
                text: bounded_display_text(
                    &line.text,
                    crate::session::HANDOFF_CHANGE_LINE_MAX_CHARS,
                    false,
                ),
            })
            .collect::<Vec<_>>();
        let user = self.provider_account_authority_owner_user_id(agent.owner_user_id());
        let result = self
            .kernel_browser_operation_admitted(
                &user,
                Some(admission),
                "host.browser",
                json!({"op":"snapshot","tab_id":args.tab_id,"generation":args.generation}),
            )
            .await?;
        let snapshot: BrowserControllerStructuredSnapshot =
            serde_json::from_value(result["snapshot"].clone())
                .map_err(|_| handoff_error("invalid browser snapshot"))?;
        snapshot
            .validate(&snapshot.target_id, &args.document_id)
            .map_err(|_| handoff_error("stale_reference: take a fresh snapshot"))?;
        let node = snapshot
            .dom_nodes
            .iter()
            .find(|node| node.node_ref == args.node_ref)
            .ok_or_else(|| handoff_error("stale_reference: rediscover the target element"))?;
        if !node_accepts(args.kind, node) {
            return Err(handoff_error(match args.kind {
                HandoffKind::Click => "click hand-off needs an enabled element",
                HandoffKind::Code => "code hand-off needs an editable text field",
                HandoffKind::Secret => "secret hand-off needs an editable password field",
            }));
        }
        let (origin, path) = origin_and_path(
            snapshot
                .document_url_for_node(&args.node_ref)
                .map_err(host_error)?,
        )?;
        let label = node_label(&snapshot, &args.node_ref);
        let session = self.owned.session_store.get_session(agent.session_id())?;
        let owner = session.owner_user_id().to_owned();
        let obligation = self
            .register_room_dispatch_obligation(agent, HANDOFF_OBLIGATION_KIND, None)?
            .ok_or_else(|| handoff_error("hand-off needs the room agent tools"))?;
        let task_id = self
            .owned
            .durable_state_store
            .agent_tasks(Some(agent.session_id()), Some(agent.id()))?
            .into_iter()
            .find(|t| t.obligations.iter().any(|o| o.id == obligation))
            .map(|t| t.task_id)
            .ok_or_else(|| handoff_error("hand-off task unavailable"))?;
        let id = RuntimeHandoff::interaction_id(&obligation);
        let handoff = RuntimeHandoff {
            kind: args.kind,
            reason: args.reason,
            agent_id: agent.id().to_owned(),
            task_id,
            obligation_id: obligation.clone(),
            explanation,
            target: HandoffTarget {
                tab_id: args.tab_id,
                generation: args.generation,
                document_id: args.document_id,
                node_ref: args.node_ref,
                origin,
                path,
                label,
            },
            change,
            expires_at_ms: crate::session::unix_epoch_ms() + timeout_sec * 1000,
            save_to_vault_offered: args.offer_vault_save,
        };
        // Retain the full-URL fence privately. URLs may contain sensitive
        // query/fragment values, so only safe origin/path enter the projection.
        let binding = self.owned.durable_state_store.append_event("handoff.binding", Some(id.clone()),
            json!({"room":agent.session_id(),
                "document_url_digest":document_url_binding(snapshot.document_url_for_node(&handoff.target.node_ref).map_err(host_error)?)}));
        crate::runtime::room_dispatch_registration::reject_if_failed(
            &self.owned.durable_state_store,
            Some(&obligation),
            binding,
        )?;
        // Row 666 (Mac 11-26): a step the person does in the kernel browser shows the same live page view whichever tool
        // the agent picked. The hand-off target is an observed element of a kernel-browser Tab, so the card carries the
        // browser card's live region of it; the hand-off keeps its own outcomes. A view that cannot be resolved leaves
        // the card as before (text and Done in browser), never a refused hand-off.
        let view = match self
            .resolve_popup_view(
                agent.session_id(),
                agent.id(),
                &id,
                &crate::transport::runtime_tools::RequestPopupBrowserRegionArgs {
                    tab_id: handoff.target.tab_id.clone(),
                    reference: handoff.target.node_ref.clone(),
                    verification: None,
                    done_text: None,
                },
            )
            .await
        {
            Ok(view) => Some(view),
            Err(error) => {
                tracing::warn!(interaction_id=%id, error=%crate::secret_redaction::redact_secrets(&error.to_string()), "hand-off card registered without its live page view");
                None
            }
        };
        let registered = self
            .register_handoff_interaction(
                agent.session_id(),
                &owner,
                handoff.clone(),
                timeout_sec,
                view,
            )
            .await;
        crate::runtime::room_dispatch_registration::reject_if_failed(
            &self.owned.durable_state_store,
            Some(&obligation),
            registered,
        )?;
        self.finish_room_dispatch(Some(&obligation), Some(&id), || {})?;
        Ok(RuntimeToolResult {
            ok: true,
            payload: json!({
                "handoff_id": id,
                "obligation_id": obligation,
                "registration_id": format!("completion-{obligation}"),
                "status": "pending",
                "expires_at_ms": handoff.expires_at_ms,
                "next": "Call chariox.events.yield with this registration_id and a deadline after expires_at_ms, then end the turn. After waking, re-read the page and verify the result.",
            }),
        })
    }

    /// One kernel-operation interaction carrying the hand-off; a waiter
    /// settles it as expired when nobody answered in time.
    pub async fn register_handoff_interaction(
        &self,
        session_id: &str,
        owner: &str,
        handoff: RuntimeHandoff,
        timeout_sec: u64,
        view: Option<crate::session::RuntimeInteractionView>,
    ) -> Result<(), DaemonError> {
        self.owned
            .durable_state_store
            .record_open_owner_handoff(session_id, &handoff)?;
        if let Err(error) = self
            .open_handoff_card(session_id, owner, handoff.clone(), timeout_sec, view)
            .await
        {
            let id = RuntimeHandoff::interaction_id(&handoff.obligation_id);
            let result = outcome(
                &id,
                HandoffStatus::Cancelled,
                "withdrawn",
                Some("registration_failed"),
            );
            self.finish_handoff(session_id, &handoff, &result, "kernel");
            return Err(error);
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn register_handoff_for_test(
        &self,
        session_id: &str,
        owner: &str,
        handoff: RuntimeHandoff,
    ) -> String {
        let id = RuntimeHandoff::interaction_id(&handoff.obligation_id);
        self.register_handoff_interaction(session_id, owner, handoff, 900, None)
            .await
            .unwrap();
        id
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn claim_handoff_for_test(
        &self,
        session_id: &str,
        interaction_id: &str,
        caller_user_id: &str,
    ) -> HandoffClaimGuard {
        let (_, guard) = self
            .owned
            .claim_handoff(session_id, interaction_id, caller_user_id, |_| Ok(()))
            .unwrap();
        guard
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn pending_handoff_tabs_for_test(&self, user: &str) -> std::collections::BTreeSet<String> {
        self.pending_handoff_tabs(user)
    }

    pub async fn open_handoff_card(
        &self,
        session_id: &str,
        owner: &str,
        handoff: RuntimeHandoff,
        timeout_sec: u64,
        view: Option<crate::session::RuntimeInteractionView>,
    ) -> Result<(), DaemonError> {
        let id = RuntimeHandoff::interaction_id(&handoff.obligation_id);
        let action = match handoff.kind {
            HandoffKind::Click => format!("Click \u{201c}{}\u{201d}", handoff.target.label),
            HandoffKind::Code => {
                format!("Enter the code in \u{201c}{}\u{201d}", handoff.target.label)
            }
            HandoffKind::Secret => format!(
                "Enter the secret in \u{201c}{}\u{201d}",
                handoff.target.label
            ),
        };
        let mut message = format!(
            "{action} on {}{}.\n{}",
            handoff.target.origin, handoff.target.path, handoff.explanation
        );
        if !handoff.change.is_empty() {
            message.push_str("\nIntended change:\n");
            message.push_str(&change_text(&handoff.change));
        }
        message.push_str(if handoff.kind == HandoffKind::Click {
            "\nReview the scoped view and authorize the click, or use the live browser, then Done."
        } else {
            "\nUse Chariox protected entry to enter the value into this field."
        });
        let interaction = RuntimeInteraction::for_kernel_operation(
            &id,
            &id,
            "Agent hand-off",
            message,
            if handoff.kind == HandoffKind::Click {
                vec![
                    RuntimeInteractionChoice::new("done", "Done in browser", "done", None),
                    RuntimeInteractionChoice::new("cancel", "Cancel", "cancel", None),
                ]
            } else {
                vec![RuntimeInteractionChoice::new(
                    "cancel", "Cancel", "cancel", None,
                )]
            },
        )
        .with_timeout_sec(timeout_sec)
        .with_handoff(handoff.clone());
        let followed = view.is_some();
        let interaction = match view {
            Some(view) => interaction.with_view(view),
            None => interaction,
        };
        let receiver = self
            .create_kernel_operation_interaction(
                if handoff.kind == HandoffKind::Click {
                    crate::runtime::state::InteractionSurface::named("owner_handoff_click")
                } else {
                    crate::runtime::state::InteractionSurface::named("owner_handoff_input")
                },
                session_id,
                owner,
                interaction,
            )
            .await?;
        if followed {
            self.resume_browser_region_cards();
        }
        let state = self.clone();
        let room = session_id.to_owned();
        tokio::spawn(async move {
            // A claimed answer drops the responder; only a kernel timeout or
            // withdrawal resolves it. Never settle as expired while the kernel is stopping
            // (a hot reload or cold restart lets `reconcile_handoff` re-arm the card).
            if let Ok(resolution) = receiver.await {
                if state
                    .owned
                    .kernel_stopping
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    return;
                }
                let reason = (resolution.status == "timed_out").then_some("timeout");
                let result = outcome(
                    &RuntimeHandoff::interaction_id(&handoff.obligation_id),
                    HandoffStatus::Expired,
                    "timeout",
                    reason,
                );
                state.finish_handoff(&room, &handoff, &result, "kernel");
            }
        });
        Ok(())
    }

    /// The owner side, from an authenticated Chariox terminal.
    pub async fn respond_to_handoff(
        &self,
        command: &crate::runtime::command::KernelCommand,
        request: RespondToHandoffRequest,
    ) -> Result<HandoffOutcome, DaemonError> {
        if !command.is_terminal_caller() {
            return Err(handoff_error(
                "Only a Chariox terminal can answer a hand-off",
            ));
        }
        let caller = crate::runtime::command::command_caller_user_id(command);
        let RespondToHandoffRequest {
            session_id,
            interaction_id,
            action,
        } = request;
        let browser = match &action {
            HandoffResponseAction::Click | HandoffResponseAction::EnterValue { .. } => {
                let (user, actor) = self.kernel_browser_terminal_context(command)?;
                let admission = self
                    .owned
                    .kernel_browser_host
                    .admit_terminal(&user, command.terminal_lifetime.clone().unwrap_or_default());
                Some((user, actor, admission))
            }
            _ => None,
        };
        let session_owner = self
            .owned
            .session_store
            .get_session(&session_id)?
            .owner_user_id()
            .to_owned();
        let session_browser_user = self.provider_account_authority_owner_user_id(&session_owner);
        let (handoff, _claim) =
            self.owned
                .claim_handoff(&session_id, &interaction_id, &caller, |handoff| {
                    match &action {
                        HandoffResponseAction::Done if handoff.kind.accepts_value() => {
                            Err(handoff_error("use protected entry for codes and secrets"))
                        }
                        HandoffResponseAction::Click if handoff.kind != HandoffKind::Click => {
                            Err(handoff_error("this hand-off does not ask for a click"))
                        }
                        HandoffResponseAction::EnterValue {
                            value,
                            save_to_vault_key,
                        } => {
                            if !handoff.kind.accepts_value() {
                                return Err(handoff_error(
                                    "this hand-off does not ask for a value",
                                ));
                            }
                            if value.expose_secret().is_empty()
                                || value.expose_secret().len() > 4_096
                            {
                                return Err(handoff_error("value must be 1 to 4096 bytes"));
                            }
                            if save_to_vault_key.is_some() && !handoff.save_to_vault_offered {
                                return Err(handoff_error(
                                    "this hand-off does not offer Vault save",
                                ));
                            }
                            Ok(())
                        }
                        _ => Ok(()),
                    }?;
                    if browser
                        .as_ref()
                        .is_some_and(|(user, ..)| *user != session_browser_user)
                    {
                        return Err(handoff_error(
                            "the hand-off browser belongs to the session owner",
                        ));
                    }
                    Ok(())
                })?;
        let kind = action.kind();
        let mut result = match (&action, browser) {
            (HandoffResponseAction::Cancel, _) => outcome(
                &interaction_id,
                HandoffStatus::Cancelled,
                kind,
                Some("owner_cancelled"),
            ),
            (HandoffResponseAction::Done, _) => {
                outcome(&interaction_id, HandoffStatus::Completed, kind, None)
            }
            (_, Some((user, actor, admission))) => {
                self.handoff_browser_action(
                    &user,
                    &actor,
                    admission,
                    &handoff,
                    &interaction_id,
                    &action,
                )
                .await
            }
            _ => outcome(
                &interaction_id,
                HandoffStatus::Failed,
                kind,
                Some("browser_unavailable"),
            ),
        };
        if let HandoffResponseAction::EnterValue {
            value,
            save_to_vault_key: Some(key),
        } = &action
        {
            if result.status == HandoffStatus::Completed {
                result.saved_to_vault = self
                    .save_handoff_secret(&handoff, key, value.expose_secret())
                    .await
                    .inspect_err(|error| {
                        tracing::warn!(error=%crate::secret_redaction::redact_secrets(&error.to_string()), "MP-11 A07: hand-off Vault save failed");
                    })
                    .is_ok();
                if !result.saved_to_vault {
                    result.reason_code = Some("vault_save_failed".into());
                }
            }
        }
        self.finish_handoff(&session_id, &handoff, &result, &caller);
        Ok(result)
    }

    /// Choices `done`/`cancel` from a client without protected entry.
    pub fn answer_handoff_choice(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        caller_user_id: Option<&str>,
    ) -> Result<(), DaemonError> {
        let action = match choice_id {
            "done" => HandoffResponseAction::Done,
            "cancel" => HandoffResponseAction::Cancel,
            _ => {
                return Err(handoff_error(
                    "use protected hand-off entry for this action",
                ))
            }
        };
        let caller =
            caller_user_id.ok_or_else(|| handoff_error("Only the hand-off owner can answer it"))?;
        let (handoff, _claim) =
            self.owned
                .claim_handoff(session_id, interaction_id, caller, |h| {
                    if choice_id == "done" && h.kind.accepts_value() {
                        Err(handoff_error("use protected entry for codes and secrets"))
                    } else {
                        Ok(())
                    }
                })?;
        let result = match action {
            HandoffResponseAction::Done => {
                outcome(interaction_id, HandoffStatus::Completed, "done", None)
            }
            _ => outcome(
                interaction_id,
                HandoffStatus::Cancelled,
                "cancel",
                Some("owner_cancelled"),
            ),
        };
        self.finish_handoff(session_id, &handoff, &result, caller);
        Ok(())
    }
}
