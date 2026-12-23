import type {
  RuntimeSession,
  WorkflowDefinition,
  WorkflowEndpointDefinition,
  WorkflowScheduleDefinition,
  WorkflowScheduleTrigger,
} from "./cli-types.js"
import {
  createWorkflowScheduleRequest,
  createWorkflowWatchdogRequest,
  listWorkflowSchedulesRequest,
  listWorkflowWatchdogsRequest,
  removeWorkflowScheduleRequest,
  removeWorkflowWatchdogRequest,
  setWorkflowScheduleEnabledRequest,
  setWorkflowWatchdogEnabledRequest,
} from "./ipc-requests.js"
import { expectVariant } from "./ipc-response.js"

type WorkflowWatchdogControllerDeps = {
  sendRequest: (request: Record<string, unknown>) => Promise<Record<string, unknown>>
  sessionId: () => string
  applyWorkflowSessionRefresh: (session: RuntimeSession) => void
}

export function createWorkflowWatchdogController(deps: WorkflowWatchdogControllerDeps) {
  const refreshIfCurrentSession = (expectedSessionId: string, nextSession: RuntimeSession) => {
    if (deps.sessionId() === expectedSessionId) {
      deps.applyWorkflowSessionRefresh(nextSession)
    }
  }

  const createWorkflowSchedule = async (
    workflowRef: string,
    endpointRef: string,
    trigger: WorkflowScheduleTrigger,
    invocationPrompt: string,
    overlapPolicy: "skip" | "queue",
    maxRuns?: number | null,
    queueRef?: string | null,
  ) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(
      createWorkflowScheduleRequest(
        expectedSessionId,
        workflowRef,
        endpointRef,
        trigger,
        invocationPrompt,
        overlapPolicy,
        maxRuns,
        queueRef,
      ),
    )
    const payload = expectVariant<{
      schedule: WorkflowScheduleDefinition
      workflow: WorkflowDefinition
      endpoint: WorkflowEndpointDefinition
      session: RuntimeSession
    }>(response, "WorkflowScheduleCreated")
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  const listWorkflowSchedules = async (workflowRef?: string | null) => {
    const response = await deps.sendRequest(listWorkflowSchedulesRequest(deps.sessionId(), workflowRef))
    const payload = expectVariant<{ schedules?: WorkflowScheduleDefinition[] }>(response, "WorkflowSchedulesListed")
    return {
      ...payload,
      schedules: Array.isArray(payload.schedules) ? payload.schedules : [],
    }
  }

  const setWorkflowScheduleEnabled = async (scheduleRef: string, enabled: boolean) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(setWorkflowScheduleEnabledRequest(expectedSessionId, scheduleRef, enabled))
    const payload = expectVariant<{ schedule: WorkflowScheduleDefinition; session: RuntimeSession }>(
      response,
      "WorkflowScheduleUpdated",
    )
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  const removeWorkflowSchedule = async (scheduleRef: string) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(removeWorkflowScheduleRequest(expectedSessionId, scheduleRef))
    const payload = expectVariant<{ schedule: WorkflowScheduleDefinition; session: RuntimeSession }>(
      response,
      "WorkflowScheduleRemoved",
    )
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  const createWorkflowWatchdog = async (
    workflowRef: string,
    endpointRef: string,
    intervalSeconds: number,
    invocationPrompt: string,
    policy: "skip" | "queue",
    maxWakeups?: number | null,
  ) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(
      createWorkflowWatchdogRequest(
        expectedSessionId,
        workflowRef,
        endpointRef,
        intervalSeconds,
        invocationPrompt,
        policy,
        maxWakeups,
      ),
    )
    const payload = expectVariant<{
      watchdog: WorkflowScheduleDefinition
      workflow: WorkflowDefinition
      endpoint: WorkflowEndpointDefinition
      session: RuntimeSession
    }>(response, "WorkflowWatchdogCreated")
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  const listWorkflowWatchdogs = async (workflowRef?: string | null) => {
    const response = await deps.sendRequest(listWorkflowWatchdogsRequest(deps.sessionId(), workflowRef))
    const payload = expectVariant<{ watchdogs?: WorkflowScheduleDefinition[] }>(response, "WorkflowWatchdogsListed")
    return {
      ...payload,
      watchdogs: Array.isArray(payload.watchdogs) ? payload.watchdogs : [],
    }
  }

  const setWorkflowWatchdogEnabled = async (watchdogRef: string, enabled: boolean) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(setWorkflowWatchdogEnabledRequest(expectedSessionId, watchdogRef, enabled))
    const payload = expectVariant<{ watchdog: WorkflowScheduleDefinition; session: RuntimeSession }>(
      response,
      "WorkflowWatchdogUpdated",
    )
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  const removeWorkflowWatchdog = async (watchdogRef: string) => {
    const expectedSessionId = deps.sessionId()
    const response = await deps.sendRequest(removeWorkflowWatchdogRequest(expectedSessionId, watchdogRef))
    const payload = expectVariant<{ watchdog: WorkflowScheduleDefinition; session: RuntimeSession }>(
      response,
      "WorkflowWatchdogRemoved",
    )
    refreshIfCurrentSession(expectedSessionId, payload.session)
    return payload
  }

  return {
    createWorkflowSchedule,
    listWorkflowSchedules,
    setWorkflowScheduleEnabled,
    removeWorkflowSchedule,
    createWorkflowWatchdog,
    listWorkflowWatchdogs,
    setWorkflowWatchdogEnabled,
    removeWorkflowWatchdog,
  }
}
