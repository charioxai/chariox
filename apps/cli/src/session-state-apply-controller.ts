import {
  compactedReceiptPatchedAgent,
  compactedSessionOmittedFieldSet,
} from "@chariox/kernel-client/runtime-session-normalization"
import {
  normalizeRuntimeSession,
  type AgentInstance,
  type RuntimeSession,
} from "./cli-types.js"
import type { MultiAgentResponseLayout } from "./preferences.js"
import { DEFAULT_CONNECTED_STATUS } from "./runtime.js"
import {
  sessionResponseLayout,
} from "@chariox/kernel-client/session-config-projection"
import {
  DEFAULT_CANCELLATION_REQUESTED_STATUS_LINE,
  sessionRuntimeTransitionState,
} from "@chariox/kernel-client/session-runtime-transition"
import {
  sessionHasTurnWork,
} from "@chariox/kernel-client/session-prompt-work"

export type SessionStateApplyTurnCompletion = {
  reset(): void
  isConfirmed(): boolean
  confirm(): void
  confirmAndSchedule(): void
}

export type SessionStateApplyPromptStop = {
  reset(): void
}

export type SessionStateApplyControllerDeps = {
  getSession: () => RuntimeSession
  setSession: (session: RuntimeSession) => void
  getFocusedAgentId: () => string | null
  getCurrentResponseLayout: () => MultiAgentResponseLayout
  getLayoutPreference: () => MultiAgentResponseLayout | null | undefined
  setResponseLayout: (layout: MultiAgentResponseLayout) => void
  getWorking: () => boolean
  setWorking: (working: boolean) => void
  getSubmitting: () => boolean
  setSubmitting: (submitting: boolean) => void
  clearSubmittingAgentId: () => void
  getAgentBusyLatches: () => Record<string, boolean>
  setAgentActivityLabels: (labels: Record<string, string | null>) => void
  getAgentActivityLabels: () => Record<string, string | null>
  clearAgentBusy: (agentId: string) => void
  getStreamingAgentId: () => string | null
  setStreamingAgentId: (agentId: string | null) => void
  getProviderActivityLabel: () => string | null
  setProviderActivityLabel: (label: string | null) => void
  getActiveStatusLabel: () => string | null
  setActiveStatusLabel: (label: string | null) => void
  getStatusLine: () => string
  setStatusLine: (line: string) => void
  clearActiveToolLabels: () => void
  turnCompletion: SessionStateApplyTurnCompletion
  cancelPendingTurnCompletion: () => void
  promptStop: SessionStateApplyPromptStop
  syncQueuedPromptEntries: (session: RuntimeSession) => void
  syncVisibleActivityLabel: () => void
  updateSessionChrome: () => void
  refreshSplitPaneFocusRepaint: () => void
}

const COMPACT_RECEIPT_PRESERVED_FIELDS = [
  "agents",
  "queued_prompts",
  "active_interactions",
  "machine_approval_receipts",
  "agent_work",
  "agent_wakes",
  "workflows",
  "workflow_publications",
  "workflow_runs",
  "workflow_runtime_instances",
  "workflow_prompt_queues",
  "workflow_queued_prompts",
  "workflow_schedules",
  "workflow_consoles",
  "external_provider_imports",
  "prompt_states",
  "agent_activity",
  "agent_activity_revision",
] as const

function mergeCompactedSessionReceipt(
  currentSession: RuntimeSession,
  incomingSession: RuntimeSession,
): RuntimeSession {
  const omitted = compactedSessionOmittedFieldSet(incomingSession)
  const isCompact = omitted !== null || !Array.isArray(incomingSession.agents)
  if (!isCompact || currentSession.id !== incomingSession.id) {
    return incomingSession
  }
  const merged: Record<string, unknown> = { ...incomingSession }
  const currentRecord = currentSession as unknown as Record<string, unknown>
  for (const field of COMPACT_RECEIPT_PRESERVED_FIELDS) {
    const wasOmitted = omitted ? omitted.has(field) : merged[field] === undefined
    if (wasOmitted && currentRecord[field] !== undefined) {
      merged[field] = currentRecord[field]
    }
  }
  const patchedAgent = compactedReceiptPatchedAgent<AgentInstance>(incomingSession)
  if (patchedAgent && Array.isArray(merged.agents)) {
    const currentAgents = merged.agents as AgentInstance[]
    const exists = currentAgents.some((entry) => entry.id === patchedAgent.id)
    merged.agents = exists
      ? currentAgents.map((entry) => entry.id === patchedAgent.id ? patchedAgent : entry)
      : [...currentAgents, patchedAgent]
  }
  return merged as unknown as RuntimeSession
}

export function createSessionStateApplyController(
  deps: SessionStateApplyControllerDeps,
) {
  const apply = (incomingSession: RuntimeSession) => {
    const currentSession = deps.getSession()
    const nextSession = normalizeRuntimeSession(mergeCompactedSessionReceipt(currentSession, incomingSession))
    if (incomingSession.room_workflows && Array.isArray(incomingSession.room_workflows.workflows) && currentSession.id === nextSession.id) {
      // Room reads carry workflow membership. Definitions and run details arrive through editor reads and workflow events.
      const ids = new Set(incomingSession.room_workflows.workflows.map(workflow => workflow.workflow_id))
      if (incomingSession.workflows === undefined) {
        nextSession.workflows = Array.isArray(currentSession.workflows)
          ? currentSession.workflows.filter(workflow => ids.has(workflow.id))
          : []
      }
      if (incomingSession.workflow_runs === undefined) {
        nextSession.workflow_runs = Array.isArray(currentSession.workflow_runs)
          ? currentSession.workflow_runs.filter(run => ids.has(run.workflow_id))
          : []
      }
    }
    const previousFocusedAgentId = deps.getFocusedAgentId()
    const previousLayout = deps.getCurrentResponseLayout()
    const transition = sessionRuntimeTransitionState({
      currentSession,
      nextSession,
      currentWorking: deps.getWorking(),
      currentSubmitting: deps.getSubmitting(),
      currentBusyLatches: deps.getAgentBusyLatches(),
      currentStreamingAgentId: deps.getStreamingAgentId(),
      currentProviderActivityLabel: deps.getProviderActivityLabel(),
      currentActiveStatusLabel: deps.getActiveStatusLabel(),
      currentAgentActivityLabels: deps.getAgentActivityLabels(),
    })
    const nextLayout = sessionResponseLayout(nextSession, deps.getLayoutPreference())

    deps.setSession(nextSession)
    deps.syncQueuedPromptEntries(nextSession)
    deps.setAgentActivityLabels(transition.nextAgentActivityLabels)
    deps.setStreamingAgentId(transition.nextStreamingAgentId)
    deps.setResponseLayout(nextLayout)
    deps.setWorking(transition.nextWorking)

    if (sessionHasTurnWork(nextSession)) {
      deps.turnCompletion.reset()
    } else if (deps.turnCompletion.isConfirmed() || transition.shouldConfirmIdleTurnCompletion) {
      deps.turnCompletion.confirmAndSchedule()
    } else {
      deps.cancelPendingTurnCompletion()
    }

    deps.setProviderActivityLabel(transition.nextFocusedActivityLabel)
    deps.setActiveStatusLabel(transition.nextFocusedActivityLabel)

    if (transition.activePromptChanged) {
      deps.setSubmitting(false)
      deps.clearSubmittingAgentId()
      deps.promptStop.reset()
    } else if (!transition.nextHasTurnWork) {
      deps.setSubmitting(false)
      deps.promptStop.reset()
    }
    for (const settledAgentId of transition.settledAgentIds) {
      deps.clearAgentBusy(settledAgentId)
    }
    if (transition.shouldClearWorkingAfterPromptSettlement) {
      deps.setWorking(false)
    }
    if (transition.shouldClearCancelledPromptRuntimeResidue) {
      deps.clearActiveToolLabels()
      deps.setAgentActivityLabels({})
      deps.setStreamingAgentId(transition.nextStreamingAgentIdAfterCancelledPromptSettlement)
      deps.setProviderActivityLabel(null)
      deps.setActiveStatusLabel(null)
      if (deps.getStatusLine() === DEFAULT_CANCELLATION_REQUESTED_STATUS_LINE) {
        deps.setStatusLine(DEFAULT_CONNECTED_STATUS)
      }
      if (transition.shouldConfirmTurnCompletionAfterCancelledPromptSettlement) {
        deps.turnCompletion.confirm()
        deps.cancelPendingTurnCompletion()
        deps.setWorking(false)
      }
    }
    deps.syncVisibleActivityLabel()
    deps.updateSessionChrome()

    if (
      nextLayout === "split"
      && (previousLayout !== nextLayout
        || previousFocusedAgentId !== transition.nextFocusedAgentId
        || transition.previousAgentSignature !== transition.nextAgentSignature)
    ) {
      deps.refreshSplitPaneFocusRepaint()
    }

    return nextSession
  }

  return {
    apply,
  }
}
