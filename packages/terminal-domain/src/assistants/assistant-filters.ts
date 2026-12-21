// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The machine chip and search of the Assistants lists (the whole agents panel and the Assistants window): they load with those,
// not with the first paint.
import type { AgentsPanelChoice } from "../agents/agents-panel-view.js"
import type { KernelId } from "../platform/kernel-link.js"
import { sortAssistants, type PersonAssistantRow } from "./assistants.js"

export function offeredAssistantMachines(
  rows: readonly PersonAssistantRow[],
  knownMachines: readonly { readonly id: KernelId; readonly name: string }[] = [],
): readonly AgentsPanelChoice[] {
  const byId = new Map<string, string>()
  for (const machine of knownMachines) {
    const label = machine.name.trim() || machine.id
    byId.set(machine.id, label)
  }
  for (const row of rows) {
    if (!byId.has(row.kernel_id)) byId.set(row.kernel_id, row.machine.trim() || row.kernel_id)
  }
  return [...byId.entries()]
    .map(([value, label]) => ({ value, label }))
    .sort((a, b) => a.label.localeCompare(b.label, undefined, { sensitivity: "base" }))
}

export function filterAssistants(
  rows: readonly PersonAssistantRow[],
  options: { readonly machineId: string | null; readonly query: string },
): readonly PersonAssistantRow[] {
  const needle = options.query.trim().toLowerCase()
  const filtered = rows.filter(row => {
    if (options.machineId && row.kernel_id !== options.machineId) return false
    if (!needle) return true
    return row.name.toLowerCase().includes(needle) || row.machine.toLowerCase().includes(needle)
  })
  return sortAssistants(filtered)
}
