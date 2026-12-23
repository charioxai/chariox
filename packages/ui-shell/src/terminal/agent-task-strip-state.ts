// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { RuntimeSessionSummary } from "@chariox/kernel-transport/runtime-types"

export type AgentPromptScheduleState = {
  readonly id: string
  readonly kind: "wait-in" | "wait-every"
  readonly title: string
  readonly prompt: string
  readonly nextRunAtMs: number
  readonly intervalSeconds: number
  readonly lastError: string | null
}

export function agentPromptSchedulesForAgent(
  session: RuntimeSessionSummary | null | undefined,
  agentId: string,
): readonly AgentPromptScheduleState[] {
  return (session?.agent_prompt_schedules ?? [])
    .filter((schedule) => schedule.agent_id === agentId)
    .map((schedule) => ({
      id: schedule.id,
      kind: schedule.kind === "recurring" ? "wait-every" as const : "wait-in" as const,
      title: scheduleTitle(schedule.interval_seconds, schedule.prompt),
      prompt: schedule.prompt,
      nextRunAtMs: schedule.next_run_at_ms,
      intervalSeconds: schedule.interval_seconds,
      lastError: schedule.last_error?.trim() || null,
    }))
    .sort((left, right) => compareTimestamps(left.nextRunAtMs, right.nextRunAtMs) || left.id.localeCompare(right.id))
}

type QueuedSessionTaskState = {
  readonly id: string
  readonly kind: "meta"
  readonly title: string
  readonly createdAtMs: number
}

export function queuedSessionTasksForAgent(session: RuntimeSessionSummary | null | undefined, agentId: string): readonly QueuedSessionTaskState[] {
  return (session?.queued_metaagent_tasks ?? [])
    .filter(task => task.metaagent_id === agentId)
    .map(task => ({ id: task.id, kind: "meta" as const, title: firstLine(task.task_markdown) || "Meta task", createdAtMs: task.created_at_ms ?? 0 }))
    .sort((left, right) => compareTimestamps(left.createdAtMs, right.createdAtMs) || left.id.localeCompare(right.id))
}

function compareTimestamps(left: number, right: number): number {
  const leftVal = Number.isFinite(left) ? left : Number.POSITIVE_INFINITY
  const rightVal = Number.isFinite(right) ? right : Number.POSITIVE_INFINITY
  if (leftVal === rightVal) return 0
  return leftVal - rightVal
}

function firstLine(value: string | null | undefined): string {
  if (!value) return ""
  for (const line of value.split(/\r?\n/)) {
    const trimmed = line.trim()
    if (trimmed) return trimmed
  }
  return ""
}

function scheduleTitle(intervalSeconds: number, prompt: string): string {
  const summary = firstLine(prompt) || "Continue from where you left off."
  if (!Number.isFinite(intervalSeconds) || intervalSeconds <= 0) return summary
  const interval = intervalSeconds % 60 === 0
    ? `${intervalSeconds / 60}m`
    : `${intervalSeconds}s`
  return `${interval} · ${summary}`
}
