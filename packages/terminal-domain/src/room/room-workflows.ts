// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The workflows of a Room as the kernel last described them in the Room's state: a workflow canvas draws them on the first frame after
// a reload, and the Room's events keep them up to date in place.
import { defineResource, roomParams } from "../data/resource.js"
import { mergeValue } from "../data/merge.js"
import { isRecord, serializedSize, text, withoutSecretShapedFields } from "../data/sanitize.js"

/** The part of a Room's `SessionState.session` its workflow views draw. */
export type RoomWorkflowsSnapshot = Readonly<Record<string, unknown>> & { readonly id: string }

const keptFields = ["id", "alias", "agents", "workflows", "workflow_runs", "workflow_publications", "workflow_runtime_instances", "workflow_prompt_queues", "workflow_queued_prompts", "workflow_schedules", "workflow_watchdogs"]
/** Questions, grants and decisions are live authority: a remembered copy would offer an answer that may no longer be wanted. */
const liveAgentFields = new Set(["interactions", "pending_interactions", "banners", "decisions", "grants"])
const keptRuns = 20
const maxBytes = 512 * 1024

/** The remembered copy of a Room's workflows, or undefined when `session` is not a Room's state or does not fit. */
export function rememberedWorkflowsOf(session: unknown): RoomWorkflowsSnapshot | undefined {
  if (!isRecord(session) || text(session.id) === null || !Array.isArray(session.workflows)) return undefined
  const kept: Record<string, unknown> = {}
  for (let i = 0; i < keptFields.length; i += 1) {
    const field = keptFields[i]!
    const value = session[field]
    if (value !== undefined) kept[field] = value
  }
  if (Array.isArray(session.agents)) {
    const rawAgents = session.agents
    const agents: Record<string, unknown>[] = []
    for (let i = 0; i < rawAgents.length; i += 1) {
      const agent = rawAgents[i]
      if (!isRecord(agent)) continue
      const clean: Record<string, unknown> = {}
      for (const field in agent) {
        if (Object.prototype.hasOwnProperty.call(agent, field) && !liveAgentFields.has(field)) {
          clean[field] = agent[field]
        }
      }
      agents.push(clean)
    }
    kept.agents = agents
  }
  if (Array.isArray(session.workflow_runs)) {
    const rawRuns = session.workflow_runs
    const runs: Record<string, unknown>[] = []
    for (let i = 0; i < rawRuns.length; i += 1) {
      const run = rawRuns[i]
      if (isRecord(run)) runs.push(run)
    }
    runs.sort((a, b) => Number(b.created_at_ms ?? 0) - Number(a.created_at_ms ?? 0))
    if (runs.length > keptRuns) runs.length = keptRuns
    kept.workflow_runs = runs
  }
  const snapshot = withoutSecretShapedFields(kept) as RoomWorkflowsSnapshot
  return serializedSize(snapshot) <= maxBytes ? snapshot : undefined
}

export const roomWorkflowsResource = defineResource<RoomWorkflowsSnapshot, { readonly roomId: string }>({
  name: "room.workflows", scope: "room", params: roomParams, cache: "persist", maxBytes, limit: 30, schema: 1, revision: "session-events", feed: "room_view",
  owners: ["workflow", "room"],
  sanitize: rememberedWorkflowsOf, merge: mergeValue,
})
