// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { publicationOptions } from "../room/workflow-publication.js"
import type { KernelId } from "../platform/kernel-link.js"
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

/** Protocol 1091: what the owner can let the agents of an address's visitors use. A new address allows nothing. */
export const visitorPermissions = ["change_files", "apps", "connectors", "mcp_servers", "browser", "vault", "other_rooms", "other_machines"] as const
export type VisitorPermission = typeof visitorPermissions[number]
/** The machine names only what it can keep to, so a switch that would do nothing is never shown. */
export type VisitorPermissions = Partial<Readonly<Record<VisitorPermission, boolean>>>

/** What an HTTP trigger allows its visitors' agents; nothing from a machine that has no such choice. Only `true` is on. */
export function readVisitorPermissions(value: unknown): VisitorPermissions | undefined {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined
  const known = visitorPermissions.filter(name => Object.hasOwn(value, name))
  return known.length ? Object.fromEntries(known.map(name => [name, (value as Record<string, unknown>)[name] === true])) : undefined
}

/** Changes only the one named, and is done only when the machine's own answer says so. */
export async function requestVisitorAccess(machine: { requestKernel(kernelId: KernelId, request: Record<string, unknown>): Promise<Record<string, unknown>> }, kernelId: KernelId, roomId: string, triggerId: string, permission: VisitorPermission, allowed: boolean): Promise<void> {
  const reply = await machine.requestKernel(kernelId, { UpdateAgentTrigger: { session_id: roomId, trigger_id: triggerId, visitor_access: { [permission]: allowed } } })
  const { trigger } = (reply.AgentTriggerUpdated ?? {}) as { trigger?: { source?: { visitor_access?: unknown } } }
  if (readVisitorPermissions(trigger?.source?.visitor_access)?.[permission] !== allowed) throw new Error("The machine did not confirm the change.")
}

/** Protocol 1096: whether anybody may use an HTTP trigger's agent in a browser, and the address for it. A machine that is not connected to Cloud has none. */
export type PublicAddress = { readonly open: boolean; readonly url?: string }

export function readPublicAddress(trigger: { readonly open_to_everybody?: unknown; readonly public_url?: unknown }): PublicAddress {
  const url = trigger.public_url
  return { open: trigger.open_to_everybody === true, ...(typeof url === "string" && /^https?:\/\//.test(url) ? { url } : {}) }
}

/** An older machine refuses the change, so the switch is not offered there. */
export function machineOpensAddresses(machine: { readonly connectivity: { readonly state: string; readonly protocol?: number | null }; readonly lastProtocol?: number | null } | null | undefined): boolean {
  return (machine?.connectivity.protocol ?? machine?.lastProtocol ?? 0) >= 1096
}

/** Done only when the machine's own answer says so; it asks Cloud for the address before it opens. */
export async function requestPublicAddress(machine: { requestKernel(kernelId: KernelId, request: Record<string, unknown>): Promise<Record<string, unknown>> }, kernelId: KernelId, roomId: string, triggerId: string, open: boolean): Promise<PublicAddress> {
  const reply = await machine.requestKernel(kernelId, { UpdateAgentTrigger: { session_id: roomId, trigger_id: triggerId, open_to_everybody: open } })
  const { trigger } = (reply.AgentTriggerUpdated ?? {}) as { trigger?: Record<string, unknown> }
  if (!trigger) throw new Error("The machine did not confirm the change.")
  const address = readPublicAddress(trigger)
  if (address.open !== open) throw new Error("The machine did not confirm the change.")
  return address
}

/** Protocol 1007: an agent schedule trigger with the Workflows panel's schedule; `maxRuns` undefined keeps the default. */
export function createAgentScheduleTriggerRequest(roomId: string, agentId: string, trigger: WorkflowScheduleTrigger, prompt: string,
  overlapPolicy: WorkflowScheduleOverlapPolicy, maxRuns?: number | null) {
  return { CreateAgentTrigger: { session_id: roomId, agent_id: agentId,
    source: { kind: "schedule", trigger, repeat: "every", overlap_policy: overlapPolicy, ...(maxRuns !== undefined ? { max_runs: maxRuns } : {}) },
    ...(prompt.trim() ? { prompt: prompt.trim() } : {}) } }
}
