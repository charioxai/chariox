// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1936: who gets the words of a call. The person's own clients do. An agent does only in a turn that the
//! person's own message began, and no agent does while this phone is locked, from whichever machine it asks.
use super::*;
use crate::local::{CallCommand, CallResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallTexts {
    Open,
    Locked,
    NotAsked,
}

impl CallTexts {
    /// Refuses what is only words, and while the phone is locked also the call list with its names and times.
    pub(crate) fn admit(self, command: &CallCommand) -> Result<(), DaemonError> {
        let (code, message) = match (self, command) {
            (Self::Locked, CallCommand::Read { .. } | CallCommand::History { .. }) => (
                "call_text_locked",
                "The phone is locked. The person has to unlock it, then ask again.",
            ),
            (Self::NotAsked, CallCommand::Read { .. }) => (
                "call_text_not_asked",
                "What was said on a call is for the person's own question: read it only in a turn that the person's message began.",
            ),
            _ => return Ok(()),
        };
        Err(DaemonError::RelayTransport {
            operation: "calls",
            code: code.into(),
            message: message.into(),
            retryable: false,
        })
    }

    pub(crate) fn redact(self, result: &mut CallResult) {
        match self {
            Self::Open => {}
            Self::Locked => {
                crate::runtime::router::priority_dispatch::redact_call_result_for_lock(result)
            }
            Self::NotAsked => crate::runtime::router::priority_dispatch::redact_call_words(result),
        }
    }
}

impl KernelRuntimeState {
    /// When the person sent the message this agent works on now. `None`: the turn began with another agent's
    /// message, an event, a schedule, a workflow or one of the kernel's own follow-ups.
    pub(crate) fn person_asked_at(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
    ) -> Option<u64> {
        self.owned
            .prompt_state_owner
            .active_prompt_for_agent(session, agent_id)
            .filter(crate::session::PromptQueueItem::is_the_persons_own)
            .map(|prompt| prompt.created_at_ms())
    }

    /// The same for a reach caller: what a forwarded request's `OnBehalfOf.person_asked` vouches for.
    pub(crate) fn reach_person_asked(&self, grant_id: &str) -> bool {
        self.reach_for_id(grant_id)
            .and_then(|reach| {
                let session_id = self.reach_agent_session_id(&reach.agent_id)?;
                let session = self.owned.session_store.get_session(&session_id).ok()?;
                self.person_asked_at(&session, &reach.agent_id)
            })
            .is_some()
    }

    pub(crate) fn call_texts_for(
        &self,
        command: &crate::runtime::command::KernelCommand,
    ) -> CallTexts {
        let asked = match command.forwarded_for_agent {
            Some(asked) => asked,
            // The person's own client, or the kernel itself (no connection).
            None if command.is_terminal_caller() || command.caller.connection_class.is_none() => {
                return CallTexts::Open
            }
            None => self.reach_person_asked(&command.caller.caller_id),
        };
        if self.device_services().is_locked() {
            CallTexts::Locked
        } else if asked {
            CallTexts::Open
        } else {
            CallTexts::NotAsked
        }
    }
}
