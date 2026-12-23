// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { publicationOptions } from "../room/workflow-publication.js"
import type { WorkflowScheduleOverlapPolicy, WorkflowScheduleTrigger } from "@chariox/kernel-transport/workflow-requests"

/** The HTTP trigger fields of the Workflows panel, without the publication's name and trace exposure. */
export type HttpTriggerChoice = {
  readonly route: string
  readonly method: "GET" | "POST" | "GET_POST"
  readonly parser: "path_template" | "json" | "query_params" | "webhook"
  readonly mode: "sync" | "async"
  readonly inputSchema: unknown | null
  readonly syncTimeoutMs: number | null
  readonly pollMs: number | null
}

/** Protocol 1007: an agent HTTP trigger built from the same options as a workflow HTTP trigger. */
export function createAgentHttpTriggerRequest(roomId: string, agentId: string, choice: HttpTriggerChoice) {
  const options = publicationOptions({ type: "human_http", queueRef: "", alias: "", route: choice.route, humanMethod: choice.method, humanParser: choice.parser,
    humanMode: choice.mode, inputSchema: choice.inputSchema, traceExposure: null, syncTimeoutMs: choice.syncTimeoutMs, pollMs: choice.pollMs })
  return { CreateAgentTrigger: { session_id: roomId, agent_id: agentId, source: {
    kind: "http", route: options.route, methods: options.methods, parser: options.parser, mode: options.mode,
    ...(options.inputSchema != null ? { input_schema: options.inputSchema } : {}),
    // Timeout and poll belong to a sync response only.
    ...(choice.mode === "sync" && options.syncTimeoutMs != null ? { sync_timeout_ms: options.syncTimeoutMs } : {}),
    ...(choice.mode === "sync" && options.pollMs != null ? { poll_ms: options.pollMs } : {}),
  } } }
}

/** Protocol 1079: whether visitors of this agent's address are answered, and if not why. */
export function readAgentVisitorAccessRequest(roomId: string, agentId: string) {
  return { ReadAgentVisitorAccess: { session_id: roomId, agent_id: agentId } }
}

/** Protocol 1007: an agent schedule trigger with the Workflows panel's schedule; `maxRuns` undefined keeps the default. */
export function createAgentScheduleTriggerRequest(roomId: string, agentId: string, trigger: WorkflowScheduleTrigger, prompt: string,
  overlapPolicy: WorkflowScheduleOverlapPolicy, maxRuns?: number | null) {
  return { CreateAgentTrigger: { session_id: roomId, agent_id: agentId,
    source: { kind: "schedule", trigger, repeat: "every", overlap_policy: overlapPolicy, ...(maxRuns !== undefined ? { max_runs: maxRuns } : {}) },
    ...(prompt.trim() ? { prompt: prompt.trim() } : {}) } }
}
