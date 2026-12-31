// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

export interface ProviderRunUsageState {
  providerRun: Record<string, unknown> | null
  readonly providerRunUsageByAgentId: Map<string, Record<string, unknown>>
}

export function setTerminalProviderRunState(
  state: ProviderRunUsageState,
  providerRun: Record<string, unknown> | null,
): boolean {
  const changed = state.providerRun !== providerRun
  state.providerRun = providerRun
  const agentId = providerRunAgentId(providerRun)
  if (providerRun && agentId && providerRunHasUsage(providerRun)) {
    state.providerRunUsageByAgentId.set(agentId, providerRun)
  }
  return changed
}

function providerRunAgentId(providerRun: Record<string, unknown> | null): string | null {
  return stringField(providerRun, "agent_instance_id") ?? stringField(providerRun, "agent_id")
}

function providerRunHasUsage(providerRun: Record<string, unknown>): boolean {
  const usage = providerRun.usage
  return Boolean(usage && typeof usage === "object" && !Array.isArray(usage))
}

function stringField(record: Record<string, unknown> | null, field: string): string | null {
  const value = record?.[field]
  return typeof value === "string" && value.length > 0 ? value : null
}
