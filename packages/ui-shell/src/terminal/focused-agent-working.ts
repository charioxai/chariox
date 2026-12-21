// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  deriveTerminalAgentActivity,
  terminalAgentActivityIsBusy,
} from "../terminal-agent-activity.js"
import type {
  TerminalAgentStatus,
  TerminalRuntimeState,
} from "./runtime-state.js"

type TerminalFocusedAgentWorkingInput = {
  readonly targetAgentId: string | null | undefined
  readonly agents: ReadonlyMap<string, TerminalAgentWorkState>
  readonly activitySession?: Record<string, unknown> | null
  readonly useProjectedActivity?: boolean
}

type TerminalAgentWorkState = {
  readonly status: TerminalAgentStatus
  readonly activePromptCount?: number | null
  readonly activePromptCountExplicit?: boolean | null
  readonly queuedPromptCount?: number | null
}

export function terminalAgentHasActiveTurnWork(agent: TerminalAgentWorkState | null | undefined): boolean {
  const activePromptCount = finiteCount(agent?.activePromptCount)
  const queuedPromptCount = finiteCount(agent?.queuedPromptCount)
  if (agent?.activePromptCountExplicit === true && activePromptCount !== null) {
    return activePromptCount > 0
  }
  if (activePromptCount !== null && activePromptCount > 0) {
    return true
  }
  if (activePromptCount === 0 && (queuedPromptCount ?? 0) > 0) {
    return false
  }
  return agent?.status === "WORKING"
}

export function terminalFocusedAgentWorking(input: TerminalFocusedAgentWorkingInput): boolean {
  const targetAgentId = input.targetAgentId
  if (!targetAgentId) {
    return false
  }
  if (input.useProjectedActivity && input.activitySession) {
    return terminalAgentActivityIsBusy(deriveTerminalAgentActivity(input.activitySession, targetAgentId))
  }
  return terminalAgentHasActiveTurnWork(input.agents.get(targetAgentId))
}

export function updateTerminalFocusedAgentWorkingState(
  state: Pick<TerminalRuntimeState, "focusedAgentWorking">,
  input: TerminalFocusedAgentWorkingInput,
): boolean {
  const focusedAgentWorking = terminalFocusedAgentWorking(input)
  const changed = state.focusedAgentWorking !== focusedAgentWorking
  state.focusedAgentWorking = focusedAgentWorking
  return changed
}

function finiteCount(value: number | null | undefined): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null
}
