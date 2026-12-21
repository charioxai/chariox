// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  FreeformAgentRuntimeBadge,
  FreeformAgentSliceControls,
} from "../../terminal/runtime-state.js"
import {
  type AgentPromptScheduleState,
} from "../../terminal/agent-task-strip-state.js"

export type FreeformPaneShellState = {
  readonly hasOutput: boolean
  readonly emptyState: FreeformPaneEmptyState
  readonly tone: string
  readonly status: string
  readonly alias: string
  readonly agentRef: string
  readonly runtimeBadges?: readonly FreeformAgentRuntimeBadge[]
  readonly sliceControls?: FreeformAgentSliceControls | null
  readonly agentPromptSchedules?: readonly AgentPromptScheduleState[]
  readonly metaagentTask?: FreeformPaneShellMetaagentTask | null
  readonly logo: string
}

export type FreeformPaneEmptyState = "first-prompt" | "history-loading" | "prior-work" | "has-output" | "kernel-offline"

export function freeformPaneEmptyMessage(state: FreeformPaneEmptyState): string {
  if (state === "has-output") {
    return ""
  }
  if (state === "history-loading") {
    return "loading history…"
  }
  if (state === "kernel-offline") {
    return "machine offline, history unavailable"
  }
  return state === "prior-work" ? "previous activity unavailable" : "send your first prompt"
}

type FreeformPaneShellMetaagentTask = {
  readonly metaagentId: string
  readonly status: string
  readonly statusLabel: string
  readonly title: string
  readonly taskMarkdown: string
  readonly canPause: boolean
  readonly canResume: boolean
  readonly canAbort: boolean
}
