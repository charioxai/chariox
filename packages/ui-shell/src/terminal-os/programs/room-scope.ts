// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the Extensions and Skills windows need to know about a Room: the
// directory its extensions live in and its agents with their grants. Read
// from the kernel's Room list; the wire is checked once here.
import { listableSessions, readPublicSnapshotResponse, type AgentExtensionGrant, type PublicSnapshotReading, type RemoteExtensionManifestSyncStatus } from "@chariox/terminal-domain"
import { grantsForKind, readAgentExtensionGrants } from "@chariox/terminal-domain/extensions"

export type ScopeAgent = {
  readonly id: string
  readonly alias: string | null
  readonly agentRef: string
  /** Where this agent's extensions live: its own workspace when the kernel gave it one, else the Room's. */
  readonly directory: string
  readonly remoteExecution: Record<string, unknown> | null
  readonly extensionGrants: readonly AgentExtensionGrant[]
  readonly mcpGrants: readonly string[]
  readonly remoteExtensionManifestSync: RemoteExtensionManifestSyncStatus | null
}

export interface RoomScope {
  readonly roomId: string
  readonly label: string
  /** Empty when the kernel names no workspace for the Room: its extensions cannot be listed. */
  readonly directory: string
  readonly agents: readonly ScopeAgent[]
}

export type RoomScopesReading =
  | { readonly kind: "scopes"; readonly scopes: readonly RoomScope[] }
  | { readonly kind: "unsupported"; readonly reason: string }

const text = (record: Record<string, unknown>, key: string): string | null => {
  const value = record[key]
  return typeof value === "string" && value.trim() !== "" ? value.trim() : null
}

const recordOf = (value: unknown): Record<string, unknown> | null => (typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : null)

export function agentFromRecord(record: Record<string, unknown>, roomDirectory: string): ScopeAgent {
  const id = text(record, "id")
  if (!id) throw new Error("The machine listed an agent without an id")
  const grants = readAgentExtensionGrants(record)
  return {
    id,
    agentRef: text(record, "agent_ref") ?? id,
    directory: text(record, "directory") ?? text(record, "workspace_id") ?? roomDirectory,
    alias: text(record, "alias"),
    remoteExecution: recordOf(record.remote_execution),
    extensionGrants: grants,
    mcpGrants: grantsForKind(grants, "mcp"),
    remoteExtensionManifestSync: (recordOf(record.remote_extension_manifest_sync) as RemoteExtensionManifestSyncStatus | null) ?? null,
  }
}

export function roomScopesFromSnapshot(reading: PublicSnapshotReading): RoomScopesReading {
  if (reading.kind === "unsupported") return reading
  const scopes = listableSessions(reading.snapshot.sessions).map((session): RoomScope => {
    const record = session as unknown as Record<string, unknown>
    const first = (session.agents?.[0] ?? null) as unknown as Record<string, unknown> | null
    const directory = text(record, "directory") ?? text(record, "workspace_id") ?? (first && (text(first, "directory") ?? text(first, "workspace_id"))) ?? ""
    const agents = (session.agents ?? []).map(agent => agentFromRecord(agent as unknown as Record<string, unknown>, directory))
    return { roomId: session.id, label: text(record, "alias") ?? session.id, directory, agents }
  })
  return { kind: "scopes", scopes }
}

export function roomScopesFromResponse(response: unknown): RoomScopesReading {
  return roomScopesFromSnapshot(readPublicSnapshotResponse(response))
}
