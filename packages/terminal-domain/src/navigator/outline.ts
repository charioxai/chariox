// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Navigator's outline: kernel → Project → Room → agents, plus Workflows.
// A plain readonly tree derived from the three stores; any presentation (the
// web Sidebar, a desktop view) renders it, and a phone app can read the same shape.
import type { KernelId } from "../platform/kernel-link.js"
import { agentsOfRoom, type AgentsState, type AgentSummary } from "./agents-store.js"
import { connectivityLabel, kernelAvailability, kernelConnectivity, type KernelAvailability, type KernelConnectivity, type KernelMachinePresence, type KernelsState } from "./kernels-store.js"
import { roomsOf, type RoomListPhase, type RoomSummary, type RoomsState, type WorkflowSummary } from "./rooms-store.js"

export interface OutlineRoom {
  readonly room: RoomSummary
  readonly agents: readonly AgentSummary[]
  readonly workflows: readonly WorkflowSummary[]
}

export interface OutlineProject {
  readonly pinnedAtMs?: number
  readonly createdAtMs?: number
  /** Null for Rooms the kernel lists without a Project. */
  readonly id: string | null
  readonly name: string
  /** Pinned in the kernel: the Sidebar lists it first. */
  readonly pinned: boolean
  readonly rooms: readonly OutlineRoom[]
}

export interface OutlineKernel {
  readonly id: KernelId
  readonly name: string
  readonly shared?: true
  readonly stale?: true
  readonly machineId?: string | null
  readonly machineName: string | null
  /** Hardware model (e.g. "OnePlus 6", "MacBook Pro") when reported; undefined/null when unknown. */
  readonly hardwareModel?: string | null
  readonly lastSeenAt: number | null
  readonly heartbeatAt?: number | null
  readonly connectivity: KernelConnectivity
  readonly connectivityLabel: string
  readonly machinePresence: KernelMachinePresence
  /** Whether choosers offer it, settled from the kernel's own status; `connectivity` is only what the row says. */
  readonly availability: KernelAvailability
  readonly roomList: RoomListPhase
  readonly unreadAgentCount: number
  readonly projects: readonly OutlineProject[]
}

export function navigatorOutline(kernels: KernelsState, rooms: RoomsState, agents: AgentsState): readonly OutlineKernel[] {
  return kernels.order.flatMap(kernelId => {
    const kernel = kernels.byId[kernelId]
    if (!kernel) return []
    const connectivity = kernelConnectivity(kernel)
    const listed = roomsOf(rooms, kernelId)
    const byProject = new Map<string, OutlineRoom[]>()
    for (const project of listed.projects) {
      if (!byProject.has(project.id)) byProject.set(project.id, [])
    }
    const loose: OutlineRoom[] = []
    let looseMinCreatedAt = Infinity
    let unreadAgentCount = 0
    for (const room of listed.rooms) {
      unreadAgentCount += room.unreadAgentCount
      const entry: OutlineRoom = {
        room,
        agents: agentsOfRoom(agents, kernelId, room.id),
        workflows: room.workflows,
      }
      const projectId = room.projectId
      const bucket = projectId !== null ? byProject.get(projectId) : undefined
      if (bucket) {
        bucket.push(entry)
      } else {
        loose.push(entry)
        const created = room.createdAtMs ?? 0
        if (created < looseMinCreatedAt) looseMinCreatedAt = created
      }
    }
    const projects: OutlineProject[] = listed.projects.map(project => ({
      id: project.id,
      name: project.name,
      createdAtMs: project.createdAtMs,
      pinnedAtMs: project.pinnedAtMs,
      pinned: project.pinned,
      rooms: byProject.get(project.id)!,
    }))
    if (loose.length > 0) projects.push({ id: null, name: "No Project", pinned: false, createdAtMs: looseMinCreatedAt, rooms: loose })
    projects.sort(compareProjects)
    return [{
      id: kernel.id,
      name: kernel.name,
      ...(kernel.shared ? { shared: true } : {}),
      ...(kernel.stale ? { stale: true } : {}),
      ...(kernel.machineId ? { machineId: kernel.machineId } : {}),
      machineName: kernel.machineName,
      lastSeenAt: kernel.lastSeenAt,
      heartbeatAt: kernel.heartbeatAt,
      connectivity,
      connectivityLabel: connectivityLabel(connectivity),
      machinePresence: kernel.machinePresence,
      availability: kernelAvailability(kernel),
      roomList: listed.phase,
      unreadAgentCount,
      projects,
    }]
  })
}

/** Project activity comes only from the sessions it contains, never its inventory update time. */
// A project keeps its place while its rooms work; a new project is added at the top.
function compareProjects(left: OutlineProject, right: OutlineProject): number {
  return Number(right.pinned) - Number(left.pinned)
    || (left.pinned && right.pinned ? (left.pinnedAtMs ?? Number.MAX_SAFE_INTEGER) - (right.pinnedAtMs ?? Number.MAX_SAFE_INTEGER) : (right.createdAtMs ?? 0) - (left.createdAtMs ?? 0))
    || (left.id ?? "").localeCompare(right.id ?? "")
}

/** A Sidebar spans kernels; the same stable order applies across that boundary. */
export function navigatorProjects(kernels: readonly OutlineKernel[]) {
  return kernels.flatMap(kernel => kernel.projects.map(project => ({ kernel, project })))
    .sort((left, right) => compareProjects(left.project, right.project) || left.kernel.id.localeCompare(right.kernel.id))
}
