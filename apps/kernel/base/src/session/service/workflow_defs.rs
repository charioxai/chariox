use super::*;
use crate::session::{WorkflowCanvasLayout, WorkflowCanvasLayoutPatch, WorkflowEdgeEndpointSide};

mod design_ops;

impl SessionService {
    pub fn bind_workflow_code_source(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        expected_workflow_revision: Option<u64>,
        source: crate::session::WorkflowCodeSourceDescriptor,
        bindings: crate::workflow_code::WorkflowCodeApplyReport,
    ) -> Result<WorkflowDefinition, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        if let Some(expected) = expected_workflow_revision {
            if workflow.revision() != expected {
                return Err(DaemonError::LocalTransport {
                    operation: "workflow_code.bind",
                    message: format!(
                        "workflow revision conflict: expected {expected}, current {}",
                        workflow.revision()
                    ),
                });
            }
        }
        let previous_revision = workflow.revision();
        workflow.bind_code_source(
            source.artifact_name,
            source.language,
            source.source_sha256,
            source.origin,
            bindings,
        );
        let updated = workflow.clone();
        session.retarget_matching_workflow_runtime_instances_revision(
            &workflow_id,
            previous_revision,
            updated.revision(),
        );
        Ok(updated)
    }

    pub fn add_workflow_node(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        agent_id: &str,
    ) -> Result<WorkflowNodeDefinition, DaemonError> {
        self.add_workflow_node_owned(
            session_id,
            workflow_ref,
            agent_id,
            DEFAULT_LOCAL_USER_ID.to_string(),
            DEFAULT_LOCAL_USER_ID.to_string(),
            agent_id.to_string(),
        )
    }

    pub fn add_workflow_node_owned(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        agent_id: &str,
        owner_user_id: String,
        created_by_user_id: String,
        public_label: String,
    ) -> Result<WorkflowNodeDefinition, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let next_node_id = self.next_workflow_node_id();
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        if workflow
            .nodes()
            .iter()
            .any(|node| node.agent_id() == agent_id)
        {
            return Err(DaemonError::WorkflowNodeConflict {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                agent_id: agent_id.to_string(),
            });
        }
        let mut node = WorkflowNodeDefinition::new(next_node_id, agent_id.to_string());
        node.set_owner_user_id(owner_user_id);
        node.set_created_by_user_id(created_by_user_id);
        node.set_public_label(public_label);
        Ok(workflow.add_node(node))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_workflow_node_owned_with_origin(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        agent_id: &str,
        owner_user_id: String,
        created_by_user_id: String,
        public_label: String,
        for_a_guest: bool,
    ) -> Result<WorkflowNodeDefinition, DaemonError> {
        let added = self.add_workflow_node_owned(
            session_id,
            workflow_ref,
            agent_id,
            owner_user_id,
            created_by_user_id,
            public_label,
        )?;
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        if let Some(node) = self
            .store
            .get_mut(session_id)
            .and_then(|session| session.workflow_mut(&workflow_id))
            .and_then(|workflow| workflow.node_mut(added.id()))
        {
            node.set_instructions_for_a_guest(Some(for_a_guest));
            return Ok(node.clone());
        }
        Ok(added)
    }

    pub fn update_workflow_node_instructions(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        node_id: &str,
        instructions: Option<String>,
    ) -> Result<WorkflowNodeDefinition, DaemonError> {
        self.update_workflow_node_instructions_inner(
            session_id,
            workflow_ref,
            node_id,
            instructions,
            None,
        )
    }

    pub fn update_workflow_node_instructions_with_origin(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        node_id: &str,
        instructions: Option<String>,
        for_a_guest: bool,
    ) -> Result<WorkflowNodeDefinition, DaemonError> {
        self.update_workflow_node_instructions_inner(
            session_id,
            workflow_ref,
            node_id,
            instructions,
            Some(for_a_guest),
        )
    }

    fn update_workflow_node_instructions_inner(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        node_id: &str,
        instructions: Option<String>,
        for_a_guest: Option<bool>,
    ) -> Result<WorkflowNodeDefinition, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        let node = workflow
            .node_mut(node_id)
            .ok_or_else(|| DaemonError::WorkflowNodeNotFound {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                node_id: node_id.to_string(),
            })?;
        if let Some(for_a_guest) = for_a_guest {
            node.set_instructions_with_origin(instructions, for_a_guest);
        } else {
            node.set_instructions(instructions);
        }
        let node = node.clone();
        workflow.bump_revision();
        Ok(node)
    }

    pub fn set_workflow_node_can_complete_run(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        node_id: &str,
        value: bool,
    ) -> Result<WorkflowNodeDefinition, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        let node = workflow
            .node_mut(node_id)
            .ok_or_else(|| DaemonError::WorkflowNodeNotFound {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                node_id: node_id.to_string(),
            })?;
        node.set_can_complete_workflow_run(value);
        let node = node.clone();
        if !value {
            workflow.clear_exit_position(node_id);
        }
        workflow.bump_revision();
        Ok(node)
    }

    pub fn set_workflow_node_can_emit_intermediate_output(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        node_id: &str,
        value: bool,
    ) -> Result<WorkflowNodeDefinition, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        let node = workflow
            .node_mut(node_id)
            .ok_or_else(|| DaemonError::WorkflowNodeNotFound {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                node_id: node_id.to_string(),
            })?;
        node.set_can_emit_intermediate_run_output(value);
        let node = node.clone();
        workflow.bump_revision();
        Ok(node)
    }

    pub fn set_workflow_node_wait_for_all_inputs(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        node_id: &str,
        value: bool,
    ) -> Result<WorkflowNodeDefinition, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        let node = workflow
            .node_mut(node_id)
            .ok_or_else(|| DaemonError::WorkflowNodeNotFound {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                node_id: node_id.to_string(),
            })?;
        node.set_wait_for_all_inputs(value);
        let node = node.clone();
        workflow.bump_revision();
        Ok(node)
    }

    pub fn set_workflow_node_intermediate_output_schema_ref(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        node_id: &str,
        value: Option<String>,
    ) -> Result<WorkflowNodeDefinition, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        let node = workflow
            .node_mut(node_id)
            .ok_or_else(|| DaemonError::WorkflowNodeNotFound {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                node_id: node_id.to_string(),
            })?;
        node.set_intermediate_output_schema_ref(value);
        let node = node.clone();
        workflow.bump_revision();
        Ok(node)
    }

    pub fn set_workflow_node_max_turns(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        node_id: &str,
        value: Option<u32>,
    ) -> Result<WorkflowNodeDefinition, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        let node = workflow
            .node_mut(node_id)
            .ok_or_else(|| DaemonError::WorkflowNodeNotFound {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                node_id: node_id.to_string(),
            })?;
        node.set_max_turns(value);
        let node = node.clone();
        workflow.bump_revision();
        Ok(node)
    }

    pub fn remove_workflow_node(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        node_id: &str,
    ) -> Result<WorkflowNodeDefinition, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        workflow
            .remove_node(node_id)
            .ok_or_else(|| DaemonError::WorkflowNodeNotFound {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                node_id: node_id.to_string(),
            })
    }

    pub fn add_workflow_edge(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        from_node_id: &str,
        to_node_id: &str,
        handoff_schema_ref: Option<String>,
        validation_policy: Option<WorkflowHandoffValidationPolicy>,
    ) -> Result<WorkflowEdgeDefinition, DaemonError> {
        self.add_workflow_edge_owned_with_sides(
            session_id,
            workflow_ref,
            from_node_id,
            to_node_id,
            DEFAULT_LOCAL_USER_ID.to_string(),
            None,
            None,
            handoff_schema_ref,
            validation_policy,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing add_workflow_edge_owned operation signature and explicit context arguments"
    )]
    pub fn add_workflow_edge_owned(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        from_node_id: &str,
        to_node_id: &str,
        created_by_user_id: String,
        handoff_schema_ref: Option<String>,
        validation_policy: Option<WorkflowHandoffValidationPolicy>,
    ) -> Result<WorkflowEdgeDefinition, DaemonError> {
        self.add_workflow_edge_owned_with_sides(
            session_id,
            workflow_ref,
            from_node_id,
            to_node_id,
            created_by_user_id,
            None,
            None,
            handoff_schema_ref,
            validation_policy,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing add_workflow_edge_owned_with_sides operation signature and explicit context arguments"
    )]
    pub fn add_workflow_edge_owned_with_sides(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        from_node_id: &str,
        to_node_id: &str,
        created_by_user_id: String,
        source_side: Option<WorkflowEdgeEndpointSide>,
        target_side: Option<WorkflowEdgeEndpointSide>,
        handoff_schema_ref: Option<String>,
        validation_policy: Option<WorkflowHandoffValidationPolicy>,
    ) -> Result<WorkflowEdgeDefinition, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let mut edge = WorkflowEdgeDefinition::new_with_sides(
            self.next_workflow_edge_id(),
            from_node_id.to_string(),
            to_node_id.to_string(),
            source_side,
            target_side,
            handoff_schema_ref,
            validation_policy,
        );
        edge.set_created_by_user_id(created_by_user_id);
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        if workflow.node(from_node_id).is_none() {
            return Err(DaemonError::InvalidWorkflowGraphReference {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                reference: from_node_id.to_string(),
                message: "source node does not exist",
            });
        }
        if workflow.node(to_node_id).is_none() {
            return Err(DaemonError::InvalidWorkflowGraphReference {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                reference: to_node_id.to_string(),
                message: "target node does not exist",
            });
        }
        if from_node_id == to_node_id {
            return Err(DaemonError::InvalidWorkflowGraphReference {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                reference: from_node_id.to_string(),
                message: "source and target nodes must be different",
            });
        }
        if workflow.has_edge(from_node_id, to_node_id) {
            return Err(DaemonError::WorkflowEdgeConflict {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                from_node_id: from_node_id.to_string(),
                to_node_id: to_node_id.to_string(),
            });
        }
        Ok(workflow.add_edge(edge))
    }

    pub fn remove_workflow_edge(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        edge_id: &str,
    ) -> Result<WorkflowEdgeDefinition, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        workflow
            .remove_edge(edge_id)
            .ok_or_else(|| DaemonError::WorkflowEdgeNotFound {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                edge_id: edge_id.to_string(),
            })
    }

    pub fn update_workflow_canvas_layout(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        patches: Vec<WorkflowCanvasLayoutPatch>,
    ) -> Result<WorkflowCanvasLayout, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        Ok(workflow.update_canvas_layout(patches))
    }

    pub fn create_workflow_endpoint(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        entry_node_id: &str,
        alias: Option<String>,
    ) -> Result<WorkflowEndpointDefinition, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let alias = normalize_workflow_endpoint_alias(alias)?;
        if let Some(alias) = alias.as_deref() {
            self.ensure_workflow_endpoint_alias_available(session_id, &workflow_id, alias)?;
        }
        let endpoint = WorkflowEndpointDefinition::new(
            self.next_workflow_endpoint_id(),
            alias,
            entry_node_id.to_string(),
        );
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        if workflow.node(entry_node_id).is_none() {
            return Err(DaemonError::InvalidWorkflowGraphReference {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                reference: entry_node_id.to_string(),
                message: "entry node does not exist",
            });
        }
        Ok(workflow.add_endpoint(endpoint))
    }

    pub fn set_workflow_endpoint_owner(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        endpoint_ref: &str,
        owner_user_id: String,
    ) -> Result<WorkflowEndpointDefinition, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let endpoint_id = self
            .resolve_workflow_endpoint_ref(session_id, workflow_ref, endpoint_ref)?
            .id()
            .to_string();
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        let endpoint = workflow.endpoint_mut(&endpoint_id).ok_or_else(|| {
            DaemonError::WorkflowEndpointNotFound {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                endpoint_id: endpoint_id.clone(),
            }
        })?;
        endpoint.set_owner_user_id(owner_user_id);
        let endpoint = endpoint.clone();
        workflow.bump_revision();
        let workflow_revision = workflow.revision();
        session.retarget_workflow_runtime_instances_revision(&workflow_id, workflow_revision);
        Ok(endpoint)
    }

    pub fn set_workflow_endpoint_max_instances(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        endpoint_ref: &str,
        max_instances: u16,
    ) -> Result<WorkflowEndpointDefinition, DaemonError> {
        if !(1..=crate::session::MAX_WORKFLOW_ENDPOINT_INSTANCES).contains(&max_instances) {
            return Err(DaemonError::LocalTransport {
                operation: "set_workflow_endpoint_max_instances",
                message: format!(
                    "endpoint max_instances must be between 1 and {}",
                    crate::session::MAX_WORKFLOW_ENDPOINT_INSTANCES
                ),
            });
        }
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let endpoint_id = self
            .resolve_workflow_endpoint_ref(session_id, workflow_ref, endpoint_ref)?
            .id()
            .to_string();
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        let endpoint = workflow.endpoint_mut(&endpoint_id).ok_or_else(|| {
            DaemonError::WorkflowEndpointNotFound {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                endpoint_id: endpoint_id.clone(),
            }
        })?;
        endpoint.set_max_instances(max_instances);
        let endpoint = endpoint.clone();
        workflow.bump_revision();
        let workflow_revision = workflow.revision();
        session.retarget_workflow_runtime_instances_revision(&workflow_id, workflow_revision);
        Ok(endpoint)
    }

    pub fn assign_workflow_endpoint_alias(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        endpoint_ref: &str,
        alias: String,
    ) -> Result<WorkflowEndpointDefinition, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let endpoint_id = self
            .resolve_workflow_endpoint_ref(session_id, workflow_ref, endpoint_ref)?
            .id()
            .to_string();
        let alias = normalize_workflow_endpoint_alias(Some(alias))?.ok_or_else(|| {
            DaemonError::InvalidWorkflowEndpointAlias {
                alias: String::new(),
                message: "alias cannot be empty",
            }
        })?;
        self.ensure_workflow_endpoint_alias_available_for_update(
            session_id,
            &workflow_id,
            &endpoint_id,
            &alias,
        )?;
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        let endpoint = workflow.endpoint_mut(&endpoint_id).ok_or_else(|| {
            DaemonError::WorkflowEndpointNotFound {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                endpoint_id: endpoint_id.clone(),
            }
        })?;
        endpoint.set_alias(Some(alias));
        let endpoint = endpoint.clone();
        workflow.bump_revision();
        Ok(endpoint)
    }

    pub fn bind_workflow_endpoint(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        endpoint_ref: &str,
        entry_node_id: &str,
    ) -> Result<WorkflowEndpointDefinition, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let endpoint_id = self
            .resolve_workflow_endpoint_ref(session_id, workflow_ref, endpoint_ref)?
            .id()
            .to_string();
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let workflow =
            session
                .workflow_mut(&workflow_id)
                .ok_or_else(|| DaemonError::WorkflowNotFound {
                    session_id: session_id.to_string(),
                    workflow_id: workflow_id.clone(),
                })?;
        if workflow.node(entry_node_id).is_none() {
            return Err(DaemonError::InvalidWorkflowGraphReference {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                reference: entry_node_id.to_string(),
                message: "entry node does not exist",
            });
        }
        let endpoint = workflow.endpoint_mut(&endpoint_id).ok_or_else(|| {
            DaemonError::WorkflowEndpointNotFound {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                endpoint_id: endpoint_id.clone(),
            }
        })?;
        endpoint.set_entry_node_id(entry_node_id.to_string());
        let endpoint = endpoint.clone();
        workflow.bump_revision();
        Ok(endpoint)
    }
}
