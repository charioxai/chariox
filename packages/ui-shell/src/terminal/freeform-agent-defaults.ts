// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const defaultFreeformProvider = "codex"
// the kernel catalog owns model defaults.
export const defaultFreeformModel = ""
export const freeformVariants = ["default", "low", "medium", "high", "xhigh"] as const
export const freeformModes = ["build", "plan"] as const
export const freeformPermissions = ["yolo", "required"] as const

type FreeformAgentIdentity = {
  readonly id?: string | null
  readonly agentRef?: string | null
  readonly alias?: string | null
}

export function defaultFreeformAgentAlias(index: number): string {
  return `agent-${index + 1}`
}

export function defaultFreeformAgentAliasForCount(countBeforeCreate: number): string | null {
  return Number.isSafeInteger(countBeforeCreate) && countBeforeCreate >= 0
    ? defaultFreeformAgentAlias(countBeforeCreate)
    : null
}

export function nextFreeformAgentAlias(
  countBeforeCreate: number,
  agents: readonly FreeformAgentIdentity[],
): string | null {
  if (!Number.isSafeInteger(countBeforeCreate) || countBeforeCreate < 0) return null
  const occupied = new Set(agents.flatMap((agent) => [agent.id, agent.agentRef, agent.alias])
    .flatMap((value) => typeof value === "string" && value.trim() ? [value.trim().toLowerCase()] : []))
  let remainingFreeAliases = Math.max(0, countBeforeCreate - agents.length)
  for (let index = agents.length; index < Number.MAX_SAFE_INTEGER; index += 1) {
    const candidate = defaultFreeformAgentAlias(index)
    if (occupied.has(candidate.toLowerCase())) continue
    if (remainingFreeAliases === 0) return candidate
    remainingFreeAliases -= 1
  }
  return null
}
