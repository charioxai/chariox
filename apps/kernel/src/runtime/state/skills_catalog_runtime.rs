//! MP-08 / MP-10 / MP-11: home catalog operations shared by clients and runtime tools.
//! Startup admission remains closed until the complete durable reset is certified.
use super::skills_turn_authority::SkillToolOrigin;
use super::*;
use crate::skill::{
    resolver::{admit_load, discovery_page},
    service::SkillCatalogService,
    storage::SkillCatalogStorage,
    v2::*,
};
use base64::Engine;

pub(super) const ALREADY_SUPPLIED_SKILL_ERROR: &str =
    "these instructions are already loaded and were already supplied in the current context; continue using that body instead of loading a duplicate";

/// MP-08 / MP-10 / MP-11: only the kernel that owns the home catalog and finished its
/// startup reset serves Skills.
pub(super) fn catalog_available(durable: &DurableKernelStateStore) -> bool {
    durable.owns_skill_catalog() && durable.skills_v2_reset_complete().unwrap_or(false)
}

/// MP-08 / MP-10 / MP-11: all status/registration paths project one kernel-owned gate.
pub(crate) fn control_capabilities(durable: &DurableKernelStateStore) -> Vec<String> {
    capabilities_for_readiness(catalog_available(durable))
}
fn capabilities_for_readiness(ready: bool) -> Vec<String> {
    crate::local::RUNTIME_CONTROL_CAPABILITIES
        .iter()
        .copied()
        .chain(
            ready
                .then_some([
                    crate::local::SKILLS_V2_RUNTIME_CAPABILITY,
                    crate::local::SKILLS_REPOSITORY_UPDATE_CAPABILITY,
                ])
                .into_iter()
                .flatten(),
        )
        .map(str::to_owned)
        .collect()
}

fn unavailable() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "skills.v2",
        message: "Skills v2 catalog service is not available on this kernel: the home catalog belongs to another kernel or its startup reset is incomplete"
            .into(),
    }
}
fn skill_error(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "skills.v2",
        message: message.into(),
    }
}

impl KernelRuntimeState {
    pub(crate) fn with_skills_catalog_caller(
        &self,
        command: &crate::runtime::command::KernelCommand,
    ) -> Self {
        let mut state = self.clone();
        state.skills_catalog_caller = Some((command.source.clone(), command.caller.clone()));
        state
    }

    pub(crate) fn skills_v2_runtime_available(&self) -> bool {
        catalog_available(&self.owned.durable_state_store)
    }
    pub(crate) fn control_capabilities(&self) -> Vec<String> {
        control_capabilities(&self.owned.durable_state_store)
    }
    pub(crate) fn ensure_skills_v2_catalog_ready(&self) -> Result<(), DaemonError> {
        self.skills_catalog_service().map(|_| ())
    }

    /// Refuses a `$name` chip naming an Off, replaced or stale skill before the prompt is
    /// admitted, so the user sees why; the turn applies the same rule when it pins its catalog.
    pub(crate) fn admit_skill_selections(
        &self,
        session_id: &str,
        selections: &[crate::skill::v2::SkillSelection],
    ) -> Result<(), DaemonError> {
        let chariox: Vec<_> = selections
            .iter()
            .filter_map(|selection| match selection {
                crate::skill::v2::SkillSelection::Chariox {
                    skill_id,
                    name,
                    catalog_revision,
                } => Some((skill_id, name, *catalog_revision)),
                crate::skill::v2::SkillSelection::Native { .. } => None,
            })
            .collect();
        if chariox.is_empty() {
            return Ok(());
        }
        let catalog = self.skills_catalog_service()?.storage.snapshot()?;
        let session = self.owned.session_store.get_session(session_id)?;
        let rows = crate::skill::resolver::projections(&catalog, Some(session.project_id()), &[]);
        for (skill_id, name, catalog_revision) in chariox {
            crate::skill::resolver::admit_chariox_selection(
                &rows,
                catalog.revision,
                skill_id,
                name,
                catalog_revision,
            )?;
        }
        Ok(())
    }

    pub(super) fn skills_catalog_service(&self) -> Result<SkillCatalogService, DaemonError> {
        if !catalog_available(&self.owned.durable_state_store) {
            return Err(unavailable());
        }
        let config = self.owned.config_projection.snapshot();
        let home = config.user_config_path.parent().ok_or_else(unavailable)?;
        Ok(SkillCatalogService::new(SkillCatalogStorage::new(
            home,
            self.owned.durable_state_store.clone(),
        )?))
    }

    /// The router supplies authenticated caller identity; a JSON skill source
    /// cannot choose its owner, a Project it cannot view, or its mutation policy.
    pub(crate) async fn execute_skills_catalog_request(
        &self,
        request: SkillsV2Request,
        caller_user_id: String,
    ) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
        self.execute_skills_catalog_request_with_origin(request, caller_user_id, None)
            .await
    }
    pub(super) async fn execute_skills_catalog_request_with_origin(
        &self,
        request: SkillsV2Request,
        caller_user_id: String,
        origin: Option<SkillToolOrigin>,
    ) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
        self.authorize_current_external_command()?;
        let state = self.clone();
        let response = tokio::task::spawn_blocking(move || {
            let result = state.execute_skills_catalog_request_blocking(
                request,
                &caller_user_id,
                origin.as_ref(),
            )?;
            Ok(crate::local::LocalDaemonResponse::SkillsV2 { result })
        })
        .await
        .map_err(|_| skill_error("Skills catalog operation did not complete"))?;
        if matches!(
            response,
            Ok(crate::local::LocalDaemonResponse::SkillsV2 {
                result: SkillsV2Response::Published { .. }
            })
        ) {
            let state = self.clone();
            tokio::spawn(async move {
                state.refresh_leased_native_skill_views().await;
            });
        }
        response
    }

    pub(super) fn skills_host_owner(&self, user: &str) -> bool {
        let config = self.owned.config_projection.snapshot();
        if let Some((source, caller)) = &self.skills_catalog_caller {
            return caller
                .user_id
                .as_deref()
                .unwrap_or(crate::session::DEFAULT_LOCAL_USER_ID)
                == user
                && crate::runtime::cloud_relay_authorization::kernel_cloud_caller_owner(
                    &config, source, caller,
                );
        }
        // Internal skill tools and feeds supply an owner from kernel-owned agent
        // or attachment state. Client requests must retain their transport identity.
        user == crate::session::DEFAULT_LOCAL_USER_ID
            || config
                .cloud_relay
                .as_ref()
                .is_some_and(|profile| profile.user_id == user)
    }
    pub(super) fn ensure_skill_project_visible(
        &self,
        project: Option<&str>,
        user: &str,
    ) -> Result<(), DaemonError> {
        if let Some(id) = project {
            crate::skill::catalog::validate_id(id)?;
            if !self.skills_host_owner(user)
                && !self
                    .owned
                    .session_store
                    .list_visible_projects(user, true, |session| {
                        self.owned.is_room_member(session, user)
                    })
                    .iter()
                    .any(|project| project.id() == id)
            {
                return Err(skill_error(
                    "Project skills require membership in that Project",
                ));
            }
            self.owned.session_store.get_project(id)?;
        }
        Ok(())
    }
    pub(super) fn ensure_skill_mutation_owner(
        &self,
        mutation: &SkillCatalogMutation,
        user: &str,
    ) -> Result<(), DaemonError> {
        if !self.skills_host_owner(user) {
            return Err(skill_error(
                "the home kernel owner must authorize skill catalog mutations",
            ));
        }
        if let SkillScope::Project { project_id } = &mutation.scope {
            self.ensure_skill_project_visible(Some(project_id), user)?;
        }
        for action in &mutation.actions {
            if let SkillCatalogAction::Move {
                destination: SkillScope::Project { project_id },
                ..
            } = action
            {
                self.ensure_skill_project_visible(Some(project_id), user)?;
            }
        }
        Ok(())
    }
    fn native_review_sources(
        &self,
        mutation: &SkillCatalogMutation,
        user: &str,
        origin: Option<&SkillToolOrigin>,
    ) -> Result<BTreeMap<usize, crate::skill::service::VerifiedNativeSkillSource>, DaemonError>
    {
        let config = self.owned.config_projection.snapshot();
        let prefix = format!("{}:", config.daemon_id);
        let mut sources = BTreeMap::new();
        for (index, action) in mutation.actions.iter().enumerate() {
            let source = match action {
                SkillCatalogAction::Install { source, .. }
                | SkillCatalogAction::Update { source, .. } => source,
                _ => continue,
            };
            let SkillInstallSource::Native { selection } = source else {
                continue;
            };
            let SkillSelection::Native { execution_id, .. } = selection else {
                return Err(skill_error(
                    "Import requires a source-bound From Provider entry",
                ));
            };
            if let Some(inventory) =
                self.installed_skill_inventory_for(user, selection, mutation.expected_revision)
            {
                if origin.is_some() {
                    return Err(skill_error("agents may import only their own execution-local provider skill; use the user Skills screen for another agent"));
                }
                let details = inventory?.details(selection)?;
                sources.insert(
                    index,
                    verified_native_source(selection, details, &config.host_machine_id)?,
                );
                continue;
            }
            let run_id = execution_id.strip_prefix(&prefix).ok_or_else(|| {
                skill_error("native import must be resolved on the selected execution kernel")
            })?;
            let run = self.owned.provider_store.get_run(run_id)?;
            let agent_id = run
                .agent_instance_id()
                .ok_or_else(|| skill_error("native import requires the focused agent"))?;
            if origin.is_some_and(|origin| {
                origin.agent_id != agent_id || origin.session_id != run.session_id()
            }) {
                return Err(skill_error("agents may import only their own execution-local provider skill; use the user Skills screen for another agent"));
            }
            self.skill_agent_session(run.session_id(), agent_id, user)?;
            let started = std::time::Instant::now();
            let inventory =
                self.local_skill_inventory(agent_id, mutation.expected_revision, false)?;
            let details = inventory.details(selection)?;
            crate::logging::info_with_fields(
                "daemon.skills",
                "skills native import source resolved",
                serde_json::json!({
                    "agent_id": agent_id,
                    "elapsed_ms": started.elapsed().as_millis() as u64,
                }),
            );
            sources.insert(
                index,
                verified_native_source(selection, details, &config.host_machine_id)?,
            );
        }
        Ok(sources)
    }

    fn skill_agent_session(
        &self,
        session_id: &str,
        agent_id: &str,
        user: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(skill_error(
                "skill target agent does not belong to this session",
            ));
        }
        let session = self.owned.session_store.get_session(session_id)?;
        if !self.skills_host_owner(user) && !session.has_member(user) {
            return Err(skill_error(
                "session membership is required to view or load its skills",
            ));
        }
        Ok(session)
    }

    fn execute_skills_catalog_request_blocking(
        &self,
        request: SkillsV2Request,
        user: &str,
        origin: Option<&SkillToolOrigin>,
    ) -> Result<SkillsV2Response, DaemonError> {
        if let Some(origin) = origin {
            self.current_skill_tool_prompt(
                &origin.session_id,
                &origin.agent_id,
                &origin.prompt_id,
            )?;
        }
        let service = self.skills_catalog_service()?;
        match request {
            SkillsV2Request::Catalog {
                project_id,
                agent_id,
            } => {
                self.ensure_skill_project_visible(project_id.as_deref(), user)?;
                let focused = match &agent_id {
                    Some(id) => {
                        let agent = self.owned.agent_store.get_agent(id)?;
                        let session = self.skill_agent_session(agent.session_id(), id, user)?;
                        if project_id.as_deref() != Some(session.project_id()) {
                            return Err(skill_error(
                                "focused agent Project changed; refresh Skills",
                            ));
                        }
                        Some(agent)
                    }
                    None => None,
                };
                let snapshot = service.storage.snapshot()?;
                let run_native = match &focused {
                    Some(agent) => self
                        .agent_native_entries(agent.id(), snapshot.revision, false)?
                        .map(|native| native.entries),
                    None => None,
                };
                // Only the focused run decides how a skill reaches its turns; the
                // installed providers below are listed, never delivered through.
                let listed_by_run = run_native
                    .as_ref()
                    .and(focused.as_ref())
                    .and_then(|agent| crate::provider::canonical_provider_family(agent.provider()));
                let mut native = run_native.unwrap_or_default();
                let revision = snapshot.revision;
                let skills =
                    crate::skill::resolver::projections(&snapshot, project_id.as_deref(), &native);
                // Every installed provider lists its skills with no run, except the one
                // whose focused run already lists them.
                if let Some(project_id) = project_id.as_deref() {
                    native.extend(self.installed_native_entries(
                        user,
                        project_id,
                        revision,
                        listed_by_run,
                    ));
                }
                let snapshot = service.storage.snapshot()?;
                if snapshot.revision != revision {
                    return Err(skill_error("catalog changed; refresh Skills"));
                }
                let packages=snapshot.catalogs.into_iter().filter(|catalog|catalog.scope==SkillScope::Chariox || matches!(&catalog.scope,SkillScope::Project {project_id:id} if Some(id)==project_id.as_ref())).flat_map(|catalog|catalog.packages).collect();
                Ok(SkillsV2Response::Catalog {
                    revision,
                    skills,
                    packages,
                    native,
                    metadata_budget_percent: self
                        .owned
                        .config_projection
                        .snapshot()
                        .user_config
                        .skills
                        .metadata_budget_percent
                        .get(),
                })
            }
            SkillsV2Request::Get {
                skill_id,
                project_id,
            } => {
                self.ensure_skill_project_visible(project_id.as_deref(), user)?;
                let (_, rows) = service.projections(project_id.as_deref(), &[])?;
                let skill = rows
                    .into_iter()
                    .find(|row| row.skill.id == skill_id)
                    .ok_or_else(|| {
                        skill_error("skill was removed or is outside this Project; refresh Skills")
                    })?;
                let (body, _) = verified_body(&service, &skill.skill)?;
                Ok(SkillsV2Response::Detail { skill, body })
            }
            SkillsV2Request::Preview { mutation } => {
                self.ensure_skill_mutation_owner(&mutation, user)?;
                let native = self.native_review_sources(&mutation, user, origin)?;
                let workspace = if let Some(origin) = origin {
                    let agent = self.owned.agent_store.get_agent(&origin.agent_id)?;
                    let session = self.owned.session_store.get_session(&origin.session_id)?;
                    if agent.remote_execution().is_some() {
                        None
                    } else {
                        Some(PathBuf::from(
                            agent.worktree_id().unwrap_or_else(|| session.worktree_id()),
                        ))
                    }
                } else {
                    None
                };
                let access = if origin.is_some() {
                    crate::skill::source_access::SkillSourceAccess::Agent {
                        workspace: workspace.as_deref(),
                    }
                } else {
                    crate::skill::source_access::SkillSourceAccess::Owner
                };
                service.preview_review_with_source_access(user, &mutation, &native, access)
            }
            SkillsV2Request::ResolveRepository { url } => {
                if !self.skills_host_owner(user) {
                    return Err(skill_error(
                        "only the home kernel owner or their agents can import a repository",
                    ));
                }
                if origin.is_some() {
                    crate::skill::source_access::SkillSourceAccess::Agent { workspace: None }
                        .repository_url(&url)?;
                }
                service.resolve_repository(&url)
            }
            SkillsV2Request::ResolveRepositoryUpdate { package_id } => {
                if !self.skills_host_owner(user) {
                    return Err(skill_error(
                        "only the home kernel owner or their agents can update a repository package",
                    ));
                }
                service.resolve_repository_update(&package_id)
            }
            SkillsV2Request::Mutate {
                mutation,
                review_receipt_id,
            } => {
                self.ensure_skill_mutation_owner(&mutation, user)?;
                let (_, affected) =
                    service.reviewed_changes(user, &mutation, &review_receipt_id)?;
                self.authorize_current_external_command()?;
                let published = self.with_skill_tool_origin(origin, || {
                    service.publish_reviewed(user, &mutation, &review_receipt_id)
                })?;
                let (removed_skill_ids, changed_skill_ids): (Vec<_>, Vec<_>) = affected
                    .into_iter()
                    .map(|record| record.id)
                    .partition(|id| published.record(id).is_none());
                self.owned.runtime_projection_changes.record_change();
                Ok(SkillsV2Response::Published {
                    revision: published.revision,
                    changed_skill_ids,
                    removed_skill_ids,
                })
            }
            SkillsV2Request::Loads {
                session_id,
                agent_id,
            } => {
                let session = self.owned.session_store.get_session(&session_id)?;
                if !self.skills_host_owner(user) && !session.has_member(user) {
                    return Err(skill_error(
                        "session membership is required to view skill deliveries",
                    ));
                }
                if let Some(id) = &agent_id {
                    self.skill_agent_session(&session_id, id, user)?;
                }
                let records = service
                    .storage
                    .loads(&session_id)?
                    .into_iter()
                    .filter(|record| agent_id.as_ref().is_none_or(|id| id == &record.agent_id))
                    .collect();
                Ok(SkillsV2Response::Loads { records })
            }
            SkillsV2Request::List {
                session_id,
                agent_id,
                cursor,
                limit,
            } => {
                let session = self.skill_agent_session(&session_id, &agent_id, user)?;
                let prompt = self
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &agent_id)
                    .filter(|prompt| origin.is_none_or(|origin| prompt.id() == origin.prompt_id))
                    .ok_or_else(|| {
                        skill_error("list_skills requires the current kernel-owned turn")
                    })?;
                let authority = prompt
                    .skill_turn_authority()
                    .ok_or_else(|| skill_error("this turn has no admitted skill catalog"))?;
                if authority.project_id != session.project_id() {
                    return Err(skill_error(
                        "Project changed during this turn; submit a new turn before loading skills",
                    ));
                }
                let catalog = service
                    .storage
                    .snapshot_at_revision(authority.catalog_revision)?;
                let revision = catalog.revision;
                let native = self.turn_native_entries(authority, &agent_id)?;
                let rows = crate::skill::resolver::projections(
                    &catalog,
                    Some(session.project_id()),
                    &native,
                );
                let (skills, next_cursor) =
                    discovery_page(&rows, revision, cursor.as_deref(), limit)?;
                Ok(SkillsV2Response::Page {
                    revision,
                    skills,
                    next_cursor,
                })
            }
            SkillsV2Request::Load {
                session_id,
                agent_id,
                skill_id,
            } => {
                let session = self.skill_agent_session(&session_id, &agent_id, user)?;
                let prompt = self
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &agent_id)
                    .filter(|prompt| origin.is_none_or(|origin| prompt.id() == origin.prompt_id))
                    .ok_or_else(|| {
                        skill_error("load_skill requires a current kernel-owned provider turn")
                    })?;
                let authority = prompt.skill_turn_authority().ok_or_else(|| {
                    skill_error("this turn has no admitted skill catalog; submit a new turn")
                })?;
                if authority.project_id != session.project_id() {
                    return Err(skill_error(
                        "Project changed during this turn; submit a new turn before loading skills",
                    ));
                }
                let catalog = service
                    .storage
                    .snapshot_at_revision(authority.catalog_revision)?;
                let native = self.turn_native_entries(authority, &agent_id)?;
                let rows = crate::skill::resolver::projections(
                    &catalog,
                    Some(session.project_id()),
                    &native,
                );
                let explicit = authority.explicit_skill_ids.clone();
                let current = service.storage.snapshot()?;
                let current_rows =
                    crate::skill::resolver::projections(&current, Some(session.project_id()), &[]);
                admit_load(&current_rows, &skill_id, &explicit)?;
                let row = admit_load(&rows, &skill_id, &explicit)?;
                let skill_id = row.skill.id.clone();
                if let SkillDelivery::ProvidedBy { provider, .. } = &row.delivery {
                    return Err(skill_error(&format!("this instruction is provided by {provider}; use the supported native invocation instead of loading a duplicate Chariox body")));
                }
                let already_supplied = authority.prompt_delivery_skill_ids.contains(&skill_id)
                    || authority
                        .held_skill_digests
                        .get(&skill_id)
                        .is_some_and(|digest| digest == &row.skill.digest)
                    || service.storage.loads(&session_id)?.iter().any(|loaded| {
                        loaded.agent_id == agent_id
                            && loaded.context_generation == authority.context_generation
                            && loaded.skill_id == skill_id
                            && loaded.digest == row.skill.digest
                            && (authority.is_leased() || loaded.run_id == authority.provider_run_id)
                    });
                if already_supplied {
                    return Err(skill_error(ALREADY_SUPPLIED_SKILL_ERROR));
                }
                let (body, mut root) = verified_body(&service, &row.skill)?;
                if let Some(remote_root) = authority.remote_roots.get(&skill_id) {
                    // The leased agent reads the package where the worker verified it.
                    root = remote_root.clone();
                }
                let result = SkillsV2Response::Loaded {
                    skill_id: skill_id.clone(),
                    digest: row.skill.digest.clone(),
                    body,
                    root,
                    files: row.skill.files.clone(),
                };
                // The instruction tool uses one JSON text result. Count its
                // actual escaped body, paths and manifest, plus a wrapper bound,
                // converted to conservative tokens to match body_budget_tokens.
                let response_bytes = serde_json::to_vec(&result)
                    .map_err(|_| skill_error("cannot encode instruction body"))?
                    .len() as u64
                    + 256;
                let response_tokens =
                    crate::skill::resolver::conservative_tokens_for_bytes(response_bytes);
                let remaining_context = self.turn_remaining_context(authority);
                let record = SkillLoadRecord {
                    skill_id: skill_id.clone(),
                    digest: row.skill.digest.clone(),
                    session_id: session_id.clone(),
                    agent_id: agent_id.clone(),
                    run_id: authority.provider_run_id.clone(),
                    prompt_id: prompt.id().into(),
                    reason: if explicit.contains(&skill_id) {
                        SkillLoadReason::Explicit
                    } else {
                        SkillLoadReason::Model
                    },
                    context_generation: authority.context_generation.clone(),
                    delivered_at_ms: 0,
                };
                self.owned.reserve_skill_body(
                    authority,
                    response_tokens,
                    &record,
                    remaining_context,
                )?;
                // Returning a body is not a Loaded receipt. The provider/runtime
                // response acknowledgement owns recording actual delivery.
                Ok(result)
            }
            SkillsV2Request::NativeInventory { agent_id, refresh } => {
                let agent = self.owned.agent_store.get_agent(&agent_id)?;
                self.skill_agent_session(agent.session_id(), &agent_id, user)?;
                let inventory = self
                    .agent_native_entries(&agent_id, service.storage.snapshot()?.revision, refresh)?
                    .ok_or_else(|| {
                        skill_error("native inventory requires the focused provider to start; submit a turn or attach its native TUI")
                    })?;
                Ok(SkillsV2Response::NativeInventory {
                    entries: inventory.entries,
                    inventory_revision: inventory.revision,
                })
            }
            SkillsV2Request::NativeDetails {
                agent_id,
                selection,
            } => {
                let revision = service.storage.snapshot()?.revision;
                if let Some(inventory) =
                    self.installed_skill_inventory_for(user, &selection, revision)
                {
                    let details = super::skills_native_inventory::native_details(
                        &inventory?,
                        &selection,
                        self.owned
                            .config_projection
                            .snapshot()
                            .host_machine_id
                            .clone(),
                    )?;
                    return Ok(SkillsV2Response::NativeDetails { details });
                }
                let agent_id = agent_id.ok_or_else(|| {
                    skill_error(
                        "focus the agent whose provider lists this skill and choose it again",
                    )
                })?;
                let agent = self.owned.agent_store.get_agent(&agent_id)?;
                self.skill_agent_session(agent.session_id(), &agent_id, user)?;
                if agent.remote_execution().is_some() {
                    let revision = service.storage.snapshot()?.revision;
                    let (_, details) = tokio::runtime::Handle::current().block_on(
                        self.recovering_remote_skill_native_inventory(
                            &agent,
                            revision,
                            false,
                            Some(selection),
                        ),
                    )?;
                    let details = details.ok_or_else(|| {
                        skill_error("native inventory requires the focused provider to start; submit a turn or attach its native TUI")
                    })?;
                    return Ok(SkillsV2Response::NativeDetails { details });
                }
                let inventory = self.local_skill_inventory(
                    &agent_id,
                    service.storage.snapshot()?.revision,
                    false,
                )?;
                let details = super::skills_native_inventory::native_details(
                    &inventory,
                    &selection,
                    self.owned
                        .config_projection
                        .snapshot()
                        .host_machine_id
                        .clone(),
                )?;
                Ok(SkillsV2Response::NativeDetails { details })
            }
            SkillsV2Request::NativeDetailsBatch {
                project_id,
                agent_id,
                cursor,
                limit,
            } => self.native_details_batch(
                &service,
                project_id.as_deref(),
                agent_id.as_deref(),
                cursor.as_deref(),
                limit,
                user,
            ),
            SkillsV2Request::Submit { .. } => Err(skill_error(
                "source-aware submission must use the ordinary agent prompt lane",
            )),
        }
    }

    fn native_details_batch(
        &self,
        service: &SkillCatalogService,
        project_id: Option<&str>,
        agent_id: Option<&str>,
        cursor: Option<&str>,
        limit: Option<u32>,
        user: &str,
    ) -> Result<SkillsV2Response, DaemonError> {
        use crate::provider::skill_inventory::NativeSkillInventory;
        use crate::skill::v2::{NativeSkillDetails, NativeSkillEntry, NativeSkillProvenance};
        use sha2::{Digest, Sha256};

        const DEFAULT_LIMIT: u32 = 100;
        const MAX_LIMIT: u32 = 200;
        const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;

        enum BatchSource {
            Local(Box<NativeSkillInventory>),
            Remote {
                agent: Box<crate::agent::AgentInstance>,
                execution_id: String,
                revision: String,
                entries: Vec<NativeSkillEntry>,
            },
        }
        impl BatchSource {
            fn len(&self) -> usize {
                match self {
                    Self::Local(inv) => inv.entries.len(),
                    Self::Remote { entries, .. } => entries.len(),
                }
            }
            fn token_parts(&self) -> (&str, &str) {
                match self {
                    Self::Local(inv) => (inv.execution_id(), inv.revision.as_str()),
                    Self::Remote {
                        execution_id,
                        revision,
                        ..
                    } => (execution_id.as_str(), revision.as_str()),
                }
            }
        }

        self.ensure_skill_project_visible(project_id, user)?;
        let focused = match agent_id {
            Some(id) => {
                let agent = self.owned.agent_store.get_agent(id)?;
                let session = self.skill_agent_session(agent.session_id(), id, user)?;
                if project_id != Some(session.project_id()) {
                    return Err(skill_error("focused agent Project changed; refresh Skills"));
                }
                Some(agent)
            }
            None => None,
        };

        let revision = service.storage.snapshot()?.revision;
        let mut sources = Vec::new();
        let mut listed_by_run = None;

        if let Some(agent) = &focused {
            if agent.remote_execution().is_some() {
                let (remote_inv, _) = tokio::runtime::Handle::current().block_on(
                    self.recovering_remote_skill_native_inventory(agent, revision, false, None),
                )?;
                if let Some(remote_inv) = remote_inv {
                    listed_by_run = crate::provider::canonical_provider_family(agent.provider());
                    let execution_id = remote_inv
                        .entries
                        .first()
                        .and_then(|e| match &e.selection {
                            SkillSelection::Native { execution_id, .. } => {
                                Some(execution_id.clone())
                            }
                            _ => None,
                        })
                        .unwrap_or_else(|| format!("remote:{}", agent.id()));
                    sources.push(BatchSource::Remote {
                        agent: Box::new(agent.clone()),
                        execution_id,
                        revision: remote_inv.revision,
                        entries: remote_inv.entries,
                    });
                }
            } else {
                let session = self.owned.session_store.get_session(agent.session_id())?;
                if self
                    .owned
                    .provider_store
                    .get_run_for_agent(session.id(), agent.id())
                    .is_some()
                {
                    let inv = self.local_skill_inventory(agent.id(), revision, false)?;
                    listed_by_run = crate::provider::canonical_provider_family(agent.provider());
                    sources.push(BatchSource::Local(Box::new(inv)));
                }
            }
        }

        if let Some(project_id) = project_id {
            for inv in self.installed_native_inventories(user, project_id, revision, listed_by_run)
            {
                sources.push(BatchSource::Local(Box::new(inv)));
            }
        }

        let mut token_hasher = Sha256::new();
        token_hasher.update(revision.to_le_bytes());
        for source in &sources {
            let (exec_id, inv_rev) = source.token_parts();
            token_hasher.update((exec_id.len() as u64).to_le_bytes());
            token_hasher.update(exec_id.as_bytes());
            token_hasher.update((inv_rev.len() as u64).to_le_bytes());
            token_hasher.update(inv_rev.as_bytes());
        }
        let full_token = format!("{:x}", token_hasher.finalize());
        let token = &full_token[..16];

        let total: usize = sources.iter().map(BatchSource::len).sum();
        let offset = match cursor {
            None => 0,
            Some(cursor) => {
                let (cursor_token, raw_offset) = cursor
                    .split_once(':')
                    .ok_or_else(|| skill_error("invalid native details cursor"))?;
                if cursor_token != token {
                    return Err(skill_error(
                        "native skill inventory changed; restart native details batch",
                    ));
                }
                let parsed = raw_offset
                    .parse::<usize>()
                    .map_err(|_| skill_error("invalid native details cursor"))?;
                if parsed > total {
                    return Err(skill_error("invalid native details cursor"));
                }
                parsed
            }
        };

        let page_limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
        let source_machine = self
            .owned
            .config_projection
            .snapshot()
            .host_machine_id
            .clone();
        let mut details = Vec::new();
        let mut accumulated_bytes = 0_usize;
        let mut next_offset = offset;

        let mut flat_index = 0_usize;
        'outer: for source in &sources {
            let count = source.len();
            if flat_index + count <= offset {
                flat_index += count;
                continue;
            }
            let start_in_source = offset.saturating_sub(flat_index);
            for local_index in start_in_source..count {
                if details.len() >= page_limit {
                    break 'outer;
                }
                let item: NativeSkillDetails = match source {
                    BatchSource::Local(inv) => {
                        super::skills_native_inventory::native_details_for_batch(
                            inv,
                            &inv.entries[local_index],
                            source_machine.clone(),
                        )
                    }
                    BatchSource::Remote { agent, entries, .. } => {
                        let entry = &entries[local_index];
                        match tokio::runtime::Handle::current().block_on(
                            self.recovering_remote_skill_native_inventory(
                                agent,
                                revision,
                                false,
                                Some(entry.selection.clone()),
                            ),
                        ) {
                            Ok((_, Some(detail))) => detail,
                            Ok((_, None)) => NativeSkillDetails {
                                entry: entry.clone(),
                                provenance: NativeSkillProvenance {
                                    source_machine: None,
                                    locator: None,
                                    provider_version: None,
                                },
                                body: None,
                                files: Vec::new(),
                                declared_version: None,
                                compatibility_notes: Vec::new(),
                                unavailable_reason: Some(
                                    "native inventory requires the focused provider to start; submit a turn or attach its native TUI"
                                        .into(),
                                ),
                            },
                            Err(error) => NativeSkillDetails {
                                entry: entry.clone(),
                                provenance: NativeSkillProvenance {
                                    source_machine: None,
                                    locator: None,
                                    provider_version: None,
                                },
                                body: None,
                                files: Vec::new(),
                                declared_version: None,
                                compatibility_notes: Vec::new(),
                                unavailable_reason: Some(error.to_string()),
                            },
                        }
                    }
                };
                let item_bytes = serde_json::to_vec(&item)
                    .map(|bytes| bytes.len())
                    .unwrap_or(0);
                if !details.is_empty()
                    && accumulated_bytes.saturating_add(item_bytes) > MAX_PAGE_BYTES
                {
                    break 'outer;
                }
                accumulated_bytes = accumulated_bytes.saturating_add(item_bytes);
                details.push(item);
                next_offset = flat_index + local_index + 1;
            }
            flat_index += count;
        }

        if service.storage.snapshot()?.revision != revision {
            return Err(skill_error("catalog changed; refresh Skills"));
        }
        let next_cursor = (next_offset < total).then(|| format!("{token}:{next_offset}"));
        Ok(SkillsV2Response::NativeDetailsBatch {
            revision,
            details,
            next_cursor,
        })
    }
}
/// An import source from a provider's listed skill: the files it lists, pinned by digest.
fn verified_native_source(
    selection: &SkillSelection,
    details: crate::provider::skill_inventory::NativeSkillDetails,
    host_machine_id: &str,
) -> Result<crate::skill::service::VerifiedNativeSkillSource, DaemonError> {
    let digest = details.manifest_digest.ok_or_else(|| {
        skill_error("native source files are unavailable; refresh Details before importing")
    })?;
    let payload = if let Some(root) = details.root {
        crate::skill::service::VerifiedNativeSkillPayload::Directory(root)
    } else if let Some(package) = details.built_in_package {
        crate::skill::service::VerifiedNativeSkillPayload::BuiltIn {
            package,
            locator: "built-in".into(),
        }
    } else {
        return Err(skill_error("native source root is unavailable"));
    };
    Ok(crate::skill::service::VerifiedNativeSkillSource {
        selection: selection.clone(),
        payload,
        digest,
        source_machine: Some(host_machine_id.to_string()),
    })
}

fn verified_body(
    service: &SkillCatalogService,
    record: &SkillRecord,
) -> Result<(String, String), DaemonError> {
    let root = service.verified_package_root(record)?;
    let package = crate::skill::package_skill_directory(&root)?;
    if package.version_hash != record.digest {
        return Err(skill_error(
            "immutable skill package changed; reinstall before loading",
        ));
    }
    let file = package
        .files
        .iter()
        .find(|file| file.path == "SKILL.md")
        .ok_or_else(|| skill_error("verified skill has no SKILL.md"))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&file.content_base64)
        .map_err(|_| skill_error("invalid verified skill encoding"))?;
    let body =
        String::from_utf8(bytes).map_err(|_| skill_error("skill instructions must be UTF-8"))?;
    Ok((body, root.to_string_lossy().into_owned()))
}

#[cfg(test)]
mod capability_tests {
    use super::*;
    #[test]
    fn skill_runtime_capability_follows_readiness_without_changing_other_controls() {
        let closed = capabilities_for_readiness(false);
        assert_eq!(
            closed,
            crate::local::RUNTIME_CONTROL_CAPABILITIES
                .iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
        );
        let ready = capabilities_for_readiness(true);
        assert_eq!(
            ready
                .iter()
                .filter(|value| value.as_str() == crate::local::SKILLS_V2_RUNTIME_CAPABILITY)
                .count(),
            1
        );
        assert_eq!(
            ready
                .iter()
                .filter(|value| value.as_str() == crate::local::SKILLS_REPOSITORY_UPDATE_CAPABILITY)
                .count(),
            1
        );
        assert!(closed.iter().all(|value| ready.contains(value)));
        assert_eq!(ready.len(), closed.len() + 2);
    }
}

#[cfg(test)]
mod owner_gate_tests {
    use super::*;

    #[tokio::test]
    async fn catalog_owner_requires_the_authenticated_relay_principal() {
        use crate::runtime::command::{
            KernelCaller, KernelCallerKind, KernelCommand, KernelCommandSource,
        };
        let mut config = crate::DaemonConfig::for_tests();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: "owner".into(),
            realm_id: "owner-realm".into(),
            ..Default::default()
        });
        let app = crate::DaemonApp::bootstrap(config).unwrap();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::new(tokio::sync::Mutex::new(app)),
            1,
        );
        crate::test_support::install_skill_through_requests(&router, "owner-skill", 0).await;
        for (kind, user, realm, allowed) in [
            (
                KernelCallerKind::RemoteClient,
                "owner",
                Some("wrong-realm"),
                false,
            ),
            (KernelCallerKind::RemoteClient, "owner", None, false),
            (
                KernelCallerKind::RemoteKernel,
                "owner",
                Some("owner-realm"),
                false,
            ),
            (
                KernelCallerKind::HostedService,
                "owner",
                Some("owner-realm"),
                false,
            ),
            (
                KernelCallerKind::LocalClient,
                "local",
                Some("owner-realm"),
                false,
            ),
            (
                KernelCallerKind::RemoteClient,
                "local",
                Some("owner-realm"),
                false,
            ),
            (
                KernelCallerKind::RemoteClient,
                "member",
                Some("owner-realm"),
                false,
            ),
            (
                KernelCallerKind::RemoteClient,
                "owner",
                Some("owner-realm"),
                true,
            ),
        ] {
            let hosted_service = kind == KernelCallerKind::HostedService;
            let caller = KernelCaller {
                caller_kind: kind,
                user_id: Some(user.into()),
                realm_id: realm.map(str::to_owned),
                ..KernelCaller::for_source(&KernelCommandSource::RelayClient)
            };
            for request in [
                SkillsV2Request::Preview {
                    mutation: install_probe("probe"),
                },
                SkillsV2Request::Mutate {
                    mutation: install_probe("probe"),
                    review_receipt_id: "not-issued".into(),
                },
            ] {
                let preview = matches!(request, SkillsV2Request::Preview { .. });
                let request = LocalDaemonRequest::SkillsV2(request);
                let command = KernelCommand::from_local_request_with_caller(
                    "owner-probe",
                    KernelCommandSource::RelayClient,
                    caller.clone(),
                    None,
                    None,
                    &request,
                );
                let result = router.dispatch(command, request).await;
                if allowed {
                    if preview {
                        assert!(matches!(
                            result.unwrap(),
                            crate::local::LocalDaemonResponse::SkillsV2 {
                                result: SkillsV2Response::Preview { .. }
                            }
                        ));
                    } else if let Err(error) = result {
                        assert!(!error.to_string().contains("home kernel owner"), "{error}");
                    }
                } else {
                    let error =
                        result.expect_err("a user ID alone must not grant catalog ownership");
                    assert!(
                        error.to_string().contains("home kernel owner")
                            || (hosted_service
                                && error
                                    .to_string()
                                    .contains("authorize hosted service request")),
                        "{error}"
                    );
                }
            }
        }
        let snapshot = router
            .runtime_state()
            .skills_catalog_service()
            .unwrap()
            .storage
            .snapshot()
            .unwrap();
        assert_eq!(snapshot.revision, 1);
        assert_eq!(
            snapshot
                .catalogs
                .iter()
                .map(|catalog| catalog.skills.len())
                .sum::<usize>(),
            1
        );
    }

    fn install_probe(name: &str) -> SkillCatalogMutation {
        SkillCatalogMutation {
            scope: SkillScope::Chariox,
            expected_revision: 1,
            actions: vec![SkillCatalogAction::Install {
                source: SkillInstallSource::Content {
                    skill_md: format!("---\nname: {name}\ndescription: Probe {name}\n---\nBody.\n"),
                },
                collision: SkillCollisionAction::Reject,
                package_id: None,
            }],
        }
    }

    // A shared-session member is not the home kernel owner: Preview and Mutate are
    // refused before any review or publish, and the catalog keeps the owner's revision.
    #[tokio::test]
    async fn session_member_cannot_preview_or_mutate_the_home_catalog() {
        let app = crate::DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).unwrap();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::new(tokio::sync::Mutex::new(app)),
            1,
        );
        let state = router.runtime_state();
        let revision =
            crate::test_support::install_skill_through_requests(&router, "owner-skill", 0).await;
        assert_eq!(revision, 1);
        let member = "shared-session-member".to_owned();
        let denial = "the home kernel owner must authorize skill catalog mutations";
        let preview = state
            .execute_skills_catalog_request(
                SkillsV2Request::Preview {
                    mutation: install_probe("member-skill"),
                },
                member.clone(),
            )
            .await
            .unwrap_err();
        assert!(preview.to_string().contains(denial), "{preview}");
        let mutate = state
            .execute_skills_catalog_request(
                SkillsV2Request::Mutate {
                    mutation: install_probe("member-skill"),
                    review_receipt_id: "not-issued".into(),
                },
                member,
            )
            .await
            .unwrap_err();
        assert!(mutate.to_string().contains(denial), "{mutate}");
        let crate::local::LocalDaemonResponse::SkillsV2 {
            result: SkillsV2Response::Catalog {
                revision, skills, ..
            },
        } = state
            .execute_skills_catalog_request(
                SkillsV2Request::Catalog {
                    project_id: None,
                    agent_id: None,
                },
                crate::session::DEFAULT_LOCAL_USER_ID.to_owned(),
            )
            .await
            .unwrap()
        else {
            panic!("Catalog must answer with the catalog");
        };
        assert_eq!(revision, 1);
        assert_eq!(skills.len(), 1);
    }
}
