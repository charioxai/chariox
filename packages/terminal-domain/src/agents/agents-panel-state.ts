// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the agents panel remembers of its list for the person: the filters and the grouping, in the person document's layout section of the
// device kind (`panelFilters`, `panelGrouping`). Where the panel sits (open, pinned, its width) is the shell's; the search and the open
// menus start empty.
import type { ResolvedPersonDoc } from "@chariox/kernel-client/person-doc"

import type { PersonAgentRow, PersonAgentStatus } from "./person-agents.js"

export type AgentsPanelGroup = "status" | "room" | "project" | "machine"
export const agentsPanelGroups: readonly AgentsPanelGroup[] = ["status", "room", "project", "machine"]

/** Each list holds the chosen places' keys (`placeKey`); an empty list is "All". */
export interface AgentsPanelFilters {
  readonly machines: readonly string[]
  readonly projects: readonly string[]
  readonly rooms: readonly string[]
}

export interface AgentsPanelChoices {
  readonly filters: AgentsPanelFilters
  readonly group: AgentsPanelGroup
}

export const noAgentsPanelFilters: AgentsPanelFilters = { machines: [], projects: [], rooms: [] }
export const defaultAgentsPanelChoices: AgentsPanelChoices = { filters: noAgentsPanelFilters, group: "status" }

/** A place's key: machines by kernel, projects and Rooms by kernel and id (two machines may hold Projects of the same id). */
export const placeKey = {
  machine: (row: Pick<PersonAgentRow, "kernel_id">) => row.kernel_id as string,
  project: (row: Pick<PersonAgentRow, "kernel_id">, projectId: string) => `${row.kernel_id}/${projectId}`,
  room: (row: Pick<PersonAgentRow, "kernel_id" | "room_id">) => `${row.kernel_id}/${row.room_id}`,
}

const strings = (value: unknown): readonly string[] | null => Array.isArray(value) && value.length <= 200 && value.every(each => typeof each === "string") ? value : null

/** The filters and grouping a layout section holds; a field that is absent, or not one the panel knows (merged from another copy), is the default. */
export function agentsPanelChoicesOf(section: ResolvedPersonDoc["layout"]["desktop"] | null): AgentsPanelChoices {
  const group = section?.panelGrouping, filters = section?.panelFilters as Record<string, unknown> | null | undefined
  const machines = strings(filters?.machines), projects = strings(filters?.projects), rooms = strings(filters?.rooms)
  return {
    group: agentsPanelGroups.includes(group as AgentsPanelGroup) ? group as AgentsPanelGroup : defaultAgentsPanelChoices.group,
    filters: machines && projects && rooms ? { machines, projects, rooms } : noAgentsPanelFilters,
  }
}

/** The panel's sections when grouped by status, in order; Blocked sits last below Idle, and hidden agents get their own folded section after. */
export const agentsPanelStatusOrder: readonly PersonAgentStatus[] = ["working", "waiting", "done", "idle", "blocked"]

/** Which status groups the person collapsed in this layout section; unknown values are ignored. */
export function agentsPanelCollapsedStatusesOf(section: ResolvedPersonDoc["layout"]["desktop"] | null): readonly PersonAgentStatus[] {
  const raw = section?.panelCollapsedStatuses
  if (!Array.isArray(raw)) return []
  const allowed = new Set<string>(agentsPanelStatusOrder)
  const seen = new Set<PersonAgentStatus>()
  for (const entry of raw) {
    if (typeof entry === "string" && allowed.has(entry)) seen.add(entry as PersonAgentStatus)
  }
  return agentsPanelStatusOrder.filter(status => seen.has(status))
}
