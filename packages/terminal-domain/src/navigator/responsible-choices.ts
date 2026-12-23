// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The responsible picker's list: machines > projects > Rooms > agents, built from the stores the Sidebar reads.
import type { KernelId } from "../platform/kernel-link.js"
import type { WorkflowResponsible } from "../room/workflow-responsible.js"
import { kernelChoices, listedKernels, type KernelsState } from "./kernels-store.js"
import { roomsOf, type RoomsState } from "./rooms-store.js"

export interface ResponsibleAgent { readonly id: string; readonly name: string }
export interface ResponsibleRoom {
  readonly id: string
  readonly title: string
  readonly lastActiveMs: number
  readonly open: boolean
  readonly agents: readonly ResponsibleAgent[]
}
export interface ResponsibleProject {
  /** Pages the project's Rooms: `ResponsiblePaging.extra` is keyed by it. */
  readonly key: string
  /** Null for the Rooms that belong to no project. */
  readonly id: string | null
  readonly name: string
  readonly rooms: readonly ResponsibleRoom[]
  /** Rooms behind `Show older`. */
  readonly older: number
}
export interface ResponsibleMachine {
  readonly kernelId: KernelId
  readonly name: string
  readonly thisMachine: boolean
  readonly projects: readonly ResponsibleProject[]
}
export interface ResponsibleChoices {
  /** The `You` row: shown unless a search leaves it out. */
  readonly you: boolean
  readonly machines: readonly ResponsibleMachine[]
}
/** What the person opened in the picker: more Rooms of a project, Rooms flipped from their default open state. */
export interface ResponsiblePaging {
  readonly extra: Readonly<Record<string, number>>
  readonly flipped: readonly string[]
}

const youName = "You"
const noProjectName = "No project"
export const noResponsiblePaging: ResponsiblePaging = { extra: {}, flipped: [] }
export const roomsPerProject = 5
export const olderRoomsStep = 10
export const projectKey = (kernelId: string, projectId: string | null) => `${kernelId}/${projectId ?? ""}`
export const roomKey = (kernelId: string, roomId: string) => `${kernelId}/${roomId}`

let nameCollator: Intl.Collator | null = null
const compareNames = (left: string, right: string) => {
  nameCollator ??= new Intl.Collator(undefined, { sensitivity: "base" })
  return nameCollator.compare(left, right)
}

/**
 * The picker's rows. Only machines the central connection status lists are offered (an offline or unreachable machine is not;
 * a reconnecting one is), and only top-level agents of live Rooms. A search flattens the list: every match is open and nothing is paged.
 */
export function responsibleChoices(rooms: RoomsState, kernels: KernelsState, home: KernelId | null, search: string, paging: ResponsiblePaging): ResponsibleChoices {
  const words = search.toLowerCase().split(/\s+/).filter(Boolean)
  const flat = words.length > 0
  const matches = (...names: readonly string[]) => {
    if (!flat) return true
    const haystack = names.join(" ").toLowerCase()
    return words.every(word => haystack.includes(word))
  }
  const flipped = paging.flipped.length > 0 ? new Set(paging.flipped) : null
  const machines = listedKernels(kernelChoices(kernels)).flatMap((kernel): ResponsibleMachine[] => {
    const listed = roomsOf(rooms, kernel.id)
    const projectNames = new Map<string, string>()
    for (const { id, name } of listed.projects) {
      if (!projectNames.has(id)) projectNames.set(id, name)
    }
    const rows: { readonly room: typeof listed.rooms[number]; readonly projectId: string | null; readonly agents: readonly ResponsibleAgent[] }[] = []
    for (const room of listed.rooms) {
      const projectId = room.projectId !== null && projectNames.has(room.projectId) ? room.projectId : null
      const groupName = (projectId !== null ? projectNames.get(projectId) : undefined) ?? noProjectName
      const agents = flat ? room.agents.filter(agent => matches(kernel.name, groupName, room.title, agent.name)) : room.agents
      if (agents.length > 0) rows.push({ room, projectId, agents })
    }
    if (rows.length === 0) return []
    rows.sort((left, right) => right.room.lastActiveMs - left.room.lastActiveMs || left.room.id.localeCompare(right.room.id))
    const groups = new Map<string | null, (typeof rows)[number][]>()
    for (const row of rows) {
      let group = groups.get(row.projectId)
      if (!group) {
        group = []
        groups.set(row.projectId, group)
      }
      group.push(row)
    }
    const newest = rows[0]!.room.id
    const projects = [...groups.entries()].map(([projectId, entries]): ResponsibleProject => {
      const key = projectKey(kernel.id, projectId)
      const shown = flat ? entries : entries.slice(0, roomsPerProject + (paging.extra[key] ?? 0))
      return {
        key, id: projectId, name: (projectId !== null ? projectNames.get(projectId) : undefined) ?? noProjectName, older: entries.length - shown.length,
        rooms: shown.map(({ room, agents }) => ({ id: room.id, title: room.title, lastActiveMs: room.lastActiveMs, agents, open: flat || (room.id === newest) !== (flipped?.has(roomKey(kernel.id, room.id)) ?? false) })),
      }
    })
    // Projects by their latest Room; the Rooms that belong to no project come last.
    projects.sort((left, right) => Number(left.id === null) - Number(right.id === null) || (right.rooms[0]?.lastActiveMs ?? 0) - (left.rooms[0]?.lastActiveMs ?? 0))
    return [{ kernelId: kernel.id, name: kernel.name, thisMachine: kernel.id === home, projects }]
  })
  machines.sort((left, right) => Number(right.thisMachine) - Number(left.thisMachine) || compareNames(left.name, right.name) || left.kernelId.localeCompare(right.kernelId))
  return { you: matches(youName), machines }
}

export interface ResponsibleRow { readonly name: string; readonly place: string }

/** The panel row: who is responsible and where that agent lives. Not limited to what the picker lists: an agent on a machine that went offline stays named. */
export function responsibleRow(responsible: WorkflowResponsible, kernels: KernelsState, rooms: RoomsState): ResponsibleRow {
  if (responsible.kind === "person") return { name: youName, place: "" }
  const listed = roomsOf(rooms, responsible.kernel_id as KernelId)
  const room = listed.rooms.find(candidate => candidate.id === responsible.room_id)
  const name = room?.agents.find(agent => agent.id === responsible.agent_id)?.name ?? responsible.label
  const project = listed.projects.find(candidate => candidate.id === room?.projectId)?.name
  return { name, place: [kernels.byId[responsible.kernel_id]?.name, project, room?.title].filter(Boolean).join(" · ") }
}

/** Last activity in the picker: "now", "12m", "3h", "2d". */
export function roomAge(lastActiveMs: number, now: number): string {
  if (!(lastActiveMs > 0)) return ""
  const minutes = Math.max(0, Math.floor((now - lastActiveMs) / 60_000))
  return minutes < 1 ? "now" : minutes < 60 ? `${minutes}m` : minutes < 24 * 60 ? `${Math.floor(minutes / 60)}h` : `${Math.floor(minutes / (24 * 60))}d`
}
