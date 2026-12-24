// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the agents panel lists: the person's agents narrowed by the filters and the search, in sections by the chosen grouping.
// Rows keep the aggregator's stable order inside every section; a report never moves an agent within its section.
import type { KernelId } from "../platform/kernel-link.js"
import { agentsPanelStatusOrder, placeKey, type AgentsPanelFilters, type AgentsPanelGroup } from "./agents-panel-state.js"
import { agentsSearchMinLength, type AgentSearchHit } from "./agents-search.js"
import { personAgentKey, type PersonAgentRow, type PersonAgents, type PersonAgentStatus } from "./person-agents.js"

export interface AgentsPanelRow {
  readonly row: PersonAgentRow
  /** The newest conversation line that holds the search text, when the search found one. */
  readonly hit: AgentSearchHit | null
}

export interface AgentsPanelRoomRef { readonly kernel_id: KernelId; readonly room_id: string; readonly name: string }
export interface AgentsPanelProjectRef { readonly kernel_id: KernelId; readonly project_id: string; readonly name: string }

export interface AgentsPanelSection {
  readonly key: string
  readonly label: string
  readonly rows: readonly AgentsPanelRow[]
  /** Grouped by Room: the Room, so its header opens it and carries the Room's actions. */
  readonly room?: AgentsPanelRoomRef
  /** Grouped by Project: the Project, so its header opens it and carries its star. */
  readonly project?: AgentsPanelProjectRef
  /** The Hidden section folds. */
  readonly hidden?: true
}

export interface AgentsPanelChoice { readonly value: string; readonly label: string }

export interface AgentsPanelView {
  readonly sections: readonly AgentsPanelSection[]
  /** Why nothing is listed: no agents at all, none in the filters, or none matching the search. */
  readonly empty: "none" | "filters" | "search" | null
  /** What each filter offers: a machine narrows the Projects and Rooms, a Project narrows the Rooms. */
  readonly offered: { readonly machines: readonly AgentsPanelChoice[]; readonly projects: readonly AgentsPanelChoice[]; readonly rooms: readonly AgentsPanelChoice[] }
  /** Which location parts a row still names: a part leaves when the filters narrow it to one value, or when it names the sections. */
  readonly show: { readonly machine: boolean; readonly project: boolean; readonly room: boolean }
}

const statusLabel: Record<PersonAgentStatus, string> = { working: "Working", waiting: "Waiting", blocked: "Blocked", done: "Done", idle: "Idle" }

/** Where a row lives, as the filters name places. */
const machineOf = (row: PersonAgentRow) => placeKey.machine(row)
const projectOf = (row: PersonAgentRow) => row.project ? placeKey.project(row, row.project.id) : null
const roomOf = (row: PersonAgentRow) => placeKey.room(row)

/** The newest hit of each agent, over every machine's answer. */
export function hitsByAgent(answers: readonly { readonly kernel: KernelId; readonly hits: readonly AgentSearchHit[] }[]): ReadonlyMap<string, AgentSearchHit> {
  const newest = new Map<string, AgentSearchHit>()
  for (const { kernel, hits } of answers) for (const hit of hits) {
    const key = personAgentKey({ kernel_id: kernel, room_id: hit.room_id, agent_id: hit.agent_id })
    const known = newest.get(key)
    if (!known || hit.timestamp_ms > known.timestamp_ms) newest.set(key, hit)
  }
  return newest
}

/** The filters with every choice that no longer narrows anything left out (a Room of a machine no longer chosen). */
export function narrowFilters(agents: PersonAgents, filters: AgentsPanelFilters): AgentsPanelFilters {
  const projectsLeft = new Set(offeredBy(agents, { ...filters, projects: [], rooms: [] }).projects.map(choice => choice.value))
  const projects = filters.projects.filter(key => projectsLeft.has(key))
  const roomsLeft = new Set(offeredBy(agents, { ...filters, projects, rooms: [] }).rooms.map(choice => choice.value))
  return { machines: filters.machines, projects, rooms: filters.rooms.filter(key => roomsLeft.has(key)) }
}

type Place = PersonAgents["groups"]["rooms"][number]
/** The places the machine and Project filters leave: a machine narrows the Projects and Rooms, a Project narrows the Rooms. */
const placesIn = (agents: PersonAgents, filters: AgentsPanelFilters, machineSet?: ReadonlySet<string> | null, projectSet?: ReadonlySet<string> | null) => {
  const machines = machineSet !== undefined ? machineSet : (filters.machines.length > 0 ? new Set(filters.machines) : null)
  const projects = projectSet !== undefined ? projectSet : (filters.projects.length > 0 ? new Set(filters.projects) : null)
  const onMachine = (kernel: KernelId) => !machines || machines.has(kernel as string)
  const inProject = (room: Place) => !projects || (room.project_id !== null && projects.has(placeKey.project(room, room.project_id)))
  return {
    projects: machines ? agents.groups.projects.filter(project => onMachine(project.kernel_id)) : agents.groups.projects,
    rooms: machines || projects ? agents.groups.rooms.filter(room => onMachine(room.kernel_id) && inProject(room)) : agents.groups.rooms,
  }
}

function offeredFromPlaces(agents: PersonAgents, places: ReturnType<typeof placesIn>) {
  return {
    machines: agents.groups.machines.map(machine => ({ value: machine.id as string, label: machine.name })),
    projects: places.projects.map(project => ({ value: placeKey.project({ kernel_id: project.kernel_id }, project.id), label: project.name })),
    rooms: places.rooms.map(room => ({ value: placeKey.room({ kernel_id: room.kernel_id, room_id: room.room_id }), label: room.name })),
  }
}

function offeredBy(agents: PersonAgents, filters: AgentsPanelFilters) {
  return offeredFromPlaces(agents, placesIn(agents, filters))
}

export function agentsPanelView(agents: PersonAgents, filters: AgentsPanelFilters, group: AgentsPanelGroup, search: { readonly query: string; readonly hits: ReadonlyMap<string, AgentSearchHit> }): AgentsPanelView {
  const machineSet = filters.machines.length > 0 ? new Set(filters.machines) : null
  const projectSet = filters.projects.length > 0 ? new Set(filters.projects) : null
  const roomSet = filters.rooms.length > 0 ? new Set(filters.rooms) : null
  const places = placesIn(agents, filters, machineSet, projectSet)
  const offered = offeredFromPlaces(agents, places)
  const inFilter = machineSet || projectSet || roomSet
    ? agents.rows.filter(row => {
      if (machineSet && !machineSet.has(machineOf(row))) return false
      if (projectSet) {
        const proj = projectOf(row)
        if (proj === null || !projectSet.has(proj)) return false
      }
      if (roomSet && !roomSet.has(roomOf(row))) return false
      return true
    })
    : agents.rows
  const query = search.query.trim().toLowerCase()
  const rows: AgentsPanelRow[] = []
  for (const row of inFilter) {
    if (!query) { rows.push({ row, hit: null }); continue }
    const hit = query.length >= agentsSearchMinLength ? search.hits.get(personAgentKey(row)) ?? null : null
    const named = row.name.toLowerCase().includes(query) || row.room_name.toLowerCase().includes(query)
    if (named || hit) rows.push({ row, hit })
  }
  const machineDistinct = group !== "machine" ? new Set<string>() : null
  const projectDistinct = group !== "project" ? new Set<string | null>() : null
  const roomDistinct = group !== "room" ? new Set<string>() : null
  for (const row of inFilter) {
    if (machineDistinct && machineDistinct.size <= 1) machineDistinct.add(machineOf(row))
    if (projectDistinct && projectDistinct.size <= 1) projectDistinct.add(projectOf(row))
    if (roomDistinct && roomDistinct.size <= 1) roomDistinct.add(roomOf(row))
    if ((!machineDistinct || machineDistinct.size > 1) && (!projectDistinct || projectDistinct.size > 1) && (!roomDistinct || roomDistinct.size > 1)) break
  }
  const show = {
    machine: (machineDistinct?.size ?? 0) > 1,
    project: (projectDistinct?.size ?? 0) > 1,
    room: (roomDistinct?.size ?? 0) > 1,
  }
  const visible: AgentsPanelRow[] = []
  const hidden: AgentsPanelRow[] = []
  for (const entry of rows) {
    if (entry.row.hidden) hidden.push(entry)
    else visible.push(entry)
  }
  const sections: AgentsPanelSection[] = []
  // Grouped by Room or Project, every place the filters leave keeps its header, agents or not (not while searching).
  const keep = (key: string, of: "room" | "project") => !query && (of === "room" ? !roomSet || roomSet.has(key) : !roomSet && (!projectSet || projectSet.has(key)))
  if (group === "status") {
    const byStatus = new Map<PersonAgentStatus, AgentsPanelRow[]>()
    const unreachableRows: AgentsPanelRow[] = []
    for (const entry of visible) {
      if (entry.row.unreachable) {
        unreachableRows.push(entry)
        continue
      }
      const bucket = byStatus.get(entry.row.status)
      if (bucket) bucket.push(entry)
      else byStatus.set(entry.row.status, [entry])
    }
    for (const status of agentsPanelStatusOrder) {
      const inSection = byStatus.get(status)
      if (inSection?.length) sections.push({ key: status, label: statusLabel[status], rows: inSection })
    }
    if (unreachableRows.length) sections.push({ key: "unreachable", label: "Offline", rows: unreachableRows })
  } else {
    const headers: readonly { readonly key: string; readonly label: string; readonly kept: boolean; readonly room?: AgentsPanelRoomRef; readonly project?: AgentsPanelProjectRef }[] = group === "room"
      ? places.rooms.map(room => { const key = placeKey.room(room); return { key, label: room.name, kept: keep(key, "room"), room: { kernel_id: room.kernel_id, room_id: room.room_id, name: room.name } } })
      : group === "project" ? [...places.projects.map(project => { const key = placeKey.project(project, project.id); return { key, label: project.name, kept: keep(key, "project"), project: { kernel_id: project.kernel_id, project_id: project.id, name: project.name } } }), { key: "", label: "No Project", kept: false }]
      : agents.groups.machines.map(machine => ({ key: machine.id as string, label: machine.name, kept: false }))
    const keyOf = (row: PersonAgentRow) => group === "room" ? roomOf(row) : group === "project" ? projectOf(row) ?? "" : machineOf(row)
    const bySection = new Map<string, AgentsPanelRow[]>()
    for (const entry of visible) {
      const key = keyOf(entry.row)
      const bucket = bySection.get(key)
      if (bucket) bucket.push(entry)
      else bySection.set(key, [entry])
    }
    for (const place of headers) {
      const inSection = bySection.get(place.key) ?? []
      if (inSection.length || place.kept) sections.push({ key: place.key || "no-project", label: place.label, rows: inSection, ...(place.room ? { room: place.room } : {}), ...(place.project ? { project: place.project } : {}) })
    }
  }
  if (hidden.length) sections.push({ key: "hidden", label: "Hidden", rows: hidden, hidden: true })
  const empty = sections.length > 0 ? null : agents.rows.length === 0 ? "none" : inFilter.length === 0 ? "filters" : rows.length === 0 ? "search" : null
  return { sections, empty, offered, show }
}
