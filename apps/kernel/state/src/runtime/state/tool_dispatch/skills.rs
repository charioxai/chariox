// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-10 / MP-11: current-turn instruction tools share the home catalog and permission policy.
use super::*;
use crate::skill::v2::{SkillCatalogMutation, SkillsV2Request};
use crate::transport::runtime_tools::{
    ListSkillsArgs, LoadSkillArgs, ManageSkillsArgs, ManageSkillsRequest, RuntimeToolResult,
};

fn failure(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "runtime_tool.skills",
        message: message.into(),
    }
}
impl KernelRuntimeState {
    pub async fn handle_skill_runtime_tool(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        tool: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        self.ensure_skills_v2_catalog_ready()?;
        self.authorize_current_external_command()?;
        let origin_prompt_id;
        let mut discovery_cursor = None;
        let mut requested_load_skill = None;
        let request = match tool {
            crate::transport::runtime_tools::LIST_SKILLS_TOOL => {
                let args: ListSkillsArgs = serde_json::from_value(arguments)
                    .map_err(|_| failure("invalid list_skills arguments: origin_prompt_id (the current prompt_id) is required; cursor (a next_cursor) and limit (1 to 100) are optional, and nothing else is accepted"))?;
                self.current_skill_tool_prompt(session.id(), agent.id(), &args.origin_prompt_id)?;
                origin_prompt_id = args.origin_prompt_id;
                discovery_cursor = args.cursor.clone();
                SkillsV2Request::List {
                    session_id: session.id().into(),
                    agent_id: agent.id().into(),
                    cursor: args.cursor,
                    limit: args.limit.unwrap_or(16),
                }
            }
            crate::transport::runtime_tools::LOAD_SKILL_TOOL => {
                let args: LoadSkillArgs = serde_json::from_value(arguments)
                    .map_err(|_| failure("load_skill requires skill_id and the current origin_prompt_id; model-supplied explicit authority is not accepted"))?;
                self.current_skill_tool_prompt(session.id(), agent.id(), &args.origin_prompt_id)?;
                origin_prompt_id = args.origin_prompt_id;
                requested_load_skill = Some(args.skill_id.clone());
                SkillsV2Request::Load {
                    session_id: session.id().into(),
                    agent_id: agent.id().into(),
                    skill_id: args.skill_id,
                }
            }
            crate::transport::runtime_tools::MANAGE_SKILLS_TOOL => {
                let args: ManageSkillsArgs = serde_json::from_value(arguments)
                    .map_err(|_| failure("invalid manage_skills arguments: origin_prompt_id and request are required at the top level; use the current prompt_id as origin_prompt_id. request.action is preview or publish with mutation, resolve_repository with url, or resolve_repository_update with package_id. Only publish takes review_receipt_id. Use the typed mutation action/source/collision fields from the schema"))?;
                let ManageSkillsArgs {
                    origin_prompt_id: current_origin,
                    request,
                } = args;
                match request {
                    ManageSkillsRequest::Preview { mutation } => {
                        self.current_skill_tool_prompt(session.id(), agent.id(), &current_origin)?;
                        self.ensure_skill_mutation_owner(&mutation, &self.acting_user_of(agent))?;
                        origin_prompt_id = current_origin;
                        SkillsV2Request::Preview { mutation }
                    }
                    ManageSkillsRequest::Publish {
                        mutation,
                        review_receipt_id,
                    } => {
                        self.current_skill_tool_prompt(session.id(), agent.id(), &current_origin)?;
                        self.ensure_skill_mutation_owner(&mutation, &self.acting_user_of(agent))?;
                        // Verify the reviewed bytes before asking. The service verifies
                        // the same receipt/revision again at actual publication.
                        let service = self.skills_catalog_service()?;
                        let (receipt, affected) = service.reviewed_changes(
                            agent.owner_user_id(),
                            &mutation,
                            &review_receipt_id,
                        )?;
                        match self
                            .approve_skill_mutation(session, agent, &mutation, &receipt, &affected)
                            .await?
                        {
                            SkillMutationApproval::Approved => {}
                            SkillMutationApproval::Denied => {
                                return Ok(RuntimeToolResult {
                                    ok: false,
                                    payload: serde_json::json!({"published":false,"reason":"permission_denied"}),
                                });
                            }
                            SkillMutationApproval::TimedOut => {
                                return Ok(RuntimeToolResult {
                                    ok: false,
                                    payload: serde_json::json!({"published":false,"reason":"timed_out"}),
                                });
                            }
                        }
                        self.authorize_current_external_command()?;
                        self.current_skill_tool_prompt(session.id(), agent.id(), &current_origin)?;
                        origin_prompt_id = current_origin;
                        SkillsV2Request::Mutate {
                            mutation,
                            review_receipt_id,
                        }
                    }
                    ManageSkillsRequest::ResolveRepository { url } => {
                        self.current_skill_tool_prompt(session.id(), agent.id(), &current_origin)?;
                        origin_prompt_id = current_origin;
                        SkillsV2Request::ResolveRepository { url }
                    }
                    ManageSkillsRequest::ResolveRepositoryUpdate { package_id } => {
                        self.current_skill_tool_prompt(session.id(), agent.id(), &current_origin)?;
                        origin_prompt_id = current_origin;
                        SkillsV2Request::ResolveRepositoryUpdate { package_id }
                    }
                }
            }
            _ => return Err(failure("unknown skill runtime tool")),
        };
        let response = match self
            .execute_skills_catalog_request_with_origin(
                request,
                agent.owner_user_id().into(),
                Some(super::super::skills_turn_authority::SkillToolOrigin {
                    session_id: session.id().into(),
                    agent_id: agent.id().into(),
                    prompt_id: origin_prompt_id.clone(),
                }),
            )
            .await
        {
            Ok(response) => response,
            Err(DaemonError::LocalTransport { message, .. })
                if requested_load_skill.is_some()
                    && message
                        == super::super::skills_catalog_runtime::ALREADY_SUPPLIED_SKILL_ERROR =>
            {
                return Ok(RuntimeToolResult {
                    ok: true,
                    payload: serde_json::json!({
                        "kind": "already_loaded",
                        "already_loaded": true,
                        "skill_id": requested_load_skill.unwrap_or_default(),
                        "message": message,
                    }),
                });
            }
            Err(error) => return Err(error),
        };
        let crate::local::LocalDaemonResponse::SkillsV2 { result } = response else {
            return Err(failure("unexpected home catalog response"));
        };
        let payload = if let crate::skill::v2::SkillsV2Response::Page {
            revision,
            skills,
            next_cursor,
        } = result
        {
            let prompt =
                self.current_skill_tool_prompt(session.id(), agent.id(), &origin_prompt_id)?;
            let authority = prompt
                .skill_turn_authority()
                .ok_or_else(|| failure("this turn has no admitted skill catalog"))?;
            let context_window = if authority.is_leased() {
                None
            } else {
                self.owned
                    .provider_store
                    .get_run(&authority.provider_run_id)?
                    .usage()
                    .context_window
            };
            crate::skill::model_metadata::page(
                revision,
                session.project_id(),
                &skills,
                next_cursor.as_deref(),
                discovery_cursor.as_deref(),
                context_window,
                self.owned
                    .config_projection
                    .snapshot()
                    .user_config
                    .skills
                    .metadata_budget_percent
                    .get(),
            )?
        } else {
            serde_json::to_value(result)
                .map_err(|_| failure("cannot encode skill runtime response"))?
        };
        Ok(RuntimeToolResult { ok: true, payload })
    }

    pub fn current_skill_tool_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        origin_prompt_id: &str,
    ) -> Result<crate::session::PromptQueueItem, DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        let running = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .filter(|prompt| prompt.status() == crate::session::PromptStatus::Running);
        match running {
            Some(prompt) if prompt.id() == origin_prompt_id => Ok(prompt),
            // Row 1274: only the calling agent's own running turn is named.
            Some(prompt) => Err(failure(&crate::runtime::state::earlier_turn_id_refusal(
                "skill tool belongs to an earlier turn",
                prompt.id(),
            ))),
            None => Err(failure(
                "skill tool belongs to a different or finished turn; use the current prompt_id",
            )),
        }
    }

    async fn approve_skill_mutation(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        mutation: &SkillCatalogMutation,
        receipt: &crate::skill::v2::SkillReviewReceipt,
        affected: &[crate::skill::v2::SkillRecord],
    ) -> Result<SkillMutationApproval, DaemonError> {
        if !crate::session::effective_agent_extension_registration_authority(
            session,
            Some(agent),
            &self.owned.agent_store.get_session_agents(session.id()),
        )
        .requires_approval()
        {
            return Ok(SkillMutationApproval::Approved);
        }
        let members = affected
            .iter()
            .map(|record| {
                format!(
                    "- {} [{}] sha256={} files={} default={:?} override={:?}",
                    record.name,
                    record.id,
                    record.digest,
                    record.files.len(),
                    record.default_state,
                    record.state_override
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let states = mutation
            .actions
            .iter()
            .filter_map(|action| match action {
                crate::skill::v2::SkillCatalogAction::SetState { skill_id, state } => Some(
                    format!("skill {skill_id}: {state:?} (None resets to inherited)"),
                ),
                crate::skill::v2::SkillCatalogAction::SetPackageState { package_id, state } => {
                    Some(format!(
                        "package {package_id}: {state:?} (None resets to inherited)"
                    ))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let interaction=crate::session::RuntimeInteraction::new(
            format!("skill-catalog-permission-{:032x}",rand::random::<u128>()),agent.id(),
            crate::session::RuntimeInteractionKind::Permission,
            crate::session::RuntimeInteractionLevel::Warning,
            Some("Skills catalog change".into()),
            format!("Allow agent `{}` to publish {} reviewed skill catalog action(s) in {:?} at revision {}?\nReview {} binds these exact files and source digests:\n{}\n{}\nInstructions and bundled files are installed without executing scripts or granting tools.",
                agent.agent_ref(),mutation.actions.len(),mutation.scope,mutation.expected_revision,receipt.id,members,states),
            vec![crate::session::RuntimeInteractionChoice::new("allow","Allow","allow",Some(crate::session::RuntimeInteractionChoiceStyle::Primary)),
                 crate::session::RuntimeInteractionChoice::new("deny","Deny","deny",Some(crate::session::RuntimeInteractionChoiceStyle::Danger))],
            None,None,None,
        );
        let resolution = self
            .create_runtime_interaction(
                crate::runtime::state::InteractionSurface::named("skill_catalog_permission"),
                session.id(),
                interaction,
            )
            .await?
            .await
            .map_err(|_| failure("skill catalog approval ended without a decision"))?;
        self.authorize_current_external_command()?;
        Ok(classify_skill_mutation_approval(&resolution))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SkillMutationApproval {
    Approved,
    Denied,
    TimedOut,
}

fn classify_skill_mutation_approval(
    resolution: &crate::runtime::state::PendingInteractionResolution,
) -> SkillMutationApproval {
    match resolution.explicit_choice() {
        Some("allow") => SkillMutationApproval::Approved,
        Some(_) => SkillMutationApproval::Denied,
        None => SkillMutationApproval::TimedOut,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_mutation_timeout_is_not_classified_as_denial() {
        let timed_out = crate::runtime::state::PendingInteractionResolution {
            status: "timed_out",
            choice_id: Some("deny".into()),
            reply: Some("deny".into()),
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        };
        assert_eq!(
            classify_skill_mutation_approval(&timed_out),
            SkillMutationApproval::TimedOut
        );

        let denied = crate::runtime::state::PendingInteractionResolution {
            status: "answered",
            choice_id: Some("deny".into()),
            reply: Some("deny".into()),
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        };
        assert_eq!(
            classify_skill_mutation_approval(&denied),
            SkillMutationApproval::Denied
        );

        let approved = crate::runtime::state::PendingInteractionResolution {
            status: "answered",
            choice_id: Some("allow".into()),
            reply: Some("allow".into()),
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        };
        assert_eq!(
            classify_skill_mutation_approval(&approved),
            SkillMutationApproval::Approved
        );
    }
}
