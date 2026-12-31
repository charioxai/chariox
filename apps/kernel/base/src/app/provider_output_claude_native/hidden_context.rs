//! MP-08 / MP-10 / MP-11: assemble current managed hook context before handoff rendering.
use super::*;

use crate::provider::skill_delivery::TypedSkillLoad;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub struct ManagedPromptInputs {
    pub prompt_id: String,
    pub origin_prompt_id: String,
    pub prompt: String,
    pub hidden_system_context: String,
    pub attachments: Vec<PromptAttachment>,
    /// The validated skill delivery rides beside the scheduled inputs: the hook
    /// rebuilds the rest, but only the dispatch resolved and recorded the skills.
    pub skill_context: String,
    pub handoff_room: Option<usize>,
}

pub fn stage_managed_inputs(
    context_file: &str,
    prompt: &ClaudeNativePromptInjection<'_>,
    skill_context: &str,
    handoff_room: Option<usize>,
) -> Result<(), DaemonError> {
    let inputs = ManagedPromptInputs {
        prompt_id: prompt.id.into(),
        origin_prompt_id: prompt.origin_prompt_id.into(),
        prompt: prompt.prompt.into(),
        hidden_system_context: prompt.hidden_system_context.into(),
        attachments: prompt.attachments.to_vec(),
        skill_context: skill_context.into(),
        handoff_room,
    };
    fs::write(
        format!("{context_file}.managed-inputs"),
        serde_json::to_vec(&inputs).expect("managed prompt inputs are serializable"),
    )
    .map_err(|error| DaemonError::LocalTransport {
        operation: "claude_managed_inputs_write",
        message: error.to_string(),
    })
}

pub fn load_managed_inputs(context_file: &str) -> Result<ManagedPromptInputs, DaemonError> {
    let raw = fs::read(format!("{context_file}.managed-inputs")).map_err(|error| {
        DaemonError::LocalTransport {
            operation: "claude_managed_inputs_read",
            message: error.to_string(),
        }
    })?;
    serde_json::from_slice(&raw).map_err(|_| DaemonError::LocalTransport {
        operation: "claude_managed_inputs_read",
        message: "Invalid managed prompt input metadata".into(),
    })
}

pub(crate) fn claude_section_added_bytes(section: &str) -> usize {
    let trimmed = section.trim();
    if trimmed.is_empty() {
        0
    } else {
        trimmed.len().saturating_add(2)
    }
}

/// One shared rule for both staging and hook confirmation: all mandatory context
/// (instructions, notes, skills, live handover) is assembled and scrubbed first;
/// attached files come last into whatever hook room remains, each whole or by path.
/// If post-scrubbing still exceeds the hook ceiling, attached files fall back to
/// path-only references rather than failing the turn.
pub(crate) fn append_claude_attachments_into_remaining_room(
    provider_run_id: &str,
    mandatory_context: String,
    attachments: &[PromptAttachment],
    context_file: &str,
    attachment_root: Option<&std::path::Path>,
    scrub: &dyn Fn(String) -> Result<String, DaemonError>,
) -> Result<String, DaemonError> {
    let mandatory_context = scrub(mandatory_context)?;
    if attachments.is_empty() {
        return crate::provider::fit_claude_native_hidden_context(
            provider_run_id,
            mandatory_context,
        );
    }
    let room = crate::provider::claude_native_hidden_context_room(&mandatory_context);
    let attachment_context = attachments::format_claude_attachment_context_scrubbed(
        attachments,
        context_file,
        attachment_root,
        room,
        scrub,
    )?;
    let candidate = scrub(join_claude_context([
        mandatory_context.clone(),
        attachment_context,
    ]))?;
    if crate::provider::ensure_claude_native_hidden_context_fits(provider_run_id, &candidate)
        .is_ok()
    {
        return Ok(candidate);
    }
    let path_only = attachments::format_claude_attachment_context_scrubbed(
        attachments,
        context_file,
        attachment_root,
        0,
        scrub,
    )?;
    let fallback = scrub(join_claude_context([mandatory_context, path_only]))?;
    crate::provider::fit_claude_native_hidden_context(provider_run_id, fallback)
}

pub(crate) struct PreparedClaudeBaseContext {
    mandatory_base: String,
    attachments: Vec<PromptAttachment>,
    attachment_root: Option<PathBuf>,
}

impl PreparedClaudeBaseContext {
    pub(crate) fn mandatory_base(&self) -> String {
        self.mandatory_base.clone()
    }

    pub(crate) fn path_only_context(
        &self,
        context_file: &str,
        scrub: &dyn Fn(String) -> Result<String, DaemonError>,
    ) -> Result<String, DaemonError> {
        attachments::format_claude_attachment_context_scrubbed(
            &self.attachments,
            context_file,
            self.attachment_root.as_deref(),
            0,
            scrub,
        )
    }

    pub(crate) fn path_only_reserved(
        &self,
        context_file: &str,
        scrub: &dyn Fn(String) -> Result<String, DaemonError>,
    ) -> Result<usize, DaemonError> {
        Ok(claude_section_added_bytes(
            &self.path_only_context(context_file, scrub)?,
        ))
    }

    pub(crate) fn finish(
        &self,
        provider_run_id: &str,
        mandatory_context: String,
        context_file: &str,
        scrub: &dyn Fn(String) -> Result<String, DaemonError>,
    ) -> Result<String, DaemonError> {
        append_claude_attachments_into_remaining_room(
            provider_run_id,
            mandatory_context,
            &self.attachments,
            context_file,
            self.attachment_root.as_deref(),
            scrub,
        )
    }
}

impl ProviderOutputClaudeNativeBridge<'_> {
    pub(crate) fn prepare_managed_base_context(
        &mut self,
        session_id: &str,
        provider_run: &RuntimeProviderRun,
        prompt: &ClaudeNativePromptInjection<'_>,
    ) -> Result<PreparedClaudeBaseContext, DaemonError> {
        let (text, hidden, attachments) = match self.prompt_handoff {
            Some(policy) => policy.protect_inputs(
                session_id,
                prompt.prompt.into(),
                prompt.hidden_system_context.into(),
                prompt.attachments.to_vec(),
            )?,
            None => (
                prompt.prompt.into(),
                prompt.hidden_system_context.into(),
                prompt.attachments.to_vec(),
            ),
        };
        let (attachments, notes_context) =
            crate::prompt_notes::split_for_provider(attachments, provider_run.agent_instance_id());
        let visible = redact_native_hidden_instructions(&text).trim().to_string();
        let native_hidden = extract_native_hidden_instructions(&text);
        let attachment_root =
            crate::provider::prompt_attachments::agent_attachment_root_for_run(provider_run);
        let origin_context =
            crate::prompt_assembly::agent_message_origin_context(prompt.origin_prompt_id);
        let mandatory_base = if provider_run.provider() == "claude-headless" {
            let envelope = crate::prompt_assembly::PromptAssemblyService::from_env()?
                .assemble_provider_turn(
                    provider_run,
                    &visible,
                    Some(&hidden),
                    attachments.clone(),
                    crate::prompt_assembly::PromptAssemblyMode::NormalProviderTurn,
                )?;
            join_claude_context([
                envelope.hidden_system_context,
                origin_context,
                native_hidden,
                notes_context.unwrap_or_default(),
            ])
        } else {
            let (instructions, scheduled_hidden) = crate::agent::split_agent_instructions(&hidden);
            join_claude_context([
                instructions.unwrap_or_default().to_string(),
                crate::prompt_assembly::strip_prompt_manifest_entries(scheduled_hidden),
                origin_context,
                native_hidden,
                notes_context.unwrap_or_default(),
            ])
        };
        Ok(PreparedClaudeBaseContext {
            mandatory_base,
            attachments,
            attachment_root,
        })
    }

    pub fn managed_base_context(
        &mut self,
        session_id: &str,
        context_file: &str,
        provider_run: &RuntimeProviderRun,
        prompt: &ClaudeNativePromptInjection<'_>,
    ) -> Result<String, DaemonError> {
        let prepared = self.prepare_managed_base_context(session_id, provider_run, prompt)?;
        let mandatory = prepared.mandatory_base();
        prepared.finish(provider_run.id(), mandatory, context_file, &|text| {
            self.scrub_context(session_id, text)
        })
    }

    /// A `$name` typed in Claude's own composer reaches the kernel only as the
    /// hook prompt. It resolves like any user prompt and its instructions ride the
    /// hook context. Native commands instead replace the blocked original prompt.
    pub fn typed_skill_context(
        &mut self,
        session_id: &str,
        agent_id: &str,
        provider_run: &RuntimeProviderRun,
        prompt: &crate::session::PromptQueueItem,
        context: String,
    ) -> Result<TypedSkillContext, DaemonError> {
        if let Some(leased_agent_id) = crate::app::RemoteLeaseRuntime::new(self.app)
            .leased_agent_id_for_backing(session_id, agent_id)
        {
            return self.leased_typed_skill_context(
                &leased_agent_id,
                provider_run,
                prompt,
                context,
            );
        }
        let envelope = crate::prompt_assembly::PromptEnvelope::new(
            prompt.prompt(),
            "",
            Vec::new(),
            crate::prompt_assembly::PromptManifest::default(),
        );
        let delivery = self
            .app
            .providers
            .prepare_skill_prompt(
                session_id,
                agent_id,
                prompt.id(),
                prompt.id(),
                provider_run,
                envelope,
            )?
            .skill_delivery;
        let Some(delivery) = delivery else {
            return Ok(TypedSkillContext::plain(context));
        };
        let native_command = (!delivery.requires_native_load_ack.is_empty()
            && delivery.visible_prompt.starts_with('/'))
        .then_some(delivery.visible_prompt);
        Ok(TypedSkillContext {
            context: crate::provider::fit_claude_native_hidden_context(
                provider_run.id(),
                join_claude_context([context, delivery.hidden_context]),
            )?,
            loads: Vec::new(),
            native_command,
        })
    }

    /// The home resolves current and active selections; the worker materializes
    /// only its lease-bound packages and records loads after hook delivery.
    fn leased_typed_skill_context(
        &mut self,
        leased_agent_id: &str,
        provider_run: &RuntimeProviderRun,
        prompt: &crate::session::PromptQueueItem,
        context: String,
    ) -> Result<TypedSkillContext, DaemonError> {
        let worktree = self
            .app
            .sessions
            .get_session(provider_run.session_id())?
            .worktree_id()
            .to_string();
        let lease = crate::app::RemoteLeaseRuntime::new(self.app);
        let mut authority = lease
            .leased_workspace_live_sync_context_for_provider_run(
                provider_run.id(),
                crate::io::WorkspaceIdentity::local(&worktree),
            )
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "prepare native worker skills",
                message: "the native execution lease ended; reattach the provider".into(),
            })?;
        authority.home_prompt_id = None;
        let agent = self.app.leased_agents.get(leased_agent_id).ok_or_else(|| {
            DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.into(),
            }
        })?;
        let lease_id = agent.lease_id.clone();
        let names = agent.skill_names.clone();
        let delivery = self.app.providers.prepare_typed_leased_skills(
            provider_run,
            &authority,
            prompt,
            &lease_id,
            names.as_ref(),
        )?;
        if let Some(names) = delivery.leased_names {
            if let Some(agent) = self.app.leased_agents.get_mut(leased_agent_id) {
                if names.catalog_revision >= agent.skill_view_revision {
                    agent.skill_view_revision = names.catalog_revision;
                    agent.skill_names = Some(names);
                }
            }
        }
        let native_command = (!delivery.requires_native_load_ack.is_empty()
            && delivery.visible_prompt.starts_with('/'))
        .then_some(delivery.visible_prompt);
        Ok(TypedSkillContext {
            context: crate::provider::fit_claude_native_hidden_context(
                provider_run.id(),
                join_claude_context([context, delivery.hidden_context]),
            )?,
            loads: delivery.typed_leased_loads,
            native_command,
        })
    }

    pub fn skills_not_delivered(
        &mut self,
        session_id: &str,
        provider_run: &RuntimeProviderRun,
        error: &DaemonError,
    ) {
        self.app.record_error_notice(
            session_id,
            Some(provider_run.id()),
            self.app.attachments.list_session_attachment_ids(session_id),
            format!("This turn started without its skills: {error}"),
        );
    }

    /// The load of a typed skill is the home's to record; a refused acknowledgement
    /// is a visible notice and never ends the hook that already delivered the body.
    pub fn acknowledge_typed_skills(
        &mut self,
        session_id: &str,
        run_id: &str,
        prompt_id: &str,
        skills: &[TypedSkillLoad],
    ) -> Result<(), DaemonError> {
        let worktree = self
            .app
            .sessions
            .get_session(session_id)?
            .worktree_id()
            .to_string();
        let Some(mut context) = crate::app::RemoteLeaseRuntime::new(self.app)
            .leased_workspace_live_sync_context_for_provider_run(
                run_id,
                crate::io::WorkspaceIdentity::local(&worktree),
            )
        else {
            return Ok(());
        };
        // The home has no dispatched turn for text typed on the worker.
        context.home_prompt_id = None;
        if let Err(error) = self
            .app
            .providers
            .acknowledge_typed_leased_skills(run_id, &context, prompt_id, skills)
        {
            self.app.record_internal_notice(
                session_id,
                Some(run_id),
                self.app.attachments.list_session_attachment_ids(session_id),
                format!("A typed skill load was not recorded: {error}"),
            );
        }
        Ok(())
    }
}

/// The hook context of a typed prompt, with the skills the worker put into it.
pub struct TypedSkillContext {
    pub context: String,
    pub loads: Vec<TypedSkillLoad>,
    pub native_command: Option<String>,
}

impl TypedSkillContext {
    fn plain(context: String) -> Self {
        Self {
            context,
            loads: Vec::new(),
            native_command: None,
        }
    }
}
