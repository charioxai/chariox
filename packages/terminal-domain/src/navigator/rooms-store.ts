// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The `rooms` store: per kernel, the Projects and Rooms its public snapshot
// lists. A Room is a kernel session. Unread and working marks come from the
// kernel's own activity fields; this store only reads them.
import type { AgentStatus } from "../agent-status.js"
import type { InventorySessionSource, PublicSnapshot } from "../inventory/public-snapshot.js"
import { agentLabel } from "../room/room-state.js"
import { listableSessions, sessionLastActiveMs } from "../inventory/session-activity.js"
import type { KernelId } from "../platform/kernel-link.js"

export interface WorkflowSummary {
  readonly id: string
  readonly name: string
  readonly working: boolean
  readonly endpointCount?: number
}

export interface ProjectSummary {
  readonly pinnedAtMs?: number
  readonly createdAtMs?: number
  readonly id: string
  readonly name: string
  readonly pinned: boolean
}

/** A top-level agent of a Room (a sub-agent is never in the kernel's Room list), as the responsible picker lists it. */
export interface RoomAgentName {
  readonly id: string
  readonly name: string
}

export interface RoomSummary {
  readonly pinnedAtMs?: number
  readonly createdAtMs?: number
  readonly pinned?: boolean
  readonly kernelId: KernelId
  readonly id: string
  readonly title: string
  readonly alias?: string | null
  readonly workspaceId?: string | null
  readonly projectId: string | null
  /** The busiest of its agents: error, then working, then finished-and-unseen, then idle. */
  readonly status: AgentStatus | "needs-input"
  readonly agentCount: number
  readonly agents: readonly RoomAgentName[]
  readonly unreadAgentCount: number
  readonly lastActiveMs: number
  readonly workflows: readonly WorkflowSummary[]
}

export type RoomListPhase =
  | { readonly state: "loading" }
  | { readonly state: "ready" }
  /** The last list stays visible, marked stale, until the kernel answers again. */
  | { readonly state: "failed"; readonly reason: string }

export interface KernelRooms {
  readonly phase: RoomListPhase
  readonly projects: readonly ProjectSummary[]
  readonly rooms: readonly RoomSummary[]
}

export type RoomsState = Readonly<Record<string, KernelRooms>>

export const noRooms: RoomsState = {}

const readyPhase: RoomListPhase = { state: "ready" }
const emptyRoomAgents: readonly RoomAgentName[] = []
const emptyWorkflows: readonly WorkflowSummary[] = []
const loadingRooms: KernelRooms = { phase: { state: "loading" }, projects: [], rooms: [] }

export function roomsOf(state: RoomsState, kernelId: KernelId): KernelRooms {
  return state[kernelId] ?? loadingRooms
}

export function applySnapshot(state: RoomsState, kernelId: KernelId, snapshot: PublicSnapshot): RoomsState {
  const projects: ProjectSummary[] = []
  const rawProjects = snapshot.projects
  if (rawProjects) {
    for (let i = 0; i < rawProjects.length; i += 1) {
      const project = rawProjects[i]!
      if (project.status === "archived") continue
      projects.push({
        id: project.id,
        name: project.name,
        pinned: project.pinned === true,
        pinnedAtMs: project.pinned_at_ms ?? undefined,
        createdAtMs: project.created_at_ms ?? 0,
      })
    }
  }
  const sessions = listableSessions(snapshot.sessions)
  const rooms = new Array<RoomSummary>(sessions.length)
  for (let i = 0; i < sessions.length; i += 1) {
    rooms[i] = roomSummary(kernelId, sessions[i]!)
  }
  rooms.sort(stableRoomOrder)
  return {
    ...state,
    [kernelId]: {
      phase: readyPhase,
      projects,
      rooms,
    },
  }
}

// A Room keeps its place while it works; only a new Room is added at the top. Pins keep the order they were starred in.
function stableRoomOrder(left: RoomSummary, right: RoomSummary): number {
  return Number(right.pinned === true) - Number(left.pinned === true)
    || (left.pinned && right.pinned ? (left.pinnedAtMs ?? Number.MAX_SAFE_INTEGER) - (right.pinnedAtMs ?? Number.MAX_SAFE_INTEGER) : (right.createdAtMs ?? 0) - (left.createdAtMs ?? 0))
    || left.id.localeCompare(right.id)
}

/** What a star is on: a Room or a Project of one kernel. */
export type StarTarget = { readonly kind: "room" | "project"; readonly id: string }

export function pinnedOf(state: RoomsState, kernelId: KernelId, target: StarTarget): boolean {
  const list = roomsOf(state, kernelId)
  const entries = target.kind === "room" ? list.rooms : list.projects
  for (let i = 0; i < entries.length; i += 1) {
    const entry = entries[i]!
    if (entry.id === target.id) return entry.pinned === true
  }
  return false
}

function updatePinnedEntry<T extends { readonly id: string; readonly pinned?: boolean }>(entries: readonly T[], id: string, pinned: boolean): readonly T[] | null {
  let matchedIndex = -1
  for (let i = 0; i < entries.length; i += 1) {
    if (entries[i]!.id === id) { matchedIndex = i; break }
  }
  if (matchedIndex === -1 || entries[matchedIndex]!.pinned === pinned) return null
  const next = entries.slice()
  next[matchedIndex] = { ...entries[matchedIndex]!, pinned }
  return next
}

/** The same lists with one star set; a target the kernel no longer lists is left out. */
export function withPinned(state: RoomsState, kernelId: KernelId, target: StarTarget, pinned: boolean): RoomsState {
  const list = state[kernelId]
  if (!list) return state
  if (target.kind === "room") {
    const rooms = updatePinnedEntry(list.rooms, target.id, pinned)
    return rooms ? { ...state, [kernelId]: { ...list, rooms } } : state
  }
  const projects = updatePinnedEntry(list.projects, target.id, pinned)
  return projects ? { ...state, [kernelId]: { ...list, projects } } : state
}

export function markRoomListFailed(state: RoomsState, kernelId: KernelId, reason: string): RoomsState {
  return { ...state, [kernelId]: { ...roomsOf(state, kernelId), phase: { state: "failed", reason } } }
}

export function forgetKernelRooms(state: RoomsState, kernelId: KernelId): RoomsState {
  if (!(kernelId in state)) return state
  const { [kernelId]: _forgotten, ...rest } = state
  return rest
}

export function roomSummary(kernelId: KernelId, session: InventorySessionSource): RoomSummary {
  const agents = session.agents
  let hasError = false
  let hasWorking = false
  let hasUnread = false
  let hasWaiting = false
  let unreadAgentCount = 0
  let roomAgents: readonly RoomAgentName[] = emptyRoomAgents
  const agentCount = agents ? agents.length : 0
  if (agents && agentCount > 0) {
    const names = new Array<RoomAgentName>(agentCount)
    for (let i = 0; i < agentCount; i += 1) {
      const agent = agents[i]!
      const activity = agent.activity
      if (activity?.error === true) hasError = true
      if (activity?.working === true || (activity?.active_prompt_count ?? 0) > 0) hasWorking = true
      if (activity?.unread_idle_output === true) {
        hasUnread = true
        unreadAgentCount += 1
      }
      if (activity?.waiting === true) hasWaiting = true
      names[i] = { id: agent.id, name: agentLabel(agent) }
    }
    roomAgents = names
  } else {
    unreadAgentCount = session.activity?.unread_idle_agent_count ?? 0
  }
  const status: AgentStatus | "needs-input" = (session.activity?.pending_interaction_count ?? 0) > 0
    ? "needs-input"
    : hasError ? "error"
      : hasWorking ? "working"
        : hasUnread ? "unread"
          : hasWaiting ? "waiting"
            : "idle"
  const rawWorkflows = session.workflows
  let workflows: readonly WorkflowSummary[] = emptyWorkflows
  if (rawWorkflows && rawWorkflows.length > 0) {
    const out = new Array<WorkflowSummary>(rawWorkflows.length)
    for (let i = 0; i < rawWorkflows.length; i += 1) {
      const workflow = rawWorkflows[i]!
      out[i] = {
        id: workflow.id,
        name: workflow.alias?.trim() || workflow.id,
        working: workflow.activity?.working === true,
        ...(Array.isArray(workflow.endpoints) ? { endpointCount: workflow.endpoints.length } : {}),
      }
    }
    workflows = out
  }
  return {
    kernelId,
    id: session.id,
    pinnedAtMs: session.pinned_at_ms ?? undefined,
    createdAtMs: session.created_at_ms ?? 0,
    title: session.alias?.trim() || session.id,
    ...(session.alias !== undefined ? { alias: session.alias } : {}),
    ...(session.workspace_id !== undefined ? { workspaceId: session.workspace_id } : {}),
    projectId: session.project_id ?? null,
    ...(typeof session.pinned === "boolean" ? { pinned: session.pinned } : {}),
    status,
    agentCount,
    agents: roomAgents,
    unreadAgentCount,
    lastActiveMs: sessionLastActiveMs(session),
    workflows,
  }
}
