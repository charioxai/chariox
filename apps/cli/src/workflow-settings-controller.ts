import type { RuntimeSession, WorkflowDefinition } from "./cli-types.js"
import type { WorkflowDesignOp } from "@chariox/kernel-client/kernel-types"
import { resolveWorkflowRequest } from "./ipc-requests.js"
import { expectVariant } from "./ipc-response.js"

type WorkflowSettingsControllerDeps = {
  sendRequest: (request: Record<string, unknown>) => Promise<Record<string, unknown>>
  sessionId: () => string
  applyWorkflowDesignOp: (op: WorkflowDesignOp) => Promise<{ session: RuntimeSession }>
  applyWorkflowSessionRefresh: (session: RuntimeSession) => void
}

export function createWorkflowSettingsController(deps: WorkflowSettingsControllerDeps) {
  const applyWorkflowPatch = async (
    workflowRef: string,
    patch: { flush_agent_context_before_run?: boolean; run_output_schema_ref?: string | null },
  ) => {
    const expectedSessionId = deps.sessionId()
    const workflow = await resolveWorkflow(expectedSessionId, workflowRef)
    if (deps.sessionId() !== expectedSessionId) {
      throw new Error("active Room changed before workflow update could be applied")
    }
    const accepted = await deps.applyWorkflowDesignOp({
      kind: "workflow_update",
      workflow_id: workflow.id,
      patch,
    })
    const payload = { ...accepted, workflow: workflowFromSession(accepted.session, workflow.id) }
    if (deps.sessionId() === expectedSessionId) {
      deps.applyWorkflowSessionRefresh(payload.session)
    }
    return payload
  }

  const setWorkflowFlushContext = async (
    workflowRef: string,
    flushAgentContextBeforeRun: boolean,
  ) => applyWorkflowPatch(workflowRef, { flush_agent_context_before_run: flushAgentContextBeforeRun })

  const setWorkflowRunOutputSchema = async (
    workflowRef: string,
    runOutputSchemaRef: string | null,
  ) => applyWorkflowPatch(workflowRef, { run_output_schema_ref: runOutputSchemaRef })

  return {
    setWorkflowFlushContext,
    setWorkflowRunOutputSchema,
  }

  async function resolveWorkflow(sessionId: string, workflowRef: string): Promise<WorkflowDefinition> {
    const response = await deps.sendRequest(resolveWorkflowRequest(sessionId, workflowRef))
    const workflow = expectVariant<{ workflow: WorkflowDefinition }>(response, "WorkflowResolved").workflow
    if (!workflow || typeof workflow.id !== "string" || !workflow.id) {
      throw new Error(`workflow resolve response did not include a valid workflow for ${workflowRef}`)
    }
    return workflow
  }
}

function workflowFromSession(session: RuntimeSession, workflowId: string): WorkflowDefinition {
  const workflows = Array.isArray(session?.workflows) ? session.workflows : []
  const workflow = workflows.find((candidate) => candidate.id === workflowId)
  if (!workflow) throw new Error(`workflow design response did not include workflow ${workflowId}`)
  return workflow
}
