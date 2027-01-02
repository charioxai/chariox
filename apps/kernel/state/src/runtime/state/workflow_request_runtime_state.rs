use super::*;

// MP-08 / MP-10 / MP-11: keep workflow construction off its caller's poll frame.
pub type WorkflowRequestOutcome = (
    Result<LocalDaemonResponse, DaemonError>,
    Option<crate::session::RuntimeSession>,
);
type AdmittedWorkflowRequestFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = WorkflowRequestOutcome> + Send>>;

impl KernelRuntimeState {
    pub async fn execute_workflow_request(
        &self,
        request: LocalDaemonRequest,
        caller_user_id: String,
        caller_metaagent_id: Option<String>,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<crate::session::RuntimeSession>,
    ) {
        self.execute_workflow_request_with_idempotency(
            request,
            caller_user_id,
            caller_metaagent_id,
            None,
        )
        .await
    }

    pub async fn execute_workflow_request_with_idempotency(
        &self,
        request: LocalDaemonRequest,
        caller_user_id: String,
        caller_metaagent_id: Option<String>,
        idempotency_key: Option<String>,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<crate::session::RuntimeSession>,
    ) {
        self.with_room_request_origin(caller_metaagent_id.as_deref(), &request)
            .boxed_admitted_workflow_request(
                request,
                caller_user_id,
                caller_metaagent_id,
                idempotency_key,
            )
            .await
    }

    /// A preview only computes times from a trigger. It belongs to no Room, so it
    /// is answered here instead of on a Room's workflow lane.
    pub fn preview_workflow_schedule(
        &self,
        request: crate::local::PreviewWorkflowScheduleRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.authorize_current_external_command()?;
        self.owned.workflow_preview_schedule(request)
    }

    /// Whether the current workflow-registry caller must not see owner-wide `~/.chariox/workflows`
    /// entries. Honors a background job's saved start origin over its parent agent's later turn.
    pub(super) fn workflow_caller_withholds_user_scope(
        &self,
        caller_user_id: &str,
        caller_metaagent_id: Option<&str>,
    ) -> bool {
        if !self.acts_for_kernel_owner(caller_user_id) {
            return true;
        }
        if let Some(caller) = self.interaction_answerer.as_ref() {
            if caller.background_work.is_some() {
                return self.is_background_work_for_a_guest(caller);
            }
            if let Some(agent_id) = self.agent_of_grant(&caller.caller_id) {
                if self.agent_sends_for_a_guest(&agent_id) {
                    return true;
                }
            }
        }
        if self.is_carried_out_beside_a_guests_turn() {
            return true;
        }
        caller_metaagent_id.is_some_and(|id| {
            self.agent_sends_for_a_guest(id)
                || !self.owner_consent_of_agent(id).carries_owners_consent()
        })
    }

    #[inline(never)]
    fn boxed_admitted_workflow_request(
        self,
        request: LocalDaemonRequest,
        caller_user_id: String,
        caller_metaagent_id: Option<String>,
        idempotency_key: Option<String>,
    ) -> AdmittedWorkflowRequestFuture {
        Box::pin(self.execute_admitted_workflow_request(
            request,
            caller_user_id,
            caller_metaagent_id,
            idempotency_key,
        ))
    }

    async fn execute_admitted_workflow_request(
        self,
        request: LocalDaemonRequest,
        caller_user_id: String,
        caller_metaagent_id: Option<String>,
        idempotency_key: Option<String>,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<crate::session::RuntimeSession>,
    ) {
        if let Err(error) = self.authorize_current_external_command() {
            return (Err(error), None);
        }
        let owned = &self.owned;

        if let Some(metaagent_id) = caller_metaagent_id.as_deref() {
            if let Err(error) = self.authorize_room_agent_request(metaagent_id, &request) {
                return (Err(error), None);
            }
            if let Err(error) =
                owned.ensure_workflow_request_controlled_by_metaagent(&request, metaagent_id)
            {
                return (Err(error), None);
            }
        }

        let source_update = matches!(
            request,
            LocalDaemonRequest::RegisterWorkflowNotificationSource(_)
        );
        let for_a_guest = self
            .workflow_caller_withholds_user_scope(&caller_user_id, caller_metaagent_id.as_deref());
        let known_workflows = caller_metaagent_id
            .as_deref()
            .and_then(|_| self.workflow_ids_in_request_room(&request));
        let mut outcome = match request {
            request @ (LocalDaemonRequest::RegisterWorkflowNotificationSource(_)
            | LocalDaemonRequest::AttachWorkflowNotification(_)
            | LocalDaemonRequest::DetachWorkflowNotification(_)
            | LocalDaemonRequest::ListWorkflowNotifications(_)) => (
                self.execute_workflow_notification_command(request, &caller_user_id)
                    .await,
                None,
            ),
            LocalDaemonRequest::CreateWorkflow(request) => {
                let result =
                    owned.workflow_create_workflow(request, caller_metaagent_id.as_deref());
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::CreateAgentWorkflow(request) => {
                let result = owned.workflow_create_from_agent(request, &caller_user_id);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::ValidateWorkflowCode(request) => (
                self.execute_workflow_code_validate_request(
                    request,
                    caller_metaagent_id.as_deref(),
                )
                .await,
                None,
            ),
            LocalDaemonRequest::ApplyWorkflowCode(request) => {
                let session_id = request.session_id.clone();
                let res = self
                    .execute_workflow_code_apply_request(
                        request,
                        &caller_user_id,
                        caller_metaagent_id.as_deref(),
                    )
                    .await;
                if let Ok(LocalDaemonResponse::WorkflowCodeApplied { ref result, .. }) = res.0 {
                    owned.session_store.write().set_workflow_code_for_a_guest(
                        &session_id,
                        &result.apply.workflow_id,
                        for_a_guest,
                        true,
                    );
                }
                res
            }
            LocalDaemonRequest::ApplyWorkflowCodeArtifact(request) => {
                self.execute_workflow_code_artifact_apply_request(
                    request,
                    &caller_user_id,
                    caller_metaagent_id.as_deref(),
                )
                .await
            }
            LocalDaemonRequest::RunWorkflowCode(request) => {
                let session_id = request.session_id.clone();
                let res = self
                    .execute_workflow_code_run_request(
                        request,
                        &caller_user_id,
                        caller_metaagent_id.as_deref(),
                    )
                    .await;
                if let Ok(LocalDaemonResponse::WorkflowCodeRun { ref result, .. }) = res.0 {
                    owned.session_store.write().set_workflow_code_for_a_guest(
                        &session_id,
                        &result.apply.apply.workflow_id,
                        for_a_guest,
                        true,
                    );
                }
                res
            }
            LocalDaemonRequest::RunWorkflowCodeArtifact(request) => {
                self.execute_workflow_code_artifact_run_request(
                    request,
                    &caller_user_id,
                    caller_metaagent_id.as_deref(),
                )
                .await
            }
            LocalDaemonRequest::ListWorkflowRegistry(request) => (
                self.execute_workflow_registry_list_request(
                    request,
                    self.workflow_caller_withholds_user_scope(
                        &caller_user_id,
                        caller_metaagent_id.as_deref(),
                    ),
                )
                .await,
                None,
            ),
            LocalDaemonRequest::GetWorkflowRegistryEntry(request) => (
                self.execute_workflow_registry_get_request(
                    request,
                    self.workflow_caller_withholds_user_scope(
                        &caller_user_id,
                        caller_metaagent_id.as_deref(),
                    ),
                )
                .await,
                None,
            ),
            LocalDaemonRequest::AddWorkflowRegistryEntry(request) => (
                self.execute_workflow_registry_add_request(request, caller_metaagent_id.as_deref())
                    .await,
                None,
            ),
            LocalDaemonRequest::AddWorkflowRegistryEntryFromWorkflow(request) => (
                self.execute_workflow_registry_add_from_workflow_request(
                    request,
                    caller_metaagent_id.as_deref(),
                )
                .await,
                None,
            ),
            LocalDaemonRequest::DeleteWorkflowRegistryEntry(request) => (
                self.execute_workflow_registry_delete_request(request).await,
                None,
            ),
            LocalDaemonRequest::LoadWorkflowRegistryEntry(request) => {
                let withhold_user_scope = self.workflow_caller_withholds_user_scope(
                    &caller_user_id,
                    caller_metaagent_id.as_deref(),
                );
                self.execute_workflow_registry_load_request(
                    request,
                    &caller_user_id,
                    caller_metaagent_id.as_deref(),
                    withhold_user_scope,
                )
                .await
            }
            LocalDaemonRequest::RunWorkflowRegistryEntry(request) => {
                let withhold_user_scope = self.workflow_caller_withholds_user_scope(
                    &caller_user_id,
                    caller_metaagent_id.as_deref(),
                );
                self.execute_workflow_registry_run_request(
                    request,
                    &caller_user_id,
                    caller_metaagent_id.as_deref(),
                    withhold_user_scope,
                )
                .await
            }
            LocalDaemonRequest::CreateWorkflowCodeArtifact(request) => (
                self.execute_workflow_code_artifact_create_request(
                    request,
                    &caller_user_id,
                    caller_metaagent_id.as_deref(),
                )
                .await,
                None,
            ),
            LocalDaemonRequest::UpdateWorkflowCodeArtifact(request) => (
                self.execute_workflow_code_artifact_update_request(
                    request,
                    &caller_user_id,
                    caller_metaagent_id.as_deref(),
                )
                .await,
                None,
            ),
            LocalDaemonRequest::BindWorkflowCodeSource(request) => {
                let result = self
                    .execute_workflow_code_source_bind_request(request)
                    .await;
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::RebuildWorkflowCodeSource(request) => {
                let session_id = request.session_id.clone();
                let result = self
                    .execute_workflow_code_source_rebuild_request(request)
                    .await;
                if matches!(
                    result,
                    Ok(LocalDaemonResponse::WorkflowCodeSourceRebuilt { .. })
                ) {
                    self.spawn_workflow_prompt_dispatches(
                        owned.workflow_maybe_start_next_queued_prompt(&session_id),
                    );
                }
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::UpdateWorkflowCodeSourceFromWorkflow(request) => {
                let result = self
                    .execute_workflow_code_source_update_from_workflow_request(
                        request,
                        &caller_user_id,
                        caller_metaagent_id.as_deref(),
                    )
                    .await;
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::GetWorkflowCodeArtifact(request) => (
                self.execute_workflow_code_artifact_get_request(request)
                    .await,
                None,
            ),
            LocalDaemonRequest::ListWorkflowCodeArtifacts(request) => (
                self.execute_workflow_code_artifact_list_request(request)
                    .await,
                None,
            ),
            LocalDaemonRequest::DeleteWorkflowCodeArtifact(request) => (
                self.execute_workflow_code_artifact_delete_request(request)
                    .await,
                None,
            ),
            LocalDaemonRequest::ExportWorkflowCodeArtifact(request) => (
                self.execute_workflow_code_artifact_export_request(request)
                    .await,
                None,
            ),
            LocalDaemonRequest::ImportWorkflowCodeArtifact(request) => (
                self.execute_workflow_code_artifact_import_request(
                    request,
                    &caller_user_id,
                    caller_metaagent_id.as_deref(),
                )
                .await,
                None,
            ),
            LocalDaemonRequest::ExportWorkflowCodePackage(request) => (
                self.execute_workflow_code_package_export_request(request)
                    .await,
                None,
            ),
            LocalDaemonRequest::ImportWorkflowCodePackage(request) => (
                self.execute_workflow_code_package_import_request(
                    request,
                    &caller_user_id,
                    caller_metaagent_id.as_deref(),
                )
                .await,
                None,
            ),
            LocalDaemonRequest::ExportWorkflowCodeSource(request) => (
                self.execute_workflow_code_source_export_request(request)
                    .await,
                None,
            ),
            LocalDaemonRequest::ApplyWorkflowDesignOp(request) => {
                let origin_client_id = request.origin_client_id.clone();
                let op_id = request.op_id.clone();
                let session_id = request.session_id.clone();
                let op = request.op.clone();
                let wakes_queue = matches!(
                    op,
                    crate::local::WorkflowDesignOp::EndpointUpdate { .. }
                        | crate::local::WorkflowDesignOp::WorkflowUpdate { .. }
                        | crate::local::WorkflowDesignOp::WorkflowArchive {
                            archived: false,
                            ..
                        }
                );
                let event_store = owned.workflow_design_events.clone();
                let result = owned
                    .workflow_apply_design_op_with_origin(
                        request,
                        &caller_user_id,
                        caller_metaagent_id.as_deref(),
                        Some(for_a_guest),
                    )
                    .map(|session| {
                        let event =
                            event_store.append(session_id.clone(), origin_client_id, op_id, op);
                        LocalDaemonResponse::WorkflowDesignOpAccepted { session, event }
                    });
                if result.is_ok() && wakes_queue {
                    self.spawn_workflow_prompt_dispatches(
                        owned.workflow_maybe_start_next_queued_prompt(&session_id),
                    );
                }
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::AliasWorkflow(request) => {
                let result = owned.workflow_alias_workflow(request);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::SetWorkflowResponsible(request) => {
                self.execute_workflow_set_responsible_request(
                    request,
                    &caller_user_id,
                    caller_metaagent_id.as_deref(),
                )
                .await
            }
            LocalDaemonRequest::ClearWorkflowRunAttention(request) => {
                self.execute_workflow_clear_run_attention_request(request)
            }
            LocalDaemonRequest::ListWorkflows(request) => (
                owned.workflow_list_workflows(request, caller_metaagent_id.as_deref()),
                None,
            ),
            LocalDaemonRequest::ResolveWorkflow(request) => {
                (owned.workflow_resolve_workflow(request), None)
            }
            LocalDaemonRequest::CreateWorkflowPublication(request) => {
                let result = owned.workflow_create_publication(request, &caller_user_id);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::ListWorkflowPublications(request) => {
                (owned.workflow_list_publications(request), None)
            }
            LocalDaemonRequest::GetWorkflowPublication(request) => {
                (owned.workflow_get_publication(request), None)
            }
            LocalDaemonRequest::ExportWorkflowPublicationPackage(request) => {
                // Protocol 377: each owner export packages the owner's current
                // App plan, recorded as that release's plan once it succeeds,
                // with the release's inputs digest (378).
                #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
                let apps = match self
                    .workflow_publication_apps_for_export(
                        &request.session_id,
                        &request.publication_ref,
                        &caller_user_id,
                    )
                    .await
                {
                    Ok(apps) => apps,
                    Err(error) => return (Err(error), None),
                };
                #[cfg(not(any(
                    target_os = "macos",
                    all(target_os = "linux", target_env = "gnu")
                )))]
                let apps = None;
                let session_id = request.session_id.clone();
                let result = owned.workflow_export_publication_package(
                    request,
                    apps.as_ref().map_or(
                        super::workflow_publication_owned_state::ExportAppPlan::Latest,
                        super::workflow_publication_owned_state::ExportAppPlan::Plan,
                    ),
                );
                let recorded = match &result {
                    Ok(LocalDaemonResponse::WorkflowPublicationPackageExported {
                        publication,
                        package_digest,
                        package_files,
                        ..
                    }) => match owned.record_workflow_publication_release(
                        &session_id,
                        publication.id(),
                        package_digest,
                        package_files,
                        apps,
                    ) {
                        Ok(session) => Some(session),
                        Err(error) => return (Err(error), None),
                    },
                    _ => None,
                };
                (result, recorded)
            }
            LocalDaemonRequest::DisableWorkflowPublication(request) => {
                let result = owned.workflow_disable_publication(request, &caller_user_id);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::MaterializeWorkflowPublication(request) => {
                owned.invalidate_publication_preparation(&request, &caller_user_id);
                let result = owned.workflow_materialize_publication(*request, &caller_user_id);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                if let Some(session) = session.as_ref() {
                    owned.record_prepared_publication(session);
                }
                (result, session)
            }
            LocalDaemonRequest::ActivateWorkflowPublicationRuntime(request) => (
                owned.activate_workflow_publication_runtime(request, &caller_user_id),
                None,
            ),
            LocalDaemonRequest::CreateWorkflowEndpoint(request) => {
                let result = owned.workflow_create_endpoint(request, &caller_user_id);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::AliasWorkflowEndpoint(request) => {
                let result = owned.workflow_alias_endpoint(request, &caller_user_id);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::BindWorkflowEndpoint(request) => {
                let result = owned.workflow_bind_endpoint(request, &caller_user_id);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::AddWorkflowNode(request) => {
                let result = owned.workflow_add_node_with_origin(
                    request,
                    &caller_user_id,
                    caller_metaagent_id.as_deref(),
                    Some(for_a_guest),
                );
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::RemoveWorkflowNode(request) => {
                let result = owned.workflow_remove_node(request, &caller_user_id);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::UpdateWorkflowNodeInstructions(request) => {
                let result = owned.workflow_update_node_instructions_with_origin(
                    request,
                    &caller_user_id,
                    Some(for_a_guest),
                );
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::SetWorkflowNodeCanCompleteRun(request) => {
                let result = owned.workflow_set_node_can_complete_run(request, &caller_user_id);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::SetWorkflowNodeCanEmitIntermediateOutput(request) => {
                let result =
                    owned.workflow_set_node_can_emit_intermediate_output(request, &caller_user_id);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::SetWorkflowNodeWaitForAllInputs(request) => {
                let result = owned.workflow_set_node_wait_for_all_inputs(request, &caller_user_id);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::SetWorkflowNodeIntermediateOutputSchema(request) => {
                let result =
                    owned.workflow_set_node_intermediate_output_schema(request, &caller_user_id);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::SetWorkflowNodeMaxTurns(request) => {
                let result = owned.workflow_set_node_max_turns(request, &caller_user_id);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::AddWorkflowEdge(request) => {
                let result = owned.workflow_add_edge(request, &caller_user_id);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::RemoveWorkflowEdge(request) => {
                let result = owned.workflow_remove_edge(request, &caller_user_id);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::UpdateWorkflowCanvasLayout(request) => {
                let result = owned.workflow_update_canvas_layout(request);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::SetWorkflowFlushContext(request) => {
                let result = owned.workflow_set_flush_context(request);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::SetWorkflowRunOutputSchema(request) => {
                let result = owned.workflow_set_run_output_schema(request);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::ListWorkflowRuns(request) => (
                owned.workflow_list_runs(request, caller_metaagent_id.as_deref()),
                None,
            ),
            LocalDaemonRequest::GetWorkflowRun(request) => (owned.workflow_get_run(request), None),
            LocalDaemonRequest::CreateWorkflowWatchdog(request) => {
                let result = owned.workflow_create_watchdog_with_origin(request, Some(for_a_guest));
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::ListWorkflowWatchdogs(request) => {
                (owned.workflow_list_watchdogs(request), None)
            }
            LocalDaemonRequest::SetWorkflowWatchdogEnabled(request) => {
                let result = owned.workflow_set_watchdog_enabled(request);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::RemoveWorkflowWatchdog(request) => {
                let result = owned.workflow_remove_watchdog(request);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::CreateWorkflowSchedule(request) => {
                let result = owned.workflow_create_schedule_with_origin(request, Some(for_a_guest));
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::ListWorkflowSchedules(request) => {
                (owned.workflow_list_schedules(request), None)
            }
            LocalDaemonRequest::SetWorkflowScheduleEnabled(request) => {
                let result = owned.workflow_set_schedule_enabled(request);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::RemoveWorkflowSchedule(request) => {
                let result = owned.workflow_remove_schedule(request);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::ListWorkflowPromptQueues(request) => {
                (owned.workflow_list_prompt_queues(request), None)
            }
            LocalDaemonRequest::CreateWorkflowPromptQueue(request) => {
                let result = owned.workflow_create_prompt_queue(request);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::UpdateWorkflowPromptQueue(request) => {
                let session_id = request.session_id.clone();
                let result = owned.workflow_update_prompt_queue(request);
                // A queue that opens or rises may hold invocations that can start now.
                if result.is_ok() {
                    self.spawn_workflow_prompt_dispatches(
                        owned.workflow_maybe_start_next_queued_prompt(&session_id),
                    );
                }
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::RemoveWorkflowPromptQueue(request) => {
                let result = owned.workflow_remove_prompt_queue(request);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::ListQueuedWorkflowPrompts(request) => {
                (owned.workflow_list_queued_prompts(request), None)
            }
            LocalDaemonRequest::UpdateQueuedWorkflowPrompt(request) => {
                let session_id = request.session_id.clone();
                let result =
                    owned.workflow_update_queued_prompt_with_origin(request, Some(for_a_guest));
                // A raised invocation may now be the one that starts next.
                if result.is_ok() {
                    self.spawn_workflow_prompt_dispatches(
                        owned.workflow_maybe_start_next_queued_prompt(&session_id),
                    );
                }
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::RemoveQueuedWorkflowPrompt(request) => {
                let result = owned.workflow_remove_queued_prompt(request);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::ClearWorkflowPromptQueue(request) => {
                let result = owned.workflow_clear_prompt_queue(request);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            LocalDaemonRequest::WorkflowGate(request) => (
                self.workflow_gate_request(request, &caller_user_id).await,
                None,
            ),
            LocalDaemonRequest::InvokeWorkflowEndpoint(request) => {
                self.execute_workflow_invoke_endpoint_request_with_dedupe(
                    request,
                    &caller_user_id,
                    caller_metaagent_id.as_deref(),
                    None,
                    idempotency_key.as_deref(),
                )
                .await
            }
            LocalDaemonRequest::CancelWorkflowRun(request) => {
                self.execute_workflow_cancel_run_request_for_user(
                    request,
                    self.terminal_stop_user(&caller_user_id),
                )
                .await
            }
            LocalDaemonRequest::ControlRoomWorkflowRuns(request) => {
                self.execute_room_workflow_control_request(request, &caller_user_id)
                    .await
            }
            LocalDaemonRequest::PauseWorkflowRun(request) => {
                self.execute_workflow_pause_run_request(request).await
            }
            LocalDaemonRequest::ResumeWorkflowRun(request) => {
                self.execute_workflow_resume_run_request(request).await
            }
            LocalDaemonRequest::ValidateWorkflowHandoff(request) => {
                let result = owned.workflow_validate_handoff(request);
                (result, None)
            }
            LocalDaemonRequest::AckWorkflowTurn(request) => {
                let result = owned.workflow_ack_turn(request);
                let session = result.as_ref().ok().and_then(workflow_response_session);
                (result, session)
            }
            _ => (
                Err(DaemonError::LocalTransport {
                    operation: "execute workflow request",
                    message: "request is not handled by the workflow runtime".to_string(),
                }),
                None,
            ),
        };
        if outcome.0.is_ok() {
            // A source switched off, or a workflow or exit removed, leaves the triggers that
            // listen to it unavailable.
            if source_update || outcome.1.is_some() {
                if let Err(error) = self.sync_agent_notification_trigger_availability() {
                    return (Err(error), outcome.1);
                }
            }
            // The snapshot the command produced predates the sync; publish and return the
            // corrected one.
            if let Some(stale) = outcome.1.as_ref() {
                match self.owned.session_snapshot(stale.id()) {
                    Ok(current) => {
                        if let Some(embedded) = outcome
                            .0
                            .as_mut()
                            .ok()
                            .and_then(workflow_response_session_mut)
                        {
                            *embedded = current.clone();
                        }
                        outcome.1 = Some(current);
                    }
                    Err(error) => return (Err(error), outcome.1),
                }
            }
            if let Some(session) = outcome.1.as_ref() {
                if let Err(error) = self
                    .append_session_durable_event("session.updated", session, "workflow")
                    .await
                {
                    return (Err(error), outcome.1);
                }
            }
            // A workflow an agent created is that agent's to answer for, once the workflow is
            // saved: its "run finished" source belongs to a saved workflow.
            if let (Some(agent_id), Some((room_id, known))) =
                (caller_metaagent_id.as_deref(), known_workflows)
            {
                if self
                    .make_creator_responsible(&room_id, agent_id, &known)
                    .await
                {
                    match self.owned.session_snapshot(&room_id) {
                        Ok(current) => {
                            if let Err(error) = self
                                .append_session_durable_event(
                                    "session.updated",
                                    &current,
                                    "workflow",
                                )
                                .await
                            {
                                return (Err(error), outcome.1);
                            }
                            if let Ok(LocalDaemonResponse::WorkflowCreated { workflow, session }) =
                                outcome.0.as_mut()
                            {
                                if let Some(fresh) = current.workflow(workflow.id()) {
                                    *workflow = fresh.clone();
                                }
                                *session = current.clone();
                            }
                            outcome.1 = Some(current);
                        }
                        Err(error) => return (Err(error), outcome.1),
                    }
                }
            }
        }
        outcome
    }
}

/// The session a workflow response carries, for the shared and the mutable view alike.
macro_rules! workflow_response_session_of {
    ($response:expr) => {
        match $response {
            LocalDaemonResponse::WorkflowCreated { session, .. }
            | LocalDaemonResponse::AgentWorkflowCreated { session, .. }
            | LocalDaemonResponse::WorkflowCodeSourceBound { session, .. }
            | LocalDaemonResponse::WorkflowCodeSourceRebuilt { session, .. }
            | LocalDaemonResponse::WorkflowCodeSourceUpdated { session, .. }
            | LocalDaemonResponse::WorkflowCodeApplied { session, .. }
            | LocalDaemonResponse::WorkflowCodeRun { session, .. }
            | LocalDaemonResponse::WorkflowRegistryEntryLoaded { session, .. }
            | LocalDaemonResponse::WorkflowRegistryEntryRun { session, .. }
            | LocalDaemonResponse::WorkflowDesignOpAccepted { session, .. }
            | LocalDaemonResponse::WorkflowAliased { session, .. }
            | LocalDaemonResponse::WorkflowResponsibleSet { session, .. }
            | LocalDaemonResponse::WorkflowRunAttentionCleared { session, .. }
            | LocalDaemonResponse::WorkflowPublicationCreated { session, .. }
            | LocalDaemonResponse::WorkflowPublicationDisabled { session, .. }
            | LocalDaemonResponse::WorkflowPublicationMaterialized { session, .. }
            | LocalDaemonResponse::WorkflowEndpointCreated { session, .. }
            | LocalDaemonResponse::WorkflowEndpointAliased { session, .. }
            | LocalDaemonResponse::WorkflowEndpointBound { session, .. }
            | LocalDaemonResponse::WorkflowNodeAdded { session, .. }
            | LocalDaemonResponse::WorkflowNodeRemoved { session, .. }
            | LocalDaemonResponse::WorkflowNodeInstructionsUpdated { session, .. }
            | LocalDaemonResponse::WorkflowNodeCanCompleteRunUpdated { session, .. }
            | LocalDaemonResponse::WorkflowNodeCanEmitIntermediateOutputUpdated {
                session, ..
            }
            | LocalDaemonResponse::WorkflowNodeWaitForAllInputsUpdated { session, .. }
            | LocalDaemonResponse::WorkflowNodeIntermediateOutputSchemaUpdated {
                session, ..
            }
            | LocalDaemonResponse::WorkflowNodeMaxTurnsUpdated { session, .. }
            | LocalDaemonResponse::WorkflowEdgeAdded { session, .. }
            | LocalDaemonResponse::WorkflowEdgeRemoved { session, .. }
            | LocalDaemonResponse::WorkflowCanvasLayoutUpdated { session, .. }
            | LocalDaemonResponse::WorkflowRunInvoked { session, .. }
            | LocalDaemonResponse::WorkflowPromptEnqueued { session, .. }
            | LocalDaemonResponse::WorkflowRunCancelled { session, .. }
            | LocalDaemonResponse::WorkflowRunPaused { session, .. }
            | LocalDaemonResponse::WorkflowRunResumed { session, .. }
            | LocalDaemonResponse::WorkflowWatchdogCreated { session, .. }
            | LocalDaemonResponse::WorkflowWatchdogUpdated { session, .. }
            | LocalDaemonResponse::WorkflowWatchdogRemoved { session, .. }
            | LocalDaemonResponse::WorkflowScheduleCreated { session, .. }
            | LocalDaemonResponse::WorkflowScheduleUpdated { session, .. }
            | LocalDaemonResponse::WorkflowScheduleRemoved { session, .. }
            | LocalDaemonResponse::WorkflowFlushContextUpdated { session, .. }
            | LocalDaemonResponse::WorkflowRunOutputSchemaUpdated { session, .. }
            | LocalDaemonResponse::WorkflowPromptQueueCreated { session, .. }
            | LocalDaemonResponse::WorkflowPromptQueueUpdated { session, .. }
            | LocalDaemonResponse::WorkflowPromptQueueRemoved { session, .. }
            | LocalDaemonResponse::QueuedWorkflowPromptUpdated { session, .. }
            | LocalDaemonResponse::QueuedWorkflowPromptRemoved { session, .. }
            | LocalDaemonResponse::WorkflowPromptQueueCleared { session, .. }
            | LocalDaemonResponse::WorkflowTurnAcknowledged { session, .. } => Some(session),
            _ => None,
        }
    };
}

pub fn workflow_response_session(
    response: &LocalDaemonResponse,
) -> Option<crate::session::RuntimeSession> {
    workflow_response_session_of!(response).cloned()
}

fn workflow_response_session_mut(
    response: &mut LocalDaemonResponse,
) -> Option<&mut crate::session::RuntimeSession> {
    workflow_response_session_of!(response)
}
