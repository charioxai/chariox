import type { RuntimeSession, WorkflowDefinition } from "./cli-types.js"
import type { WorkflowDesignOp } from "@chariox/kernel-client/kernel-types"
import {
  createAgentWorkflowRequest,
  listWorkflowsRequest,
  resolveWorkflowRequest,
} from "./ipc-requests.js"
import { expectVariant } from "./ipc-response.js"

type WorkflowDefinitionControllerDeps = {
  sendRequest: (request: Record<string, unknown>) => Promise<Record<string, unknown>>
  sessionId: () => string
  applyWorkflowDesignOp: (op: WorkflowDesignOp) => Promise<{ session: RuntimeSession }>
  createWorkflowDesignId: (prefix: string) => string
  applySessionState: (session: RuntimeSession) => void
  setSelectedWorkflowId: (value: string | null) => void
  setSelectedWorkflowNodeId: (value: string | null) => void
  rebuildTranscript: () => void
  applyResponseLayout: () => void
}

export function createWorkflowDefinitionController(deps: WorkflowDefinitionControllerDeps) {
  const createWorkflow = async (alias?: string | null) => {
    const sessionId = deps.sessionId()
    const workflowId = deps.createWorkflowDesignId("workflow")
    const accepted = await deps.applyWorkflowDesignOp({
      kind: "workflow_create",
      workflow: { id: workflowId, alias: alias ?? null },
    })
    const workflow = workflowFromSession(accepted.session, workflowId)
    const payload = { ...accepted, workflow }
    if (deps.sessionId() === sessionId) {
      deps.applySessionState(payload.session)
      deps.setSelectedWorkflowId(payload.workflow.id)
      deps.setSelectedWorkflowNodeId(null)
      deps.rebuildTranscript()
      deps.applyResponseLayout()
    }
    return payload
  }

  // A visible one-node workflow for an agent that gets a trigger or deployment.
  const createAgentWorkflow = async (agentId: string, reason: "trigger" | "deploy", alias?: string | null) => {
    if (!agentId.trim()) {
      throw new Error("agent id is required to create an agent workflow")
    }
    const sessionId = deps.sessionId()
    const response = await deps.sendRequest(createAgentWorkflowRequest(sessionId, agentId, reason, "tui", alias))
    const payload = expectVariant<{ workflow: WorkflowDefinition; endpoint: { id: string }; session: RuntimeSession }>(response, "AgentWorkflowCreated")
    if (!payload.workflow || typeof payload.workflow.id !== "string" || !payload.workflow.id
      || !payload.endpoint || typeof payload.endpoint.id !== "string" || !payload.endpoint.id
      || !payload.session || typeof payload.session.id !== "string" || !payload.session.id) {
      throw new Error("kernel returned malformed agent workflow creation payload")
    }
    if (deps.sessionId() === sessionId) {
      deps.applySessionState(payload.session)
      deps.setSelectedWorkflowId(payload.workflow.id)
      deps.setSelectedWorkflowNodeId(null)
      deps.rebuildTranscript()
      deps.applyResponseLayout()
    }
    return payload
  }

  const listWorkflows = async () => {
    const response = await deps.sendRequest(listWorkflowsRequest(deps.sessionId()))
    const payload = expectVariant<{ workflows: WorkflowDefinition[] }>(response, "WorkflowsListed")
    if (!Array.isArray(payload.workflows)) {
      throw new Error("kernel returned malformed workflow list")
    }
    return payload.workflows
  }

  const resolveWorkflow = async (workflowRef: string) => {
    if (!workflowRef.trim()) {
      throw new Error("workflow reference is required")
    }
    const response = await deps.sendRequest(resolveWorkflowRequest(deps.sessionId(), workflowRef))
    const payload = expectVariant<{ workflow: WorkflowDefinition }>(response, "WorkflowResolved")
    if (!payload.workflow || typeof payload.workflow.id !== "string" || !payload.workflow.id) {
      throw new Error(`kernel returned malformed workflow for ${workflowRef}`)
    }
    return payload
  }

  const assignWorkflowAlias = async (workflowId: string, alias: string) => {
    if (!workflowId.trim() || !alias.trim()) {
      throw new Error("workflow reference and alias are required")
    }
    const sessionId = deps.sessionId()
    const { workflow } = await resolveWorkflow(workflowId)
    if (deps.sessionId() !== sessionId) {
      return workflow
    }
    const accepted = await deps.applyWorkflowDesignOp({
      kind: "workflow_update",
      workflow_id: workflow.id,
      patch: { alias },
    })
    const updatedWorkflow = workflowFromSession(accepted.session, workflow.id)
    const payload = { ...accepted, workflow: updatedWorkflow }
    if (deps.sessionId() === sessionId) {
      deps.applySessionState(payload.session)
      deps.rebuildTranscript()
      deps.applyResponseLayout()
    }
    return payload.workflow
  }

  const deleteWorkflow = async (workflowRef: string) => {
    if (!workflowRef.trim()) {
      throw new Error("workflow reference is required")
    }
    const { workflow } = await resolveWorkflow(workflowRef)
    const payload = await deps.applyWorkflowDesignOp({
      kind: "workflow_remove",
      workflow_id: workflow.id,
    })
    return { workflow, session: payload.session }
  }

  return {
    createWorkflow,
    createAgentWorkflow,
    listWorkflows,
    resolveWorkflow,
    assignWorkflowAlias,
    deleteWorkflow,
  }
}

function workflowFromSession(session: RuntimeSession, workflowId: string): WorkflowDefinition {
  const workflow = session.workflows?.find((candidate) => candidate.id === workflowId)
  if (!workflow) throw new Error(`workflow design response did not include workflow ${workflowId}`)
  return workflow
}
