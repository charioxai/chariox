use super::*;
use crate::session::WorkflowCanvasPoint;

impl SessionService {
    pub fn apply_workflow_design_op(
        &mut self,
        session_id: &str,
        op: crate::local::WorkflowDesignOp,
        owner_user_id: String,
    ) -> Result<WorkflowDefinition, DaemonError> {
        self.apply_workflow_design_op_with_authority(session_id, op, owner_user_id, None, None)
    }

    pub fn apply_workflow_design_op_with_authority(
        &mut self,
        session_id: &str,
        op: crate::local::WorkflowDesignOp,
        caller_user_id: String,
        node_owner_user_id: Option<String>,
        controlled_by_metaagent_id: Option<String>,
    ) -> Result<WorkflowDefinition, DaemonError> {
        self.apply_workflow_design_op_with_origin(
            session_id,
            op,
            caller_user_id,
            node_owner_user_id,
            controlled_by_metaagent_id,
            None,
        )
    }

    pub fn apply_workflow_design_op_with_origin(
        &mut self,
        session_id: &str,
        op: crate::local::WorkflowDesignOp,
        caller_user_id: String,
        node_owner_user_id: Option<String>,
        controlled_by_metaagent_id: Option<String>,
        for_a_guest: Option<bool>,
    ) -> Result<WorkflowDefinition, DaemonError> {
        match op {
            crate::local::WorkflowDesignOp::WorkflowCreate { workflow } => {
                let alias =
                    self.workflow_alias_for_create(session_id, workflow.alias, "workflow")?;
                if self
                    .store
                    .get(session_id)
                    .is_some_and(|session| session.workflow(&workflow.id).is_some())
                {
                    return Err(workflow_design_conflict(format!(
                        "workflow id `{}` already exists",
                        workflow.id
                    )));
                }
                let mut definition = WorkflowDefinition::new(workflow.id, alias);
                definition.set_controlled_by_metaagent_id(controlled_by_metaagent_id);
                if let Some(for_a_guest) = for_a_guest {
                    if workflow.prompt.is_some() {
                        definition.set_prompt_with_origin(workflow.prompt, for_a_guest);
                    }
                } else {
                    definition.set_prompt(workflow.prompt);
                }
                if let Some(value) = workflow.flush_agent_context_before_run {
                    definition.set_flush_agent_context_before_run(value);
                }
                if let Some(value) = workflow.max_concurrent {
                    definition.set_max_concurrent(value);
                }
                if workflow.run_output_schema_ref.is_some() {
                    definition.set_run_output_schema_ref(workflow.run_output_schema_ref);
                }
                let mut schema_ids = std::collections::BTreeSet::new();
                for mut schema in workflow.schemas {
                    validate_workflow_design_schema(&schema)?;
                    if !schema_ids.insert(schema.id().to_string()) {
                        return Err(workflow_design_schema_error(format!(
                            "schema id `{}` is duplicated",
                            schema.id()
                        )));
                    }
                    if let Some(for_a_guest) = for_a_guest {
                        schema.set_for_a_guest(Some(for_a_guest));
                    }
                    definition.add_schema(schema);
                }
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                Ok(session.create_workflow(definition))
            }
            crate::local::WorkflowDesignOp::WorkflowUpdate { workflow_id, patch } => {
                let workflow_id = self
                    .resolve_workflow_ref(session_id, &workflow_id)?
                    .id()
                    .to_string();
                let alias = match patch.alias {
                    Some(alias) => {
                        let alias = normalize_workflow_alias(alias)?;
                        if let Some(alias) = alias.as_deref() {
                            self.ensure_workflow_alias_available_for_update(
                                session_id,
                                &workflow_id,
                                alias,
                            )?;
                        }
                        Some(alias)
                    }
                    None => None,
                };
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                let workflow = session.workflow_mut(&workflow_id).ok_or_else(|| {
                    DaemonError::WorkflowNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                    }
                })?;
                let previous_revision = workflow.revision();
                if let Some(alias) = alias {
                    workflow.set_alias(alias);
                }
                if let Some(prompt) = patch.prompt {
                    if let Some(for_a_guest) = for_a_guest {
                        workflow.set_prompt_with_origin(prompt, for_a_guest);
                    } else {
                        workflow.set_prompt(prompt);
                    }
                }
                if let Some(value) = patch.flush_agent_context_before_run {
                    workflow.set_flush_agent_context_before_run(value);
                }
                if let Some(value) = patch.max_concurrent {
                    workflow.set_max_concurrent(value);
                }
                if let Some(value) = patch.run_output_schema_ref {
                    workflow.set_run_output_schema_ref(value);
                }
                let updated = workflow.clone();
                if updated.revision() != previous_revision {
                    session.retarget_matching_workflow_runtime_instances_revision(
                        &workflow_id,
                        previous_revision,
                        updated.revision(),
                    );
                }
                Ok(updated)
            }
            crate::local::WorkflowDesignOp::WorkflowArchive {
                workflow_id,
                archived,
            } => self.set_workflow_archived(session_id, &workflow_id, archived),
            crate::local::WorkflowDesignOp::WorkflowRemove { workflow_id } => {
                let workflow_id = self
                    .resolve_workflow_ref(session_id, &workflow_id)?
                    .id()
                    .to_string();
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                // Refuse before any mutation so a delete never leaves a run
                // behind without its workflow.
                if let Some(run) = session
                    .workflow_runs()
                    .iter()
                    .find(|run| run.workflow_id() == workflow_id && !run.status().is_terminal())
                {
                    return Err(DaemonError::LocalTransport {
                        operation: "workflow.delete",
                        message: format!(
                            "workflow `{workflow_id}` has run `{}` in flight; cancel it or wait for it to finish, then delete the workflow again",
                            run.id()
                        ),
                    });
                }
                let publication_ids = session
                    .workflow_publications()
                    .iter()
                    .filter(|publication| publication.workflow_id() == workflow_id)
                    .map(|publication| publication.id().to_string())
                    .collect::<Vec<_>>();
                for publication_id in &publication_ids {
                    if let Some(publication) = session.workflow_publication_mut(publication_id) {
                        publication.disable();
                    }
                }
                session
                    .remove_workflow(&workflow_id)
                    .ok_or_else(|| DaemonError::WorkflowNotFound {
                        session_id: session_id.to_string(),
                        workflow_id,
                    })
            }
            crate::local::WorkflowDesignOp::SchemaAdd {
                workflow_id,
                mut schema,
            } => {
                validate_workflow_design_schema(&schema)?;
                let workflow_id = self
                    .resolve_workflow_ref(session_id, &workflow_id)?
                    .id()
                    .to_string();
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                let workflow = session.workflow_mut(&workflow_id).ok_or_else(|| {
                    DaemonError::WorkflowNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                    }
                })?;
                if workflow.schema(schema.id()).is_some() {
                    return Err(workflow_design_schema_error(format!(
                        "schema id `{}` already exists",
                        schema.id()
                    )));
                }
                if let Some(for_a_guest) = for_a_guest {
                    schema.set_for_a_guest(Some(for_a_guest));
                }
                workflow.add_schema(schema);
                Ok(workflow.clone())
            }
            crate::local::WorkflowDesignOp::SchemaUpdate {
                workflow_id,
                schema_id,
                patch,
            } => {
                let workflow_id = self
                    .resolve_workflow_ref(session_id, &workflow_id)?
                    .id()
                    .to_string();
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                let workflow = session.workflow_mut(&workflow_id).ok_or_else(|| {
                    DaemonError::WorkflowNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                    }
                })?;
                let previous_schema = workflow.schema(&schema_id).cloned().ok_or_else(|| {
                    workflow_design_schema_error(format!("schema id `{schema_id}` was not found"))
                })?;
                let mut next_schema = previous_schema.clone();
                if let Some(alias) = patch.alias {
                    next_schema.set_alias(alias);
                }
                if let Some(description) = patch.description {
                    next_schema.set_description(description);
                }
                if let Some(schema) = patch.schema {
                    next_schema.set_schema(schema);
                }
                let changed = next_schema.alias() != previous_schema.alias()
                    || next_schema.description() != previous_schema.description()
                    || next_schema.schema() != previous_schema.schema();
                if let Some(for_a_guest) = for_a_guest {
                    if for_a_guest {
                        next_schema.set_for_a_guest(Some(true));
                    } else if changed {
                        next_schema.set_for_a_guest(Some(false));
                    }
                }
                validate_workflow_design_schema(&next_schema)?;
                let schema = workflow.schema_mut(&schema_id).ok_or_else(|| {
                    workflow_design_schema_error(format!("schema id `{schema_id}` was not found"))
                })?;
                *schema = next_schema;
                workflow.bump_revision();
                Ok(workflow.clone())
            }
            crate::local::WorkflowDesignOp::SchemaRemove {
                workflow_id,
                schema_id,
            } => {
                let workflow_id = self
                    .resolve_workflow_ref(session_id, &workflow_id)?
                    .id()
                    .to_string();
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                let workflow = session.workflow_mut(&workflow_id).ok_or_else(|| {
                    DaemonError::WorkflowNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                    }
                })?;
                let usages = workflow.schema_ref_usages(&schema_id);
                if !usages.is_empty() {
                    return Err(workflow_design_schema_error(format!(
                        "schema id `{schema_id}` is still referenced by {}",
                        usages.join(", ")
                    )));
                }
                workflow.remove_schema(&schema_id).ok_or_else(|| {
                    workflow_design_schema_error(format!("schema id `{schema_id}` was not found"))
                })?;
                Ok(workflow.clone())
            }
            crate::local::WorkflowDesignOp::NodeAdd {
                workflow_id,
                node,
                position,
            } => {
                let workflow_id = self
                    .resolve_workflow_ref(session_id, &workflow_id)?
                    .id()
                    .to_string();
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                let workflow = session.workflow_mut(&workflow_id).ok_or_else(|| {
                    DaemonError::WorkflowNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                    }
                })?;
                if workflow.node(&node.id).is_some() {
                    return Err(workflow_design_conflict(format!(
                        "node id `{}` already exists",
                        node.id
                    )));
                }
                if workflow
                    .nodes()
                    .iter()
                    .any(|candidate| candidate.agent_id() == node.agent_id)
                {
                    return Err(DaemonError::WorkflowNodeConflict {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                        agent_id: node.agent_id,
                    });
                }
                let mut definition =
                    WorkflowNodeDefinition::new(node.id.clone(), node.agent_id.clone());
                definition.set_owner_user_id(
                    node_owner_user_id.unwrap_or_else(|| caller_user_id.clone()),
                );
                definition.set_created_by_user_id(caller_user_id);
                if let Some(label) = node.label {
                    definition.set_public_label(label);
                }
                if node.instructions.is_some() {
                    if let Some(for_a_guest) = for_a_guest {
                        definition.set_instructions_with_origin(node.instructions, for_a_guest);
                        if definition.instructions_for_a_guest().is_none() {
                            definition.set_instructions_for_a_guest(Some(for_a_guest));
                        }
                    } else {
                        definition.set_instructions(node.instructions);
                    }
                } else if let Some(for_a_guest) = for_a_guest {
                    definition.set_instructions_for_a_guest(Some(for_a_guest));
                }
                if let Some(value) = node.can_complete_workflow_run {
                    definition.set_can_complete_workflow_run(value);
                }
                if let Some(value) = node.can_emit_intermediate_run_output {
                    definition.set_can_emit_intermediate_run_output(value);
                }
                if let Some(value) = node.wait_for_all_inputs {
                    definition.set_wait_for_all_inputs(value);
                }
                if node.intermediate_output_schema_ref.is_some() {
                    definition
                        .set_intermediate_output_schema_ref(node.intermediate_output_schema_ref);
                }
                if node.max_turns.is_some() {
                    definition.set_max_turns(node.max_turns);
                }
                workflow.add_node(definition);
                if let Some(point) = position {
                    workflow.set_node_position(
                        node.id,
                        WorkflowCanvasPoint {
                            x: point.x,
                            y: point.y,
                        },
                    );
                }
                Ok(workflow.clone())
            }
            crate::local::WorkflowDesignOp::NodeUpdate {
                workflow_id,
                node_id,
                patch,
            } => {
                let workflow_id = self
                    .resolve_workflow_ref(session_id, &workflow_id)?
                    .id()
                    .to_string();
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                let workflow = session.workflow_mut(&workflow_id).ok_or_else(|| {
                    DaemonError::WorkflowNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                    }
                })?;
                let mut clear_exit_position = false;
                {
                    let node = workflow.node_mut(&node_id).ok_or_else(|| {
                        DaemonError::WorkflowNodeNotFound {
                            session_id: session_id.to_string(),
                            workflow_id: workflow_id.clone(),
                            node_id: node_id.clone(),
                        }
                    })?;
                    if let Some(label) = patch.label {
                        node.set_public_label(label);
                    }
                    if let Some(value) = patch.instructions {
                        if let Some(for_a_guest) = for_a_guest {
                            node.set_instructions_with_origin(value, for_a_guest);
                        } else {
                            node.set_instructions(value);
                        }
                    }
                    if let Some(value) = patch.can_complete_workflow_run {
                        node.set_can_complete_workflow_run(value);
                        clear_exit_position |= !value;
                    }
                    if let Some(value) = patch.can_emit_intermediate_run_output {
                        node.set_can_emit_intermediate_run_output(value);
                    }
                    if let Some(value) = patch.wait_for_all_inputs {
                        node.set_wait_for_all_inputs(value);
                    }
                    if let Some(value) = patch.intermediate_output_schema_ref {
                        node.set_intermediate_output_schema_ref(value);
                    }
                    if let Some(value) = patch.max_turns {
                        node.set_max_turns(value);
                    }
                }
                if clear_exit_position {
                    workflow.clear_exit_position(&node_id);
                }
                workflow.bump_revision();
                Ok(workflow.clone())
            }
            crate::local::WorkflowDesignOp::NodeMove {
                workflow_id,
                node_id,
                position,
            } => {
                let workflow_id = self
                    .resolve_workflow_ref(session_id, &workflow_id)?
                    .id()
                    .to_string();
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                let workflow = session.workflow_mut(&workflow_id).ok_or_else(|| {
                    DaemonError::WorkflowNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                    }
                })?;
                if workflow.node(&node_id).is_none() {
                    return Err(DaemonError::WorkflowNodeNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                        node_id,
                    });
                }
                workflow.set_node_position(
                    node_id,
                    WorkflowCanvasPoint {
                        x: position.x,
                        y: position.y,
                    },
                );
                Ok(workflow.clone())
            }
            crate::local::WorkflowDesignOp::NodeRemove {
                workflow_id,
                node_id,
            } => {
                let workflow_id = self
                    .resolve_workflow_ref(session_id, &workflow_id)?
                    .id()
                    .to_string();
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                let workflow = session.workflow_mut(&workflow_id).ok_or_else(|| {
                    DaemonError::WorkflowNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                    }
                })?;
                workflow.remove_node(&node_id).ok_or_else(|| {
                    DaemonError::WorkflowNodeNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                        node_id,
                    }
                })?;
                Ok(workflow.clone())
            }
            crate::local::WorkflowDesignOp::EdgeAdd { workflow_id, edge } => {
                let workflow_id = self
                    .resolve_workflow_ref(session_id, &workflow_id)?
                    .id()
                    .to_string();
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                let workflow = session.workflow_mut(&workflow_id).ok_or_else(|| {
                    DaemonError::WorkflowNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                    }
                })?;
                if workflow.edge(&edge.id).is_some() {
                    return Err(workflow_design_conflict(format!(
                        "edge id `{}` already exists",
                        edge.id
                    )));
                }
                validate_workflow_design_edge(session_id, &workflow_id, workflow, &edge)?;
                let mut definition = WorkflowEdgeDefinition::new_with_sides(
                    edge.id,
                    edge.from_node_id,
                    edge.to_node_id,
                    edge.source_side,
                    edge.target_side,
                    edge.handoff_schema_ref,
                    edge.validation_policy,
                );
                definition.set_created_by_user_id(caller_user_id);
                workflow.add_edge(definition);
                Ok(workflow.clone())
            }
            crate::local::WorkflowDesignOp::EdgeUpdate {
                workflow_id,
                edge_id,
                patch,
            } => {
                let workflow_id = self
                    .resolve_workflow_ref(session_id, &workflow_id)?
                    .id()
                    .to_string();
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                let workflow = session.workflow_mut(&workflow_id).ok_or_else(|| {
                    DaemonError::WorkflowNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                    }
                })?;
                let edge = workflow.edge_mut(&edge_id).ok_or_else(|| {
                    DaemonError::WorkflowEdgeNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                        edge_id: edge_id.clone(),
                    }
                })?;
                if let Some(value) = patch.handoff_schema_ref {
                    edge.set_handoff_schema_ref(value);
                }
                if let Some(value) = patch.validation_policy {
                    edge.set_validation_policy(value);
                }
                workflow.bump_revision();
                Ok(workflow.clone())
            }
            crate::local::WorkflowDesignOp::EdgeRemove {
                workflow_id,
                edge_id,
            } => {
                let workflow_id = self
                    .resolve_workflow_ref(session_id, &workflow_id)?
                    .id()
                    .to_string();
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                let workflow = session.workflow_mut(&workflow_id).ok_or_else(|| {
                    DaemonError::WorkflowNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                    }
                })?;
                workflow.remove_edge(&edge_id).ok_or_else(|| {
                    DaemonError::WorkflowEdgeNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                        edge_id,
                    }
                })?;
                Ok(workflow.clone())
            }
            crate::local::WorkflowDesignOp::EndpointAdd {
                workflow_id,
                endpoint,
                position,
            } => {
                let workflow_id = self
                    .resolve_workflow_ref(session_id, &workflow_id)?
                    .id()
                    .to_string();
                let alias = normalize_workflow_endpoint_alias(endpoint.alias)?;
                if let Some(alias) = alias.as_deref() {
                    self.ensure_workflow_endpoint_alias_available(session_id, &workflow_id, alias)?;
                }
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                let workflow = session.workflow_mut(&workflow_id).ok_or_else(|| {
                    DaemonError::WorkflowNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                    }
                })?;
                if workflow.endpoint(&endpoint.id).is_some() {
                    return Err(workflow_design_conflict(format!(
                        "endpoint id `{}` already exists",
                        endpoint.id
                    )));
                }
                ensure_workflow_design_node_exists(
                    session_id,
                    &workflow_id,
                    workflow,
                    &endpoint.entry_node_id,
                    "entry node does not exist",
                )?;
                let mut definition = WorkflowEndpointDefinition::new(
                    endpoint.id.clone(),
                    alias,
                    endpoint.entry_node_id,
                );
                let max_instances = endpoint
                    .max_instances
                    .unwrap_or(crate::session::DEFAULT_WORKFLOW_ENDPOINT_MAX_INSTANCES);
                if !(1..=crate::session::MAX_WORKFLOW_ENDPOINT_INSTANCES).contains(&max_instances) {
                    return Err(workflow_design_conflict(format!(
                        "endpoint max_instances must be between 1 and {}",
                        crate::session::MAX_WORKFLOW_ENDPOINT_INSTANCES
                    )));
                }
                definition.set_max_instances(max_instances);
                definition.set_owner_user_id(caller_user_id);
                workflow.add_endpoint(definition);
                if let Some(point) = position {
                    workflow.set_endpoint_position(
                        endpoint.id,
                        WorkflowCanvasPoint {
                            x: point.x,
                            y: point.y,
                        },
                    );
                }
                Ok(workflow.clone())
            }
            crate::local::WorkflowDesignOp::EndpointUpdate {
                workflow_id,
                endpoint_id,
                patch,
            } => {
                let preserves_runtime_instances = patch.entry_node_id.is_none();
                if patch.max_instances.is_some_and(|max_instances| {
                    !(1..=crate::session::MAX_WORKFLOW_ENDPOINT_INSTANCES).contains(&max_instances)
                }) {
                    return Err(workflow_design_conflict(format!(
                        "endpoint max_instances must be between 1 and {}",
                        crate::session::MAX_WORKFLOW_ENDPOINT_INSTANCES
                    )));
                }
                let workflow_id = self
                    .resolve_workflow_ref(session_id, &workflow_id)?
                    .id()
                    .to_string();
                let alias = match patch.alias {
                    Some(alias) => {
                        let alias = normalize_workflow_endpoint_alias(alias)?;
                        if let Some(alias) = alias.as_deref() {
                            self.ensure_workflow_endpoint_alias_available_for_update(
                                session_id,
                                &workflow_id,
                                &endpoint_id,
                                alias,
                            )?;
                        }
                        Some(alias)
                    }
                    None => None,
                };
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                let workflow = session.workflow_mut(&workflow_id).ok_or_else(|| {
                    DaemonError::WorkflowNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                    }
                })?;
                if let Some(entry_node_id) = patch.entry_node_id.as_deref() {
                    ensure_workflow_design_node_exists(
                        session_id,
                        &workflow_id,
                        workflow,
                        entry_node_id,
                        "entry node does not exist",
                    )?;
                }
                let endpoint = workflow.endpoint_mut(&endpoint_id).ok_or_else(|| {
                    DaemonError::WorkflowEndpointNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                        endpoint_id: endpoint_id.clone(),
                    }
                })?;
                if let Some(alias) = alias {
                    endpoint.set_alias(alias);
                }
                if let Some(entry_node_id) = patch.entry_node_id {
                    endpoint.set_entry_node_id(entry_node_id);
                }
                if let Some(max_instances) = patch.max_instances {
                    endpoint.set_max_instances(max_instances);
                }
                workflow.bump_revision();
                let workflow = workflow.clone();
                if preserves_runtime_instances {
                    session.retarget_workflow_runtime_instances_revision(
                        &workflow_id,
                        workflow.revision(),
                    );
                }
                Ok(workflow)
            }
            crate::local::WorkflowDesignOp::EndpointMove {
                workflow_id,
                endpoint_id,
                position,
            } => {
                let workflow_id = self
                    .resolve_workflow_ref(session_id, &workflow_id)?
                    .id()
                    .to_string();
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                let workflow = session.workflow_mut(&workflow_id).ok_or_else(|| {
                    DaemonError::WorkflowNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                    }
                })?;
                if workflow.endpoint(&endpoint_id).is_none() {
                    return Err(DaemonError::WorkflowEndpointNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                        endpoint_id,
                    });
                }
                workflow.set_endpoint_position(
                    endpoint_id,
                    WorkflowCanvasPoint {
                        x: position.x,
                        y: position.y,
                    },
                );
                Ok(workflow.clone())
            }
            crate::local::WorkflowDesignOp::EndpointRemove {
                workflow_id,
                endpoint_id,
            } => {
                let workflow_id = self
                    .resolve_workflow_ref(session_id, &workflow_id)?
                    .id()
                    .to_string();
                let session =
                    self.store
                        .get_mut(session_id)
                        .ok_or_else(|| DaemonError::SessionNotFound {
                            session_id: session_id.to_string(),
                        })?;
                let workflow = session.workflow_mut(&workflow_id).ok_or_else(|| {
                    DaemonError::WorkflowNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                    }
                })?;
                workflow.remove_endpoint(&endpoint_id).ok_or_else(|| {
                    DaemonError::WorkflowEndpointNotFound {
                        session_id: session_id.to_string(),
                        workflow_id: workflow_id.clone(),
                        endpoint_id,
                    }
                })?;
                Ok(workflow.clone())
            }
        }
    }
}

fn validate_workflow_design_schema(schema: &WorkflowSchemaDefinition) -> Result<(), DaemonError> {
    if schema.id().trim().is_empty() {
        return Err(workflow_design_schema_error(
            "schema id must not be blank".to_string(),
        ));
    }
    jsonschema::JSONSchema::options()
        .with_draft(jsonschema::Draft::Draft7)
        .compile(schema.schema())
        .map_err(|error| {
            workflow_design_schema_error(format!(
                "schema id `{}` failed to compile: {error}",
                schema.id()
            ))
        })?;
    Ok(())
}

fn workflow_design_schema_error(message: String) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "apply_workflow_design_op",
        message,
    }
}

fn workflow_design_conflict(message: String) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "apply_workflow_design_op",
        message,
    }
}

fn ensure_workflow_design_node_exists(
    session_id: &str,
    workflow_id: &str,
    workflow: &WorkflowDefinition,
    node_id: &str,
    message: &'static str,
) -> Result<(), DaemonError> {
    if workflow.node(node_id).is_some() {
        Ok(())
    } else {
        Err(DaemonError::InvalidWorkflowGraphReference {
            session_id: session_id.to_string(),
            workflow_id: workflow_id.to_string(),
            reference: node_id.to_string(),
            message,
        })
    }
}

fn validate_workflow_design_edge(
    session_id: &str,
    workflow_id: &str,
    workflow: &WorkflowDefinition,
    edge: &crate::local::WorkflowDesignEdge,
) -> Result<(), DaemonError> {
    ensure_workflow_design_node_exists(
        session_id,
        workflow_id,
        workflow,
        &edge.from_node_id,
        "source node does not exist",
    )?;
    ensure_workflow_design_node_exists(
        session_id,
        workflow_id,
        workflow,
        &edge.to_node_id,
        "target node does not exist",
    )?;
    if edge.from_node_id == edge.to_node_id {
        return Err(DaemonError::InvalidWorkflowGraphReference {
            session_id: session_id.to_string(),
            workflow_id: workflow_id.to_string(),
            reference: edge.from_node_id.clone(),
            message: "source and target nodes must be different",
        });
    }
    if workflow.has_edge(&edge.from_node_id, &edge.to_node_id) {
        return Err(DaemonError::WorkflowEdgeConflict {
            session_id: session_id.to_string(),
            workflow_id: workflow_id.to_string(),
            from_node_id: edge.from_node_id.clone(),
            to_node_id: edge.to_node_id.clone(),
        });
    }
    Ok(())
}
