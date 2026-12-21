import type { SessionListEntry } from "./sessions.js"
import type {
  SessionProjectSelection,
  RoomListProjectSummary,
} from "@chariox/kernel-client"

export type WaitingRoomProjectSummary = RoomListProjectSummary
export type { SessionProjectSelection }

export const DEFAULT_PROJECT_SELECTION_ID = "default"
export const NEW_PROJECT_SELECTION_ID = "new"
const EXISTING_PROJECT_SELECTION_PREFIX = "existing:"

export function existingProjectSelectionId(projectId: string): string {
  return `${EXISTING_PROJECT_SELECTION_PREFIX}${projectId}`
}

export function projectSelectionFromId(selectionId: string, name?: string): SessionProjectSelection {
  if (selectionId === NEW_PROJECT_SELECTION_ID) {
    return { kind: "new", ...(name?.trim() ? { name: name.trim() } : {}) }
  }
  if (selectionId.startsWith(EXISTING_PROJECT_SELECTION_PREFIX)) {
    const projectId = selectionId.slice(EXISTING_PROJECT_SELECTION_PREFIX.length).trim()
    if (projectId) {
      return { kind: "existing", project_id: projectId }
    }
  }
  return { kind: "default" }
}

export function waitingRoomProjectOptions(
  projects: readonly RoomListProjectSummary[] | undefined,
  workspaceId?: string | null,
): Array<{ id: string; label: string; project?: RoomListProjectSummary }> {
  return projectOptions(projects, workspaceId)
}

export function normalizeWaitingRoomProjectSelectionId(
  selectionId: string | null | undefined,
  projects: readonly RoomListProjectSummary[] | undefined,
  workspaceId?: string | null,
): string {
  const options = projectOptions(projects, workspaceId)
  return options.some((option) => option.id === selectionId)
    ? selectionId!
    : DEFAULT_PROJECT_SELECTION_ID
}

export function cycleWaitingRoomProjectSelectionId(
  selectionId: string,
  projects: readonly RoomListProjectSummary[] | undefined,
  delta: number,
  workspaceId?: string | null,
): string {
  const options = projectOptions(projects, workspaceId)
  const index = Math.max(0, options.findIndex((option) => option.id === selectionId))
  return options[modulo(index + delta, options.length)]?.id ?? DEFAULT_PROJECT_SELECTION_ID
}

export function describeWaitingRoomProjectSelection(
  selectionId: string,
  projects: readonly RoomListProjectSummary[] | undefined,
  workspaceId?: string | null,
): string {
  return projectOptions(projects, workspaceId)
    .find((option) => option.id === selectionId)?.label ?? "Auto"
}

export function sessionsForProject(
  sessions: readonly SessionListEntry[],
  projectId: string,
): SessionListEntry[] {
  return sessions.filter((session) => session.project_id === projectId)
}

export function activeWaitingRoomProjects(
  projects: readonly RoomListProjectSummary[] | undefined,
): RoomListProjectSummary[] {
  return (projects ?? [])
    .filter((project) => project.status === "active")
    .sort(compareActiveProjects)
}

export function archivedWaitingRoomProjects(
  projects: readonly RoomListProjectSummary[] | undefined,
): RoomListProjectSummary[] {
  return (projects ?? [])
    .filter((project) => project.status === "archived")
    .sort((left, right) => (right.archived_at_ms ?? right.updated_at_ms) - (left.archived_at_ms ?? left.updated_at_ms))
}

function projectOptions(
  projects: readonly RoomListProjectSummary[] | undefined,
  workspaceId?: string | null,
): Array<{ id: string; label: string; project?: RoomListProjectSummary }> {
  const existing = (projects ?? [])
    .filter((project) => project.status === "active")
    .sort(compareActiveProjects)
  return [
    { id: DEFAULT_PROJECT_SELECTION_ID, label: `Auto (${(projects ?? []).find(project => project.kind === "default" && project.workspace_id === workspaceId)?.name ?? "new project"})` },
    ...existing.map((project) => ({
      id: existingProjectSelectionId(project.id),
      label: project.name,
      project,
    })),
    { id: NEW_PROJECT_SELECTION_ID, label: "New" },
  ]
}

function modulo(value: number, size: number): number {
  if (size <= 0) return 0
  return ((value % size) + size) % size
}

function compareActiveProjects(left: RoomListProjectSummary, right: RoomListProjectSummary): number {
  return Number(right.pinned === true) - Number(left.pinned === true)
    || (left.pinned && right.pinned
      ? (left.pinned_at_ms ?? Number.MAX_SAFE_INTEGER) - (right.pinned_at_ms ?? Number.MAX_SAFE_INTEGER)
      : (right.last_session_activity_at_ms ?? right.created_at_ms) - (left.last_session_activity_at_ms ?? left.created_at_ms))
    || left.created_at_ms - right.created_at_ms || left.id.localeCompare(right.id)
}
