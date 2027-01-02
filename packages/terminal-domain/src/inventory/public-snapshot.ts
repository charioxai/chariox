// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The kernel's public snapshot: the Projects and Rooms (sessions)
// with their agents, Workflows and activity. Every client lists Rooms from it.
// A reply is checked once here; code after this trusts the shape.
import type { AssistantView } from "../assistants/assistants.js"
import { withheldByDeviceLock, type KernelLink } from "../platform/kernel-link.js"
import type { ActivityItemSource, SessionSource } from "./session-activity.js"

export const publicSnapshotSchemaVersion = 14
export const publicSnapshotMinimumProtocolVersion = 780

export function getPublicSnapshotRequest() {
  return { GetRoomListSnapshot: null }
}

export interface AgentSource extends ActivityItemSource {
  readonly alias?: string | null
  readonly agent_ref?: string | null
  readonly hidden?: boolean
  readonly last_prompt_sent_at_ms?: number | null
  readonly provider?: string | null
  readonly model?: string | null
  readonly role?: string | null
  readonly directory?: string | null
  readonly worktree_label?: string | null
  readonly runtime_placement?: { readonly kernel_id?: string | null; readonly slice_name?: string | null } | null
}

export interface WorkflowSource extends ActivityItemSource {
  readonly alias?: string | null
  readonly endpoints?: readonly unknown[] | null
}

export interface InventorySessionSource extends SessionSource {
  readonly pinned_at_ms?: number | null
  readonly pinned?: boolean
  readonly alias?: string | null
  readonly project_id?: string | null
  readonly workspace_id?: string | null
  readonly repository_state?: "ready" | "not-repository" | "unborn" | null
  readonly directory?: string | null
  readonly worktree_label?: string | null
  readonly agents?: readonly AgentSource[] | null
  readonly workflows?: readonly WorkflowSource[] | null
}

export interface ProjectSource {
  readonly created_at_ms?: number
  readonly id: string
  readonly name: string
  readonly kind?: string | null
  readonly status?: string | null
  readonly pinned_at_ms?: number | null
  readonly pinned?: boolean
  readonly workspace_id?: string | null
  /** Every folder of the Project, the primary one included; absent on kernels that report only `workspace_id`. */
  readonly workspace_ids?: readonly string[]
}

export interface ProviderAccountSource {
  readonly provider: string
  readonly profile_id: string
  readonly label: string
}

export interface PublicSnapshot {
  readonly schema_version?: number
  readonly inventory_version: string
  readonly structural_version?: string
  readonly activity_revision?: string
  readonly generated_at_ms?: number
  readonly projects?: readonly ProjectSource[]
  readonly provider_accounts?: readonly ProviderAccountSource[]
  readonly sessions: readonly InventorySessionSource[]
  readonly sessions_total?: number
  readonly sessions_next_cursor?: string | null
  /** Where the kernel creates a new Room. */
  readonly launch_target?: LaunchTarget | null
  /** Row 1134: the person's assistants on this machine. Their threads' Rooms are never in `sessions`. */
  readonly assistants?: readonly AssistantView[]
  /** Row 2739: newest time the person cleared their default assistant on this machine. */
  readonly assistant_default_cleared_at_ms?: number | null
}

export interface LaunchTarget {
  readonly workspace_id?: string | null
  readonly worktree_id?: string | null
  readonly workspace_label?: string | null
  readonly directory?: string | null
  readonly worktree_label?: string | null
  readonly repository_state?: "ready" | "not-repository" | "unborn" | null
  /** Whether a `git` executable runs on the kernel's machine. */
  readonly git_available?: boolean
}

/** Schemas 12 and 13 (kernels up to protocol 636) list the same Projects and Rooms; schema 14 adds the kernel-owned activity timestamp and paging, so older kernels order Rooms by creation. */
export function inventorySnapshotSupported(snapshot: unknown): snapshot is PublicSnapshot {
  if (!snapshot || typeof snapshot !== "object") return false
  const candidate = snapshot as Partial<PublicSnapshot>
  const version = candidate.schema_version
  return (version === 12 || version === 13 || version === publicSnapshotSchemaVersion)
    && typeof candidate.inventory_version === "string"
    && typeof candidate.structural_version === "string"
    && typeof candidate.activity_revision === "string"
    && Array.isArray(candidate.sessions)
}

export type PublicSnapshotReading =
  | { readonly kind: "snapshot"; readonly snapshot: PublicSnapshot }
  | { readonly kind: "unsupported"; readonly reason: string }

/** The snapshot inside a `GetRoomListSnapshot` reply, or why this kernel's reply cannot be read. */
export function readPublicSnapshotResponse(response: unknown): PublicSnapshotReading {
  const payload = typeof response === "object" && response !== null ? (response as Record<string, unknown>).RoomListSnapshot : undefined
  const snapshot = typeof payload === "object" && payload !== null ? (payload as { snapshot?: unknown }).snapshot : undefined
  if (snapshot === undefined || snapshot === null) return { kind: "unsupported", reason: "the machine answered without a Room list" }
  if (!inventorySnapshotSupported(snapshot)) return { kind: "unsupported", reason: `the machine's Room list requires protocol ${publicSnapshotMinimumProtocolVersion} or newer` }
  return { kind: "snapshot", snapshot }
}

/** Only schema 14 kernels pin a page to the inventory version; older kernels reject the field. */
const pageInventoryVersion = (snapshot: PublicSnapshot) => snapshot.schema_version === publicSnapshotSchemaVersion ? { inventory_version: snapshot.inventory_version } : {}

/** Publish a complete list once. A changing inventory is read again instead of flashing a partial tree. */
export async function readCompletePublicSnapshot(
  link: Pick<KernelLink, "send">,
  options?: { readonly onAttemptStart?: () => void },
): Promise<PublicSnapshotReading> {
  for (let attempt = 0; attempt < 3; attempt++) {
    options?.onAttemptStart?.()
    const reading = readPublicSnapshotResponse(await link.send(getPublicSnapshotRequest()))
    if (reading.kind !== "snapshot") return reading
    if (!reading.snapshot.sessions_next_cursor) {
      if (reading.snapshot.sessions_total !== undefined && reading.snapshot.sessions_total !== reading.snapshot.sessions.length) throw new Error("The machine returned an incomplete session list.")
      return reading
    }
    const snapshot = reading.snapshot
    const sessions = new Map<string, InventorySessionSource>()
    for (const session of snapshot.sessions) sessions.set(session.id, session)
    const cursors = new Set<string>()
    let cursor = snapshot.sessions_next_cursor
    try {
      while (cursor) {
        if (cursors.has(cursor)) throw new Error("The machine repeated a session list page. Reconnect and try again.")
        cursors.add(cursor)
        const reply = await link.send<{ RoomListSessionsListed?: { page?: { sessions: readonly InventorySessionSource[]; next_cursor?: string | null; total: number } } }>({ ListRoomListSessions: { cursor, limit: 200, ...pageInventoryVersion(snapshot) } })
        const page = reply.RoomListSessionsListed?.page
        if (!page || !Array.isArray(page.sessions) || page.total !== snapshot.sessions_total) throw new Error("The machine changed its session list during listing.")
        for (const session of page.sessions) sessions.set(session.id, session)
        cursor = page.next_cursor
      }
      if (sessions.size !== snapshot.sessions_total) throw new Error("The machine returned an incomplete session list.")
      return { kind: "snapshot", snapshot: { ...snapshot, sessions: [...sessions.values()], sessions_next_cursor: null } }
    } catch (error) {
      if (withheldByDeviceLock(error) || attempt === 2) throw error
    }
  }
  throw new Error("The machine could not finish listing its sessions.")
}
