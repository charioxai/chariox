import type {
  RuntimeSession,
  WorkspaceLiveSyncStatus,
} from "./kernel-types.js"
import {
  sessionStatusMode,
  type SessionStatusMode,
} from "./session-runtime-status.js"
import { workspaceLiveSyncFooterSummary } from "./shell-workspace-format.js"

export type SessionChromeProjection = {
  readonly sessionStatusMode: SessionStatusMode
  readonly footerHint: string
}

export function sessionChromeProjection(options: {
  readonly daemonDisconnected: boolean
  readonly working: boolean
  readonly hasActiveTurnWork: boolean
  readonly submitting: boolean
  readonly queueDepth: number
  readonly fatalError: string | null
  readonly activePromptId: string | null
  readonly statusLine: string
}): SessionChromeProjection {
  return {
    sessionStatusMode: sessionStatusMode({
      daemonDisconnected: options.daemonDisconnected,
      working: options.working,
      hasActiveTurnWork: options.hasActiveTurnWork,
      submitting: options.submitting,
      queueDepth: options.queueDepth,
    }),
    footerHint: sessionFooterHint({
      fatalError: options.fatalError,
      activePromptId: options.activePromptId,
      queueDepth: options.queueDepth,
      statusLine: options.statusLine,
    }),
  }
}

function nonNegativeInt(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? Math.trunc(value) : 0
}

export function sessionFooterHint(options: {
  readonly fatalError: string | null
  readonly activePromptId: string | null
  readonly queueDepth: number
  readonly statusLine: string
}): string {
  const queueDepth = nonNegativeInt(options.queueDepth)
  if (options.fatalError) {
    return options.fatalError
  }
  if (options.activePromptId) {
    return queueDepth > 0
      ? `Processing ${options.activePromptId}; ${queueDepth} queued.`
      : `Processing ${options.activePromptId}.`
  }
  if (queueDepth > 0) {
    return `${queueDepth} queued prompt${queueDepth === 1 ? "" : "s"}.`
  }
  return options.statusLine
}

export function sessionAttachedFooterSummary(options: {
  readonly session: RuntimeSession
  readonly connectedClientCount: number
  readonly multiAgentMode: boolean
  readonly sessionStatusMode: SessionStatusMode
  readonly hotkeyToggleLabel: string
  readonly workspaceLiveSyncStatus?: WorkspaceLiveSyncStatus | null
}): string {
  const connectedClientCount = nonNegativeInt(options.connectedClientCount)
  const navigationInfo = options.multiAgentMode ? " • Tab cycles focus • Ctrl+P opens workflow" : ""
  const agentInfo = sessionVisibleAgentSummary(options.session)
  const workspaceLiveSyncInfo = options.workspaceLiveSyncStatus
    ? ` • ${workspaceLiveSyncFooterSummary(options.workspaceLiveSyncStatus)}`
    : ""

  return `Session ${options.session.alias ?? options.session.id} • ${connectedClientCount} ${connectedClientCount === 1 ? "CLI" : "CLIs"} connected • ${agentInfo}${workspaceLiveSyncInfo}${options.sessionStatusMode === "working" ? " • Ctrl+C to stop" : ""}${navigationInfo} • ${options.hotkeyToggleLabel} hotkeys`
}

export function sessionVisibleAgentSummary(session: RuntimeSession): string {
  const counts = session.collaboration_agent_counts
  const fallbackAgents = Array.isArray(session.agents) ? session.agents.length : 0
  const visibleCount = counts?.owned_agent_count !== undefined
    ? nonNegativeInt(counts.owned_agent_count)
    : fallbackAgents
  const otherCount = nonNegativeInt(counts?.other_user_agent_count)
  const collaboratorCount = nonNegativeInt(counts?.collaborator_count)
  const ownLabel = `${visibleCount} visible ${visibleCount === 1 ? "agent" : "agents"}`
  const parts = [ownLabel]

  if (otherCount > 0) {
    parts.push(`${otherCount} collaborator ${otherCount === 1 ? "agent" : "agents"}`)
  }
  if (collaboratorCount > 0) {
    parts.push(`${collaboratorCount} ${collaboratorCount === 1 ? "collaborator" : "collaborators"}`)
  }

  return parts.join(" • ")
}
