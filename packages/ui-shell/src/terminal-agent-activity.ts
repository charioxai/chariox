// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  type KernelCompletedTurnActionProjection,
  type KernelAgentActivityStatus,
  type KernelAgentPromptStatus,
  kernelAgentActivityHasTurnWork,
  kernelAgentActivityProjectionHasExternalActiveTurn,
  kernelAgentActivityProjectionResolvedStatus,
  projectKernelAgentActivityRecord,
} from "./terminal/kernel-agent-activity.js"
import {
  readRecordField,
  sessionHasAgentId,
} from "./terminal/kernel-response-parsing.js"

type TerminalAgentActivityStatus = KernelAgentActivityStatus
type TerminalAgentPromptStatus = KernelAgentPromptStatus

export type TerminalAgentActivity = {
  status: TerminalAgentActivityStatus
  promptStatus: TerminalAgentPromptStatus
  busy: boolean
  activePromptCount?: number
  activePromptCountExplicit?: boolean
  queuedPromptCount?: number
  queuedPromptCountExplicit?: boolean
  activeTurnPromptId?: string
  activeTurnProviderRunId?: string
  activeTurnSourceAttachmentId?: string | null
  activeTurnPromptOrigin?: string
  activeTurnExternalProvider?: string
  activeTurnExternalProviderSessionId?: string
  activeTurnExternalProviderTurnId?: string
  externalActiveTurn?: boolean
  activeTurnStatus?: TerminalAgentPromptStatus
  activeTurnPhase?: string
  activeTurnStartedAtMs?: number
  lastCompletedTurn?: TerminalCompletedTurnAction | null
  unreadIdleOutput?: boolean
}

export type TerminalCompletedTurnAction = KernelCompletedTurnActionProjection

export function deriveTerminalAgentActivity(
  session: Record<string, unknown>,
  agentId: string,
): TerminalAgentActivity {
  const projected = readProjectedAgentActivity(session, agentId)
  if (projected) {
    return projected
  }

  return { status: "idle", promptStatus: "none", busy: false }
}

export function activityToTerminalStatus(activity: TerminalAgentActivity): "WORKING" | "IDLE" | "ERROR" {
  if (activity.status === "error") {
    return "ERROR"
  }
  if (terminalAgentActivityIsBusy(activity)) {
    return "WORKING"
  }
  return activity.lastCompletedTurn?.settlementStatus === "failed" ? "ERROR" : "IDLE"
}

export function terminalAgentActivityIsBusy(activity: TerminalAgentActivity | null | undefined): boolean {
  return Boolean(activity && kernelAgentActivityHasTurnWork(activity))
}

export function terminalAgentActivityHasExternalActiveTurn(
  activity: TerminalAgentActivity | null | undefined,
): boolean {
  return Boolean(activity?.externalActiveTurn)
}

export function terminalAgentActivityAllowsPromptQueue(activity: TerminalAgentActivity): boolean {
  if (activity.queuedPromptCountExplicit) {
    return (activity.queuedPromptCount ?? 0) > 0
  }
  return terminalAgentActivityIsBusy(activity)
}

function readProjectedAgentActivity(
  session: Record<string, unknown>,
  agentId: string,
): TerminalAgentActivity | null {
  if (Array.isArray(session.agents) && !sessionHasAgentId(session, agentId)) {
    return null
  }
  const projected = readRecordField(readRecordField(session, "agent_activity"), agentId)
  if (!projected) {
    return null
  }
  const projection = projectKernelAgentActivityRecord(projected)
  const promptStatus = projection.promptStatus
  const activeTurnIdentity = {
    ...(projection.activeTurnPromptId ? { activeTurnPromptId: projection.activeTurnPromptId } : {}),
    ...(projection.activeTurnProviderRunId ? { activeTurnProviderRunId: projection.activeTurnProviderRunId } : {}),
    ...(projection.activeTurnSourceAttachmentId !== undefined
      ? { activeTurnSourceAttachmentId: projection.activeTurnSourceAttachmentId }
      : {}),
    ...(projection.activeTurnPromptOrigin ? { activeTurnPromptOrigin: projection.activeTurnPromptOrigin } : {}),
    ...(projection.activeTurnExternalProvider ? { activeTurnExternalProvider: projection.activeTurnExternalProvider } : {}),
    ...(projection.activeTurnExternalProviderSessionId
      ? { activeTurnExternalProviderSessionId: projection.activeTurnExternalProviderSessionId }
      : {}),
    ...(projection.activeTurnExternalProviderTurnId
      ? { activeTurnExternalProviderTurnId: projection.activeTurnExternalProviderTurnId }
      : {}),
    ...(kernelAgentActivityProjectionHasExternalActiveTurn(projection) ? { externalActiveTurn: true } : {}),
    ...(projection.activeTurnStatus ? { activeTurnStatus: projection.activeTurnStatus } : {}),
    ...(projection.activeTurnPhase ? { activeTurnPhase: projection.activeTurnPhase } : {}),
    ...(projection.activeTurnStartedAtMs !== undefined
      ? { activeTurnStartedAtMs: projection.activeTurnStartedAtMs }
      : {}),
  }
  const completedTurnIdentity = projection.lastCompletedTurn
    ? { lastCompletedTurn: projection.lastCompletedTurn }
    : {}
  const unreadIdleOutput = projection.unreadIdleOutput ? { unreadIdleOutput: true } : {}
  const promptCounts = {
    activePromptCount: projection.activePromptCount,
    ...(projection.activePromptCountExplicit ? { activePromptCountExplicit: true } : {}),
    queuedPromptCount: projection.queuedPromptCount,
    ...(projection.queuedPromptCountExplicit
      ? {
          queuedPromptCountExplicit: true,
        }
      : {}),
  }
  const busy = projection.busy
  const resolvedStatus = kernelAgentActivityProjectionResolvedStatus(projection)
  if (resolvedStatus === "error") {
    return {
      status: "error",
      promptStatus,
      busy: false,
      ...promptCounts,
      ...activeTurnIdentity,
      ...completedTurnIdentity,
      ...unreadIdleOutput,
    }
  }
  return {
    status: resolvedStatus,
    promptStatus,
    busy,
    ...promptCounts,
    ...activeTurnIdentity,
    ...completedTurnIdentity,
    ...unreadIdleOutput,
  }
}
