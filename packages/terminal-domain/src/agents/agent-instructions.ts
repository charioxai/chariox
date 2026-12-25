// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// One agent's lasting instructions (row 1710), as its machine stores them: the text and who changed it last.
import { updateAgentConfigRequest } from "@chariox/kernel-transport/agent-configuration"
import { defineResource } from "../data/resource.js"
import { isRecord, withoutSecretShapedFields } from "../data/sanitize.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { AgentRef } from "../prompt-target.js"

export const agentInstructionsMinimumProtocolVersion = 1090
/** The machine refuses a longer text; the editor counts the same bytes. */
export const agentInstructionsMaxBytes = 8 * 1024

export type AgentInstructionsAuthor =
  | { readonly kind: "person" }
  | { readonly kind: "agent"; readonly agent_id: string; readonly name: string }
  | { readonly kind: "external_agent" }

/** `changed` is null for an agent that never had instructions. */
export interface AgentInstructions {
  readonly text: string
  readonly changed: { readonly atMs: number; readonly by: AgentInstructionsAuthor } | null
}

const object = (value: unknown): Record<string, unknown> | null => typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : null

function readAuthor(value: unknown): AgentInstructionsAuthor | undefined {
  const row = object(value)
  if (row?.kind === "person" || row?.kind === "external_agent") return { kind: row.kind }
  if (row?.kind === "agent" && typeof row.agent_id === "string" && typeof row.name === "string") return { kind: "agent", agent_id: row.agent_id, name: row.name }
  return undefined
}

/** What `AgentSettings` says about the instructions, or undefined for an answer that is not this agent's settings. */
export function readAgentInstructions(reply: Record<string, unknown>, agentId: string): AgentInstructions | undefined {
  const agent = object(object(reply.AgentSettings)?.agent)
  if (agent?.id !== agentId) return undefined
  if (agent.instructions === undefined || agent.instructions === null) return { text: "", changed: null }
  const row = object(agent.instructions), by = readAuthor(row?.changed_by)
  if (typeof row?.text !== "string" || typeof row.changed_at_ms !== "number" || !by) return undefined
  return { text: row.text, changed: { atMs: row.changed_at_ms, by } }
}

/** Kept in memory only: the text is the person's, and the machine answers at once. */
export const agentInstructionsResource = defineResource<AgentInstructions, { readonly sessionId: string; readonly agentId: string }>({
  name: "agent.instructions", scope: "room", params: { encode: params => JSON.stringify([params.sessionId, params.agentId]) },
  cache: "memory", maxBytes: 64 * 1024, limit: 50, schema: 1, revision: "kernel-request", feed: null, owners: ["room"],
  sanitize: value => isRecord(value) && typeof value.text === "string" && (value.changed === null || isRecord(value.changed)) ? withoutSecretShapedFields(value) as unknown as AgentInstructions : undefined, merge: (_previous, next) => next,
})

type Machine = { requestKernel(kernelId: KernelId, request: Record<string, unknown>): Promise<Record<string, unknown>> }

export async function loadAgentInstructions(machine: Machine, agent: AgentRef): Promise<AgentInstructions> {
  const reply = await machine.requestKernel(agent.kernelId, { GetAgentSettings: { session_id: agent.sessionId, agent: agent.agentId } })
  const instructions = readAgentInstructions(reply, agent.agentId)
  if (!instructions) throw new Error("The machine did not answer with this agent’s instructions.")
  return instructions
}

/** Stores the whole text; an empty one removes the instructions. */
export async function saveAgentInstructions(machine: Machine, agent: AgentRef, text: string): Promise<AgentInstructions> {
  const reply = await machine.requestKernel(agent.kernelId, updateAgentConfigRequest({ sessionId: agent.sessionId, agentId: agent.agentId, instructions: text }))
  if (!reply.AgentConfigUpdated) throw new Error("The machine did not confirm the instructions.")
  return loadAgentInstructions(machine, agent)
}

export const agentInstructionsBytes = (text: string): number => new TextEncoder().encode(text.trim()).length
