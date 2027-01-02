use serde::{Deserialize, Serialize};

use super::types::DEFAULT_LOCAL_USER_ID;

fn default_workflow_owner_user_id() -> String {
    DEFAULT_LOCAL_USER_ID.to_string()
}

fn default_workflow_node_public_label() -> String {
    "agent".to_string()
}

fn default_workflow_node_can_complete_workflow_run() -> bool {
    false
}

fn default_workflow_node_can_emit_intermediate_run_output() -> bool {
    false
}

fn default_workflow_node_wait_for_all_inputs() -> bool {
    false
}

pub const DEFAULT_WORKFLOW_ENDPOINT_MAX_INSTANCES: u16 = 1;
pub const MAX_WORKFLOW_ENDPOINT_INSTANCES: u16 = 32;

fn default_workflow_endpoint_max_instances() -> u16 {
    DEFAULT_WORKFLOW_ENDPOINT_MAX_INSTANCES
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowEndpointDefinition {
    id: String,
    #[serde(default = "default_workflow_owner_user_id")]
    owner_user_id: String,
    alias: Option<String>,
    entry_node_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    entry_nodes: Vec<String>,
    #[serde(default = "default_workflow_endpoint_max_instances")]
    max_instances: u16,
}

impl WorkflowEndpointDefinition {
    pub fn new(
        id: impl Into<String>,
        alias: Option<String>,
        entry_node_id: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            owner_user_id: default_workflow_owner_user_id(),
            alias,
            entry_node_id: entry_node_id.into(),
            entry_nodes: vec![],
            max_instances: default_workflow_endpoint_max_instances(),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn alias(&self) -> Option<&str> {
        self.alias.as_deref()
    }

    pub fn owner_user_id(&self) -> &str {
        &self.owner_user_id
    }

    pub fn entry_node_id(&self) -> &str {
        &self.entry_node_id
    }

    pub fn entry_node_ids(&self) -> Vec<&str> {
        if self.entry_nodes.is_empty() {
            vec![self.entry_node_id()]
        } else {
            self.entry_nodes.iter().map(String::as_str).collect()
        }
    }
    pub fn set_entry_nodes(&mut self, nodes: Vec<String>) {
        self.entry_nodes = nodes;
    }
    pub fn max_instances(&self) -> u16 {
        self.max_instances
    }

    pub fn set_owner_user_id(&mut self, owner_user_id: impl Into<String>) {
        self.owner_user_id = owner_user_id.into();
    }

    pub fn set_alias(&mut self, alias: Option<String>) {
        self.alias = alias;
    }

    pub fn set_entry_node_id(&mut self, entry_node_id: impl Into<String>) {
        self.entry_node_id = entry_node_id.into();
        self.entry_nodes.clear();
    }

    pub fn set_max_instances(&mut self, max_instances: u16) {
        self.max_instances = max_instances;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowNodeDefinition {
    id: String,
    agent_id: String,
    #[serde(default = "default_workflow_owner_user_id")]
    owner_user_id: String,
    #[serde(default = "default_workflow_owner_user_id")]
    created_by_user_id: String,
    #[serde(default = "default_workflow_node_public_label")]
    public_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    instructions_for_a_guest: Option<bool>,
    #[serde(default = "default_workflow_node_can_complete_workflow_run")]
    can_complete_workflow_run: bool,
    #[serde(default = "default_workflow_node_can_emit_intermediate_run_output")]
    can_emit_intermediate_run_output: bool,
    #[serde(default = "default_workflow_node_wait_for_all_inputs")]
    wait_for_all_inputs: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    intermediate_output_schema_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_turns: Option<u32>,
}

impl WorkflowNodeDefinition {
    pub fn new(id: impl Into<String>, agent_id: impl Into<String>) -> Self {
        let agent_id = agent_id.into();
        Self {
            id: id.into(),
            public_label: agent_id.clone(),
            agent_id,
            owner_user_id: default_workflow_owner_user_id(),
            created_by_user_id: default_workflow_owner_user_id(),
            instructions: None,
            instructions_for_a_guest: None,
            can_complete_workflow_run: default_workflow_node_can_complete_workflow_run(),
            can_emit_intermediate_run_output:
                default_workflow_node_can_emit_intermediate_run_output(),
            wait_for_all_inputs: default_workflow_node_wait_for_all_inputs(),
            intermediate_output_schema_ref: None,
            max_turns: None,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    pub fn set_agent_id(&mut self, agent_id: impl Into<String>) {
        self.agent_id = agent_id.into();
    }

    pub fn owner_user_id(&self) -> &str {
        &self.owner_user_id
    }

    pub fn created_by_user_id(&self) -> &str {
        &self.created_by_user_id
    }

    pub fn public_label(&self) -> &str {
        &self.public_label
    }

    pub fn set_owner_user_id(&mut self, owner_user_id: impl Into<String>) {
        self.owner_user_id = owner_user_id.into();
    }

    pub fn set_created_by_user_id(&mut self, created_by_user_id: impl Into<String>) {
        self.created_by_user_id = created_by_user_id.into();
    }

    pub fn set_public_label(&mut self, public_label: impl Into<String>) {
        self.public_label = public_label.into();
    }

    pub fn instructions(&self) -> Option<&str> {
        self.instructions.as_deref()
    }

    pub fn instructions_for_a_guest(&self) -> Option<bool> {
        self.instructions_for_a_guest
    }

    pub fn set_instructions_for_a_guest(&mut self, value: Option<bool>) {
        self.instructions_for_a_guest = value;
    }

    pub fn set_instructions(&mut self, instructions: Option<String>) {
        self.instructions = instructions;
    }

    pub fn set_instructions_with_origin(
        &mut self,
        instructions: Option<String>,
        for_a_guest: bool,
    ) {
        let changed = self.instructions != instructions;
        self.instructions = instructions;
        if for_a_guest {
            self.instructions_for_a_guest = Some(true);
        } else if changed {
            self.instructions_for_a_guest = Some(false);
        }
    }

    pub fn can_complete_workflow_run(&self) -> bool {
        self.can_complete_workflow_run
    }

    pub fn set_can_complete_workflow_run(&mut self, value: bool) {
        self.can_complete_workflow_run = value;
    }

    pub fn can_emit_intermediate_run_output(&self) -> bool {
        self.can_emit_intermediate_run_output
    }

    pub fn set_can_emit_intermediate_run_output(&mut self, value: bool) {
        self.can_emit_intermediate_run_output = value;
    }

    pub fn wait_for_all_inputs(&self) -> bool {
        self.wait_for_all_inputs
    }

    pub fn set_wait_for_all_inputs(&mut self, value: bool) {
        self.wait_for_all_inputs = value;
    }

    pub fn intermediate_output_schema_ref(&self) -> Option<&str> {
        self.intermediate_output_schema_ref.as_deref()
    }

    pub fn set_intermediate_output_schema_ref(&mut self, value: Option<String>) {
        self.intermediate_output_schema_ref = value;
    }

    pub fn max_turns(&self) -> Option<u32> {
        self.max_turns
    }

    pub fn set_max_turns(&mut self, value: Option<u32>) {
        self.max_turns = value;
    }

    pub fn redacted_for_user(mut self, user_id: &str) -> Self {
        if self.owner_user_id != user_id && self.created_by_user_id != user_id {
            self.instructions = None;
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowEdgeDefinition {
    id: String,
    from_node_id: String,
    to_node_id: String,
    #[serde(default = "default_workflow_owner_user_id")]
    created_by_user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_side: Option<WorkflowEdgeEndpointSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_side: Option<WorkflowEdgeEndpointSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    handoff_schema_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    validation_policy: Option<WorkflowHandoffValidationPolicy>,
}

impl WorkflowEdgeDefinition {
    pub fn new(
        id: impl Into<String>,
        from_node_id: impl Into<String>,
        to_node_id: impl Into<String>,
        handoff_schema_ref: Option<String>,
        validation_policy: Option<WorkflowHandoffValidationPolicy>,
    ) -> Self {
        Self::new_with_sides(
            id,
            from_node_id,
            to_node_id,
            None,
            None,
            handoff_schema_ref,
            validation_policy,
        )
    }

    pub fn new_with_sides(
        id: impl Into<String>,
        from_node_id: impl Into<String>,
        to_node_id: impl Into<String>,
        source_side: Option<WorkflowEdgeEndpointSide>,
        target_side: Option<WorkflowEdgeEndpointSide>,
        handoff_schema_ref: Option<String>,
        validation_policy: Option<WorkflowHandoffValidationPolicy>,
    ) -> Self {
        Self {
            id: id.into(),
            from_node_id: from_node_id.into(),
            to_node_id: to_node_id.into(),
            created_by_user_id: default_workflow_owner_user_id(),
            source_side,
            target_side,
            handoff_schema_ref,
            validation_policy,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn from_node_id(&self) -> &str {
        &self.from_node_id
    }

    pub fn to_node_id(&self) -> &str {
        &self.to_node_id
    }

    pub fn created_by_user_id(&self) -> &str {
        &self.created_by_user_id
    }

    pub fn set_created_by_user_id(&mut self, created_by_user_id: impl Into<String>) {
        self.created_by_user_id = created_by_user_id.into();
    }

    pub fn source_side(&self) -> Option<WorkflowEdgeEndpointSide> {
        self.source_side
    }

    pub fn target_side(&self) -> Option<WorkflowEdgeEndpointSide> {
        self.target_side
    }

    pub fn handoff_schema_ref(&self) -> Option<&str> {
        self.handoff_schema_ref.as_deref()
    }

    pub fn set_handoff_schema_ref(&mut self, value: Option<String>) {
        self.handoff_schema_ref = value;
    }

    pub fn validation_policy(&self) -> Option<WorkflowHandoffValidationPolicy> {
        self.validation_policy
    }

    pub fn set_validation_policy(&mut self, value: Option<WorkflowHandoffValidationPolicy>) {
        self.validation_policy = value;
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowEdgeEndpointSide {
    Top,
    Right,
    Bottom,
    Left,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowHandoffValidationPolicy {
    Warn,
    Halt,
}
