// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Single source of truth for workflow step names shown to a person across the canvas card,
// inspector heading, Alias field, and Prompt bar: person-given alias first, else the bound
// agent's name, never an internal kernel/agent/node ID.

const rawKernelIdPattern = /^(?:agent|session|room|node)-[0-9a-f]{8,}(?:-[0-9a-f]+)*$/i
const rawHexIdPattern = /^[0-9a-f]{12,}$/i

export type WorkflowNodeNameSource = {
  readonly id?: string | null
  readonly public_label?: string | null
  readonly name?: string | null
  readonly agent_id?: string | null
  readonly agentId?: string | null
}

/** True when a candidate string is empty, matches an internal ID of the step, or has a raw kernel ID shape. */
export function isInternalWorkflowName(
  value: string | null | undefined,
  knownIds: readonly (string | null | undefined)[] = [],
): boolean {
  const trimmed = value?.trim() ?? ""
  if (!trimmed) return true
  for (const id of knownIds) {
    if (id && trimmed === id.trim()) return true
  }
  return rawKernelIdPattern.test(trimmed) || rawHexIdPattern.test(trimmed)
}

/** The person-given alias for a workflow step, or empty string when none was set (or only an internal ID is present). */
export function workflowNodeCustomAlias(node: WorkflowNodeNameSource | null | undefined): string {
  if (!node) return ""
  const candidate = (node.public_label ?? node.name ?? "").trim()
  if (!candidate) return ""
  return isInternalWorkflowName(candidate, [node.id, node.agent_id, node.agentId]) ? "" : candidate
}

/** The bound agent's human name, or empty string when missing or only an internal ID. */
export function workflowNodeAgentName(
  agentName: string | null | undefined,
  agentId?: string | null,
): string {
  const trimmed = agentName?.trim() ?? ""
  return isInternalWorkflowName(trimmed, [agentId]) ? "" : trimmed
}

/** The display name shown for a workflow step: person-given alias, else agent name, else plain fallback. */
export function workflowNodeDisplayName(
  node: WorkflowNodeNameSource | null | undefined,
  agentName: string | null | undefined,
  fallback = "Agent",
): string {
  const custom = workflowNodeCustomAlias(node)
  if (custom) return custom
  const agent = workflowNodeAgentName(agentName, node?.agent_id ?? node?.agentId)
  if (agent) return agent
  return fallback
}
