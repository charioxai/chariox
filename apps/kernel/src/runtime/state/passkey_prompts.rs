//! Protocol 403: every passkey prompt is a kernel-owned pending interaction,
//! projected as a popup to every terminal connected as its owner, attached to
//! the session or not (kernel access plan, section 5.2, D1). Today that is
//! each critical approval. It joins its owner's set when it is registered and
//! leaves it when a terminal answers it (approve with the verified passkey, or
//! refuse), when it expires, or when it is withdrawn unanswered; the change
//! wakes every terminal subscription, which sends the new set, so every popup
//! closes. A later answer is told the prompt was already answered. A wrong
//! passkey answers nothing, so the prompt stays.
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use super::{KernelRuntimeOwnedState, KernelRuntimeState, RuntimeChangeSignal};
use crate::error::DaemonError;
use crate::local::{
    KernelAccessTerm, PasskeyPrompt, PasskeyPromptClosureReason, PasskeyPromptKind,
    NEVER_EXPIRES_MS,
};
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice, RuntimeSession};

pub(crate) const PASSKEY_ALREADY_ANSWERED: &str = "PASSKEY_ALREADY_ANSWERED";
/// The kernel error code of an answer to a decision that is no longer pending.
pub(crate) use chariox_kernel_base::boundary_constants::INTERACTION_CLOSED;

pub(super) fn interaction_closed() -> DaemonError {
    DaemonError::LocalTransport {
        operation: INTERACTION_CLOSED,
        message: "someone else answered or it expired".into(),
    }
}
/// Recent definitive outcomes, including answers needed by late replies.
const CLOSURE_MEMORY: usize = 64;

#[derive(Debug, Default)]
pub(super) struct PasskeyPromptBoard {
    changes: RuntimeChangeSignal,
    closures: Mutex<VecDeque<(String, String, PasskeyPromptClosureReason)>>,
}

impl PasskeyPromptBoard {
    /// A prompt joined or left the set.
    pub(super) fn record_change(&self) {
        self.changes.record_change();
    }

    pub(super) fn record_answered(&self, session_id: &str, interaction_id: &str) {
        self.record_closed(
            session_id,
            interaction_id,
            PasskeyPromptClosureReason::Answered,
        );
    }

    pub(super) fn record_closed(
        &self,
        session_id: &str,
        interaction_id: &str,
        reason: PasskeyPromptClosureReason,
    ) {
        let mut closed = self.closures.lock().expect("passkey prompts poisoned");
        if closed.len() == CLOSURE_MEMORY {
            closed.pop_front();
        }
        closed.push_back((session_id.to_owned(), interaction_id.to_owned(), reason));
        drop(closed);
        self.record_change();
    }

    /// A prompt raised again under the same id is open again.
    pub(super) fn forget_answered(&self, session_id: &str, interaction_id: &str) {
        self.closures
            .lock()
            .expect("passkey prompts poisoned")
            .retain(|(session, id, _)| session != session_id || id != interaction_id);
    }

    pub(super) fn was_answered(&self, session_id: &str, interaction_id: &str) -> bool {
        self.closures
            .lock()
            .expect("passkey prompts poisoned")
            .iter()
            .any(|(session, id, reason)| {
                session == session_id
                    && id == interaction_id
                    && *reason == PasskeyPromptClosureReason::Answered
            })
    }
}

/// The popup for a kernel decision that needs the passkey, built from what
/// the kernel registered: `None` for any other interaction. Such a decision
/// has exactly two choices, approve (marked `requires_passkey`) and refuse.
pub(super) fn passkey_prompt(
    session: &RuntimeSession,
    interaction: &RuntimeInteraction,
    registered_at_ms: u64,
) -> Result<Option<Arc<PasskeyPrompt>>, DaemonError> {
    passkey_prompt_for_scope(session.id(), session.alias(), interaction, registered_at_ms)
}

pub(super) fn passkey_prompt_for_scope(
    session_id: &str,
    session_alias: Option<&str>,
    interaction: &RuntimeInteraction,
    registered_at_ms: u64,
) -> Result<Option<Arc<PasskeyPrompt>>, DaemonError> {
    if let Some(install) = interaction.app_install() {
        return Ok(Some(app_install_prompt(
            session_id,
            session_alias,
            interaction,
            install,
        )));
    }
    let choices = interaction.choices();
    if !choices
        .iter()
        .any(RuntimeInteractionChoice::requires_passkey)
    {
        return Ok(None);
    }
    let (approve, refuse) = match choices {
        [first, second] if first.requires_passkey() != second.requires_passkey() => {
            if first.requires_passkey() {
                (first, second)
            } else {
                (second, first)
            }
        }
        _ => {
            return Err(DaemonError::LocalTransport {
                operation: "runtime interaction",
                message: "A passkey prompt has one approve and one refuse choice".into(),
            })
        }
    };
    let timeout_ms = interaction.timeout_sec().unwrap_or_default() * 1000;
    Ok(Some(Arc::new(PasskeyPrompt {
        sudo_request: interaction.sudo_request().cloned(),
        requester: interaction.requester().cloned(),
        kind: match interaction.kernel_operation_id().unwrap_or_default() {
            id if id.starts_with("access-grant:") => PasskeyPromptKind::AccessGrant,
            id if id.starts_with("access-extension:") => PasskeyPromptKind::AccessExtension,
            id if id.starts_with("sudo:") => PasskeyPromptKind::Sudo,
            _ => PasskeyPromptKind::CriticalApproval,
        },
        session_id: session_id.to_owned(),
        session_alias: session_alias.map(str::to_owned),
        interaction_id: interaction.id().to_owned(),
        title: interaction
            .title()
            .unwrap_or("Critical approval")
            .to_owned(),
        message: interaction.message().to_owned(),
        approve_choice_id: approve.id().to_owned(),
        refuse_choice_id: refuse.id().to_owned(),
        requested_at_ms: interaction.requested_at_ms(),
        expires_at_ms: registered_at_ms.saturating_add(timeout_ms),
        app_install: None,
        term: None,
        lifetime_minutes: None,
        max_lifetime_minutes: None,
    })))
}

/// The popup for an App install the owner decides on: approve and decline carry no passkey, and the
/// prompt waits until it is answered or withdrawn.
fn app_install_prompt(
    session_id: &str,
    session_alias: Option<&str>,
    interaction: &RuntimeInteraction,
    install: &crate::local::AppInstallPresentation,
) -> Arc<PasskeyPrompt> {
    Arc::new(PasskeyPrompt {
        sudo_request: None,
        requester: None,
        kind: PasskeyPromptKind::AppInstall,
        session_id: session_id.to_owned(),
        session_alias: session_alias.map(str::to_owned),
        interaction_id: interaction.id().to_owned(),
        title: interaction.title().unwrap_or("Install App").to_owned(),
        message: interaction.message().to_owned(),
        approve_choice_id: "approve".to_owned(),
        refuse_choice_id: "decline".to_owned(),
        requested_at_ms: interaction.requested_at_ms(),
        expires_at_ms: NEVER_EXPIRES_MS,
        app_install: Some(install.clone()),
        term: None,
        lifetime_minutes: None,
        max_lifetime_minutes: None,
    })
}

/// The popup for an outside agent's Vault value request: the approve choice is the secret
/// the owner types, the refuse choice cancels.
pub(super) fn vault_secret_prompt(
    scope: &str,
    interaction: &RuntimeInteraction,
    registered_at_ms: u64,
) -> Arc<PasskeyPrompt> {
    Arc::new(PasskeyPrompt {
        sudo_request: None,
        requester: None,
        kind: PasskeyPromptKind::VaultSecret,
        session_id: scope.to_owned(),
        session_alias: None,
        interaction_id: interaction.id().to_owned(),
        title: interaction
            .title()
            .unwrap_or("Value for the Vault")
            .to_owned(),
        message: interaction.message().to_owned(),
        approve_choice_id: "secret".to_owned(),
        refuse_choice_id: "cancel".to_owned(),
        requested_at_ms: interaction.requested_at_ms(),
        expires_at_ms: registered_at_ms
            .saturating_add(interaction.timeout_sec().unwrap_or_default() * 1000),
        app_install: None,
        term: None,
        lifetime_minutes: None,
        max_lifetime_minutes: None,
    })
}

impl KernelRuntimeOwnedState {
    fn passkey_prompts_for(&self, user_id: &str) -> Vec<PasskeyPrompt> {
        let _mutation = self
            .pending_interactions
            .mutation
            .lock()
            .expect("interaction mutation poisoned");
        let now = std::time::Instant::now();
        let live = self
            .pending_interactions
            .write()
            .iter()
            .filter(|(_, pending)| pending.belongs_to(&self.session_store))
            .filter_map(|(id, pending)| {
                let prompt = pending.passkey_prompt.clone()?;
                // An App install waits for its answer; every other prompt ends at its deadline.
                let open = match pending.kernel_operation_deadline {
                    Some(deadline) => now < deadline,
                    None => prompt.kind == PasskeyPromptKind::AppInstall,
                };
                if !open {
                    return None;
                }
                Some((id.clone(), pending.kernel_operation_owner.clone(), prompt))
            })
            .collect::<Vec<_>>();
        // Read Room owners only after releasing the pending set: registration takes the session
        // store before it.
        let mut prompts = live
            .into_iter()
            .filter(|(id, owner, prompt)| {
                self.kernel_decision_owner(&prompt.session_id, id, owner.as_deref())
                    .as_deref()
                    == Some(user_id)
            })
            .map(|(_, _, prompt)| (*prompt).clone())
            .collect::<Vec<_>>();
        drop(_mutation); // Never hold interaction mutation while taking the access-grant lock.
        let access = self.kernel_access.lock().expect("access state poisoned");
        for prompt in &mut prompts {
            if matches!(
                prompt.kind,
                PasskeyPromptKind::AccessGrant | PasskeyPromptKind::AccessExtension
            ) {
                let id = prompt
                    .interaction_id
                    .strip_suffix("-grant")
                    .or_else(|| prompt.interaction_id.strip_suffix("-extension"));
                if let Some(grant) = id.and_then(|id| {
                    access
                        .pending
                        .values()
                        .find(|g| g.summary.grant_id == id)
                        .map(|g| &g.summary)
                        .or_else(|| access.grants.get(id).map(|g| &g.summary))
                }) {
                    prompt.term = Some(grant.term);
                    // Clients that predate 568 read the minutes from here.
                    if let KernelAccessTerm::Minutes(minutes) = grant.term {
                        prompt.lifetime_minutes = Some(minutes);
                    }
                    prompt.max_lifetime_minutes = Some(
                        self.config_projection
                            .snapshot()
                            .user_config
                            .kernel_access
                            .grant_max_minutes,
                    );
                }
            }
        }
        drop(access);
        for prompt in &mut prompts {
            if prompt.kind == PasskeyPromptKind::Sudo {
                prompt.lifetime_minutes = Some(super::sudo::SUDO_DEFAULT_MINUTES);
                prompt.max_lifetime_minutes = super::sudo::SUDO_WINDOW_MINUTES.last().copied();
            }
        }
        prompts.sort_by(|a, b| {
            (a.requested_at_ms, &a.interaction_id).cmp(&(b.requested_at_ms, &b.interaction_id))
        });
        prompts
    }

    /// A decision withdrawn before anyone answered it (its wake cancelled, its asking task or agent
    /// ended, or a restart) closes its popup on every owner terminal, as revoked.
    pub(super) fn close_withdrawn_passkey_prompt(&self, session_id: &str, interaction_id: &str) {
        if !self
            .passkey_prompts
            .was_answered(session_id, interaction_id)
        {
            self.passkey_prompts.record_closed(
                session_id,
                interaction_id,
                PasskeyPromptClosureReason::Revoked,
            );
        }
    }

    /// The refusal for an answer to a decision that is no longer pending:
    /// "already answered" when a terminal answered a passkey prompt, otherwise
    /// the stable `interaction_closed`.
    pub(super) fn closed_interaction_error(
        &self,
        session_id: &str,
        interaction_id: &str,
        error: DaemonError,
    ) -> DaemonError {
        let pending = self
            .pending_interactions
            .write()
            .get(interaction_id)
            .is_some_and(|pending| pending.session_id == session_id);
        if pending {
            return error;
        }
        if self
            .passkey_prompts
            .was_answered(session_id, interaction_id)
        {
            return super::critical_approval_passkey::passkey_error(
                PASSKEY_ALREADY_ANSWERED,
                "already answered",
            );
        }
        interaction_closed()
    }
}

impl KernelRuntimeState {
    /// The passkey prompts pending for `user_id`, oldest first.
    pub(crate) fn passkey_prompts_for(&self, user_id: &str) -> Vec<PasskeyPrompt> {
        self.owned.passkey_prompts_for(user_id)
    }

    pub(crate) fn passkey_prompt_closure_reason(
        &self,
        prompt: &PasskeyPrompt,
    ) -> PasskeyPromptClosureReason {
        let _mutation = self
            .owned
            .pending_interactions
            .mutation
            .lock()
            .expect("interaction mutation poisoned");
        if let Some(reason) = self
            .owned
            .passkey_prompts
            .closures
            .lock()
            .expect("passkey prompts poisoned")
            .iter()
            .rev()
            .find(|(session, id, _)| session == &prompt.session_id && id == &prompt.interaction_id)
            .map(|(_, _, reason)| *reason)
        {
            return reason;
        }
        let pending = self.owned.pending_interactions.write();
        if pending.get(&prompt.interaction_id).is_some_and(|pending| {
            pending.session_id == prompt.session_id
                && pending
                    .kernel_operation_deadline
                    .is_some_and(|deadline| std::time::Instant::now() >= deadline)
        }) {
            PasskeyPromptClosureReason::Expired
        } else {
            PasskeyPromptClosureReason::Revoked
        }
    }

    pub(crate) fn passkey_prompt_change_sequence(&self) -> u64 {
        self.owned.passkey_prompts.changes.sequence()
    }

    pub(crate) async fn wait_for_passkey_prompt_change_after(&self, sequence: u64) {
        self.owned
            .passkey_prompts
            .changes
            .wait_for_change_after(sequence)
            .await;
    }
}
