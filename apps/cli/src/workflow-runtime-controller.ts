import type { WorkflowGateEntry } from "@chariox/kernel-client/kernel-types"
import type {
  RuntimeSession,
  WorkflowDefinition,
  WorkflowEndpointDefinition,
  WorkflowPromptQueueDefinition,
  WorkflowQueuedPrompt,
  WorkflowRun,
} from "./cli-types.js"
import {
  cancelWorkflowRunRequest,
  clearWorkflowPromptQueueRequest,
  createWorkflowPromptQueueRequest,
  getWorkflowRunRequest,
  invokeWorkflowEndpointRequest,
  listQueuedWorkflowPromptsRequest,
  listWorkflowPromptQueuesRequest,
  listWorkflowRunsRequest,
  pauseWorkflowRunRequest,
  removeQueuedWorkflowPromptRequest,
  removeWorkflowPromptQueueRequest,
  resumeWorkflowRunRequest,
  runWorkflowRegistryEntryRequest,
  updateQueuedWorkflowPromptRequest,
  updateWorkflowPromptQueueRequest,
} from "./ipc-requests.js"
import { expectVariant } from "./ipc-response.js"

type WorkflowRuntimeControllerDeps = {
  sendRequest: (request: Record<string, unknown>) => Promise<Record<string, unknown>>
  sessionId: () => string
  applyWorkflowSessionRefresh: (session: RuntimeSession) => void
}

export function createWorkflowRuntimeController(deps: WorkflowRuntimeControllerDeps) {
  const refreshIfCurrentSession = (expectedSessionId: string, nextSession: RuntimeSession) => {
    if (deps.sessionId() === expectedSessionId) {
      deps.applyWorkflowSessionRefresh(nextSession)
    }
  }

  const invokeWorkflowEndpoint = async (
    workflowRef: string,
    endpointRef: string,
    prompt?: string | null,
    queueRef?: string | null,
  ) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(
      invokeWorkflowEndpointRequest(expectedSessionId, workflowRef, endpointRef, prompt, queueRef),
    )
    if (hasOwnKey(response, "WorkflowEntryAccepted")) {
      return expectVariant<{ entry: WorkflowGateEntry }>(response, "WorkflowEntryAccepted")
    }
    if (hasOwnKey(response, "WorkflowRunInvoked")) {
      const payload = expectVariant<{
        workflow_run: WorkflowRun
        workflow: WorkflowDefinition
        endpoint: WorkflowEndpointDefinition
        session: RuntimeSession
      }>(response, "WorkflowRunInvoked")
      refreshIfCurrentSession(expectedSessionId, payload.session)
      return payload
    }
    const payload = expectVariant<{
      queued_prompt: WorkflowQueuedPrompt
      workflow: WorkflowDefinition
      endpoint: WorkflowEndpointDefinition
      session: RuntimeSession
    }>(response, "WorkflowPromptEnqueued")
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  const runWorkflowRegistryEntry = async (
    name: string,
    endpointRef: string,
    prompt: string,
    queueRef?: string | null,
    options: {
      agentRebindings?: Array<{ node: string; agent_ref: string }>
    } = {},
  ) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(
      runWorkflowRegistryEntryRequest(expectedSessionId, name, prompt, {
        endpoint: endpointRef,
        ...(queueRef ? { queueRef } : {}),
        ...(options.agentRebindings?.length ? { agentRebindings: options.agentRebindings } : {}),
      }),
    )
    const payload = expectVariant<{
      entry: { name: string }
      result: { apply?: { apply?: { workflow_id?: string } }; invocation?: { kind?: string } }
      session: RuntimeSession
    }>(response, "WorkflowRegistryEntryRun")
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  const listWorkflowPromptQueues = async (workflowRef?: string | null) => {
    const response = await deps.sendRequest(listWorkflowPromptQueuesRequest(deps.sessionId(), workflowRef))
    const payload = expectVariant<{ queues?: WorkflowPromptQueueDefinition[] }>(
      response,
      "WorkflowPromptQueuesListed",
    )
    return Array.isArray(payload.queues) ? payload.queues : []
  }

  const createWorkflowPromptQueue = async (workflowRef: string | null, alias: string, priority: number) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(
      createWorkflowPromptQueueRequest(expectedSessionId, workflowRef, alias, priority),
    )
    const payload = expectVariant<{ queue: WorkflowPromptQueueDefinition; session: RuntimeSession }>(
      response,
      "WorkflowPromptQueueCreated",
    )
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  const updateWorkflowPromptQueue = async (
    workflowRef: string | null,
    queueRef: string,
    patch: { alias?: string | null; priority?: number | null; enabled?: boolean | null },
  ) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(
      updateWorkflowPromptQueueRequest(expectedSessionId, workflowRef, queueRef, patch),
    )
    const payload = expectVariant<{ queue: WorkflowPromptQueueDefinition; session: RuntimeSession }>(
      response,
      "WorkflowPromptQueueUpdated",
    )
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  const removeWorkflowPromptQueue = async (workflowRef: string | null, queueRef: string) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(removeWorkflowPromptQueueRequest(expectedSessionId, workflowRef, queueRef))
    const payload = expectVariant<{ queue: WorkflowPromptQueueDefinition; session: RuntimeSession }>(
      response,
      "WorkflowPromptQueueRemoved",
    )
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  const listQueuedWorkflowPrompts = async () => {
    const response = await deps.sendRequest(listQueuedWorkflowPromptsRequest(deps.sessionId()))
    const payload = expectVariant<{ queued_prompts?: WorkflowQueuedPrompt[] }>(
      response,
      "QueuedWorkflowPromptsListed",
    )
    return Array.isArray(payload.queued_prompts) ? payload.queued_prompts : []
  }

  const updateQueuedWorkflowPrompt = async (
    queueItemRef: string,
    patch: { prompt?: string | null; queueRef?: string | null },
  ) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(
      updateQueuedWorkflowPromptRequest(expectedSessionId, queueItemRef, patch),
    )
    const payload = expectVariant<{ queued_prompt: WorkflowQueuedPrompt; session: RuntimeSession }>(
      response,
      "QueuedWorkflowPromptUpdated",
    )
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  const removeQueuedWorkflowPrompt = async (queueItemRef: string) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(
      removeQueuedWorkflowPromptRequest(expectedSessionId, queueItemRef),
    )
    const payload = expectVariant<{ queued_prompt: WorkflowQueuedPrompt; session: RuntimeSession }>(
      response,
      "QueuedWorkflowPromptRemoved",
    )
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  const clearWorkflowPromptQueue = async (workflowRef: string | null, queueRef: string) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(clearWorkflowPromptQueueRequest(expectedSessionId, workflowRef, queueRef))
    const payload = expectVariant<{ queued_prompts: WorkflowQueuedPrompt[]; session: RuntimeSession }>(
      response,
      "WorkflowPromptQueueCleared",
    )
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  const listWorkflowRuns = async (workflowRef?: string | null) => {
    const sessionId = deps.sessionId()
    const workflowRuns: WorkflowRun[] = []
    const seenCursors = new Set<string>()
    let cursor: string | null = null
    do {
      const response = await deps.sendRequest(
        listWorkflowRunsRequest(sessionId, workflowRef, { cursor }),
      )
      const payload = expectVariant<{ workflow_runs?: WorkflowRun[]; next_cursor?: string | null }>(
        response,
        "WorkflowRunsListed",
      )
      if (Array.isArray(payload.workflow_runs)) {
        workflowRuns.push(...payload.workflow_runs)
      }
      const nextCursor = typeof payload.next_cursor === "string" && payload.next_cursor.length > 0
        ? payload.next_cursor
        : null
      if (nextCursor !== null && (nextCursor === cursor || seenCursors.has(nextCursor))) {
        throw new Error("the kernel returned the same workflow run page cursor twice; update the kernel")
      }
      if (nextCursor !== null) {
        seenCursors.add(nextCursor)
      }
      cursor = nextCursor
    } while (cursor)
    return workflowRuns
  }

  const getWorkflowRun = async (workflowRunRef: string) => {
    const response = await deps.sendRequest(getWorkflowRunRequest(deps.sessionId(), workflowRunRef))
    return expectVariant<{ workflow_run: WorkflowRun }>(response, "WorkflowRun")
  }

  const cancelWorkflowRun = async (workflowRunRef: string) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(cancelWorkflowRunRequest(expectedSessionId, workflowRunRef))
    const payload = expectVariant<{ workflow_run: WorkflowRun; session: RuntimeSession }>(
      response,
      "WorkflowRunCancelled",
    )
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  const pauseWorkflowRun = async (workflowRunRef: string) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(pauseWorkflowRunRequest(expectedSessionId, workflowRunRef))
    const payload = expectVariant<{ workflow_run: WorkflowRun; session: RuntimeSession }>(
      response,
      "WorkflowRunPaused",
    )
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  const resumeWorkflowRun = async (workflowRunRef: string) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(resumeWorkflowRunRequest(expectedSessionId, workflowRunRef))
    const payload = expectVariant<{ workflow_run: WorkflowRun; session: RuntimeSession }>(
      response,
      "WorkflowRunResumed",
    )
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  return {
    invokeWorkflowEndpoint,
    runWorkflowRegistryEntry,
    listWorkflowPromptQueues,
    createWorkflowPromptQueue,
    updateWorkflowPromptQueue,
    removeWorkflowPromptQueue,
    listQueuedWorkflowPrompts,
    updateQueuedWorkflowPrompt,
    removeQueuedWorkflowPrompt,
    clearWorkflowPromptQueue,
    listWorkflowRuns,
    getWorkflowRun,
    cancelWorkflowRun,
    pauseWorkflowRun,
    resumeWorkflowRun,
  }
}

function hasOwnKey(value: unknown, key: string): boolean {
  return Boolean(value) && typeof value === "object" && Object.prototype.hasOwnProperty.call(value, key)
}
