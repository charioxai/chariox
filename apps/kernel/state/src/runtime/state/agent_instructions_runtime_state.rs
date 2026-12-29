// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1710: who changes an agent's lasting instructions, and how each of its turns gets them.

use super::agent_settings_change::SettingChange;
use super::*;
use crate::agent::{checked_agent_instructions, AgentInstance, AgentInstructions};
use crate::local::{AgentSettings, SettingsApplies};

impl KernelRuntimeState {
    /// Stores the text the person, or an agent acting for the person, gives an agent. It counts
    /// from the agent's next message; an empty text removes the instructions.
    pub fn set_agent_instructions(
        &self,
        session_id: &str,
        agent_id: &str,
        caller_user_id: &str,
        text: &str,
        context: &SettingsContext,
    ) -> Result<AgentInstance, DaemonError> {
        let owned = &self.owned;
        let agent = owned.ensure_agent_owner(agent_id, caller_user_id, "change instructions")?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        let text = checked_agent_instructions(text)?;
        let before = owned
            .durable_state_store
            .agent_instructions(agent_id)?
            .map(|instructions| instructions.text)
            .unwrap_or_default();
        if text == before {
            return Ok(agent);
        }
        let change = SettingChange {
            field: "instructions",
            old: described(&before),
            new: described(&text),
        };
        let removed = text.is_empty();
        owned.store_agent_instructions(&agent, text, &context.origin)?;
        owned.record_settings_change(
            agent_id,
            std::slice::from_ref(&change),
            &context.origin,
            context.reason.as_deref(),
            SettingsApplies::Now,
        );
        owned.announce_instructions_change(session_id, agent_id, removed, &context.origin);
        Ok(agent)
    }

    pub fn agent_instructions(
        &self,
        agent_id: &str,
    ) -> Result<Option<AgentInstructions>, DaemonError> {
        self.owned.durable_state_store.agent_instructions(agent_id)
    }

    /// The instructions a new agent starts with. A retried start keeps what the agent has.
    pub fn start_agent_with_instructions(
        &self,
        agent: &AgentInstance,
        text: Option<String>,
        context: &SettingsContext,
    ) -> Result<(), DaemonError> {
        let Some(text) = text.filter(|text| !text.is_empty()) else {
            return Ok(());
        };
        let store = &self.owned.durable_state_store;
        if store.agent_instructions(agent.id())?.is_some() {
            return Ok(());
        }
        self.owned
            .store_agent_instructions(agent, text, &context.origin)
    }
}

/// The record names the size of a text; the text itself is only in the agent's settings.
fn described(text: &str) -> String {
    match text.len() {
        0 => "none".to_string(),
        bytes => format!("{bytes} bytes"),
    }
}

impl KernelRuntimeOwnedState {
    fn store_agent_instructions(
        &self,
        agent: &AgentInstance,
        text: String,
        origin: &SettingsOrigin,
    ) -> Result<(), DaemonError> {
        self.durable_state_store.set_agent_instructions(
            agent.session_id(),
            agent.id(),
            AgentInstructions {
                text,
                changed_at_ms: crate::session::unix_epoch_ms(),
                changed_by: self.instructions_author(origin),
            },
        )
    }

    /// A copy or a replacement of an agent keeps its instructions; a sub-agent never inherits them.
    pub fn copy_agent_instructions(
        &self,
        source_agent_id: &str,
        copy: &AgentInstance,
    ) -> Result<(), DaemonError> {
        match self
            .durable_state_store
            .agent_instructions(source_agent_id)?
        {
            Some(instructions) => self.durable_state_store.set_agent_instructions(
                copy.session_id(),
                copy.id(),
                instructions,
            ),
            None => Ok(()),
        }
    }

    pub fn agent_settings(&self, agent: &AgentInstance) -> Result<AgentSettings, DaemonError> {
        Ok(chariox_kernel_base::boundary_helpers::agent_settings_of(
            agent,
            self.durable_state_store.agent_instructions(agent.id())?,
        ))
    }

    /// A turn's hidden context with the agent's instructions, for a worker that runs the agent.
    pub fn hidden_context_with_instructions(
        &self,
        agent_id: &str,
        hidden_system_context: &str,
    ) -> Result<String, DaemonError> {
        let with_instructions = crate::agent::with_agent_instructions(
            self.durable_state_store
                .agent_instructions(agent_id)?
                .as_ref(),
            hidden_system_context,
        );
        Ok(self.with_assistant_owner_profile_context(
            agent_id,
            crate::session::PromptOrigin::Chariox,
            with_instructions,
            None,
        ))
    }
}
