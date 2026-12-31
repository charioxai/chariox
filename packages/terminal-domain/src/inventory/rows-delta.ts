// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Room list changes by rows: a `room_list_rows_changed` event carries the Projects and Rooms that
// changed and the ids that went, and the kernel's reply to a rename, end, delete or pin carries the row it
// changed. Either applies to the snapshot held, so the list follows without reading it again.
import type { AssistantView } from "../assistants/assistants.js"
import { isAssistantView } from "../requests/assistants-support.js"
import type { InventorySessionSource, LaunchTarget, ProjectSource, PublicSnapshot } from "./public-snapshot.js"

export interface RowsChange {
  readonly projects: readonly ProjectSource[]
  readonly removedProjectIds: readonly string[]
  readonly sessions: readonly InventorySessionSource[]
  readonly removedSessionIds: readonly string[]
  readonly assistants: readonly AssistantView[]
  readonly removedAssistantIds: readonly string[]
  readonly assistantDefaultClearedAtMs?: number | null
  readonly launchTarget: LaunchTarget | null
  readonly versions: Pick<PublicSnapshot, "inventory_version" | "structural_version" | "activity_revision" | "schema_version" | "generated_at_ms">
}

const emptyRows: readonly never[] = []
const emptyIds: readonly string[] = []

const object = (value: unknown): Record<string, unknown> | null => typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : null

function rows<T extends { readonly id: string }>(value: unknown): readonly T[] | null {
  if (value === undefined) return emptyRows
  if (!Array.isArray(value)) return null
  for (let i = 0; i < value.length; i += 1) {
    if (typeof object(value[i])?.id !== "string") return null
  }
  return value as T[]
}

function ids(value: unknown): readonly string[] | null {
  if (value === undefined) return emptyIds
  if (!Array.isArray(value)) return null
  for (let i = 0; i < value.length; i += 1) {
    if (typeof value[i] !== "string") return null
  }
  return value as string[]
}

const assistantRows = (value: unknown): AssistantView[] | null =>
  value === undefined ? [] : Array.isArray(value) && value.every(isAssistantView) ? value : null

/** The change a rows event carries, or null when the event is not one this client can apply. */
export function readRowsChanged(event: object): RowsChange | null {
  const raw = event as Record<string, unknown>
  const projects = rows<ProjectSource>(raw.projects)
  const sessions = rows<InventorySessionSource>(raw.sessions)
  const removedProjectIds = ids(raw.removed_project_ids)
  const removedSessionIds = ids(raw.removed_session_ids)
  const assistants = assistantRows(raw.assistants)
  const removedAssistantIds = ids(raw.removed_assistant_ids)
  if (!projects || !sessions || !removedProjectIds || !removedSessionIds || !assistants || !removedAssistantIds || typeof raw.inventory_version !== "string") return null
  return {
    projects, sessions, removedProjectIds, removedSessionIds, assistants, removedAssistantIds,
    ...(typeof raw.assistant_default_cleared_at_ms === "number" ? { assistantDefaultClearedAtMs: raw.assistant_default_cleared_at_ms } : {}),
    launchTarget: object(raw.launch_target) as LaunchTarget | null,
    versions: {
      inventory_version: raw.inventory_version,
      structural_version: raw.structural_version as string,
      activity_revision: raw.activity_revision as string,
      schema_version: raw.schema_version as number,
      ...(typeof raw.generated_at_ms === "number" ? { generated_at_ms: raw.generated_at_ms } : {}),
    },
  }
}

function replaced<T extends { readonly id: string }>(held: readonly T[], changed: readonly T[], removed: readonly string[]): readonly T[] {
  if (changed.length === 0 && removed.length === 0) return held
  if (removed.length === 0 && changed.length === 1) {
    const row = changed[0]!
    const out = held.slice()
    for (let i = 0; i < out.length; i += 1) {
      if (out[i]!.id === row.id) { out[i] = row; return out }
    }
    out.push(row)
    return out
  }
  const byId = new Map<string, T>()
  const removedSet = removed.length > 1 ? new Set(removed) : null
  const singleRemoved = removed.length === 1 ? removed[0]! : null
  for (let i = 0; i < held.length; i += 1) {
    const row = held[i]!
    if (removedSet ? removedSet.has(row.id) : singleRemoved !== null && row.id === singleRemoved) continue
    byId.set(row.id, row)
  }
  for (let i = 0; i < changed.length; i += 1) {
    const row = changed[i]!
    byId.set(row.id, row)
  }
  return Array.from(byId.values())
}

function replacedAssistants(held: readonly AssistantView[], changed: readonly AssistantView[], removed: readonly string[]): AssistantView[] {
  const byId = new Map(held.filter(row => !removed.includes(row.assistant_id)).map(row => [row.assistant_id, row]))
  for (const row of changed) byId.set(row.assistant_id, row)
  return [...byId.values()]
}

export function applyRowsChanged(held: PublicSnapshot, change: RowsChange): PublicSnapshot {
  const sessions = replaced(held.sessions, change.sessions, change.removedSessionIds)
  const complete = !held.sessions_next_cursor && (held.sessions_total === undefined || held.sessions_total === held.sessions.length)
  const hasAssistantDelta = change.assistants.length > 0 || change.removedAssistantIds.length > 0
  return {
    ...held,
    sessions,
    ...(complete ? { sessions_total: sessions.length } : {}),
    ...change.versions,
    projects: replaced(held.projects ?? emptyRows, change.projects, change.removedProjectIds),
    ...(hasAssistantDelta ? { assistants: replacedAssistants(held.assistants ?? [], change.assistants, change.removedAssistantIds) } : {}),
    ...(change.assistantDefaultClearedAtMs !== undefined ? { assistant_default_cleared_at_ms: change.assistantDefaultClearedAtMs } : {}),
    launch_target: change.launchTarget ?? held.launch_target ?? null,
  }
}

function withSessions(held: PublicSnapshot, sessions: PublicSnapshot["sessions"]): PublicSnapshot {
  const complete = !held.sessions_next_cursor && (held.sessions_total === undefined || held.sessions_total === held.sessions.length)
  return { ...held, sessions, ...(complete ? { sessions_total: sessions.length } : {}) }
}

/**
 * The snapshot with the row a confirmed change brought, or null when the snapshot does not hold the row the reply is about
 * (then the list is read again). The reply is the kernel's own: a renamed or ended session, a deleted one, a pinned Project.
 */
export function applyConfirmedChange(held: PublicSnapshot, confirmation: string, reply: Record<string, unknown>): PublicSnapshot | null {
  if (confirmation === "ProjectPinned") {
    const project = object(reply.project)
    if (typeof project?.id !== "string" || typeof project.pinned !== "boolean") return null
    const projects = held.projects
    if (!projects) return null
    let matchedIndex = -1
    for (let i = 0; i < projects.length; i += 1) {
      if (projects[i]!.id === project.id) { matchedIndex = i; break }
    }
    if (matchedIndex === -1) return null
    const nextProjects = projects.slice()
    nextProjects[matchedIndex] = { ...projects[matchedIndex]!, ...project as unknown as ProjectSource }
    return { ...held, projects: nextProjects }
  }
  const session = object(reply.session)
  if (!session) return null
  const sessionId = session.id
  let matchedIndex = -1
  for (let i = 0; i < held.sessions.length; i += 1) {
    if (held.sessions[i]!.id === sessionId) { matchedIndex = i; break }
  }
  if (matchedIndex === -1) return null
  if (confirmation === "SessionDeleted") {
    const nextSessions: InventorySessionSource[] = []
    for (let i = 0; i < held.sessions.length; i += 1) {
      if (i !== matchedIndex) nextSessions.push(held.sessions[i]!)
    }
    return withSessions(held, nextSessions)
  }
  if (confirmation !== "SessionAliased" && confirmation !== "SessionEnded") return null
  const nextSessions = held.sessions.slice()
  nextSessions[matchedIndex] = { ...held.sessions[matchedIndex]!, alias: session.alias as string | null, status: session.status as string }
  return { ...held, sessions: nextSessions }
}
