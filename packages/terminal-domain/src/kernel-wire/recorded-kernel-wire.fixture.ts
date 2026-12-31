// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { readFileSync } from "node:fs"
import { clearProviderRegistry, readProviderRegistry, setProviderRegistry, type ProviderCatalog } from "../launch/provider-catalog.js"

/** The recorded replies, each named for the request and the kernel that produced it (apps/kernel/tests/client-wire/manifest.json). */
export type RecordedKernelReply =
  | "client-catalog-snapshot"
  | "client-catalog-snapshot-codex-default-account"
  | "client-catalog-snapshot-codex-linked-account"
  | "client-catalog-snapshot-codex-signed-in"
  | "client-catalog-snapshot-two-codex-accounts"
  | "provider-command-catalogs"
  | "provider-catalog"
  | "session-state"

type RecordedRecord = Record<string, unknown>

export type RecordedModelEntry = RecordedRecord & {
  variants?: Record<string, unknown>
}

export type RecordedProviderCommandCatalog = RecordedRecord & {
  backends?: Array<RecordedRecord & { id: string }>
}

export type RecordedProviderEntry = {
  id: string
  name?: string
  models: Record<string, RecordedModelEntry>
  [key: string]: unknown
}

export type RecordedProviderCatalog = {
  all: ReadonlyArray<RecordedProviderEntry>
  connected: readonly string[]
  default: Record<string, unknown>
  [key: string]: unknown
}

export type RecordedCatalogSnapshot = RecordedRecord & {
  revisions: Record<string, string>
  provider_accounts: Array<RecordedRecord>
  provider_catalog: RecordedProviderCatalog
  provider_commands: Record<string, RecordedProviderCommandCatalog>
  terminal_commands: RecordedRecord
}

export type RecordedSessionStatePayload = RecordedRecord & {
  session: RecordedRecord & { agents: Array<RecordedRecord & { id: string; hidden?: boolean; archived?: boolean }> }
  agent_activity: Record<string, RecordedRecord>
  agent_activity_revision: number
  processes: unknown[]
  room_workflows: RecordedRecord
  viewer_owns_room?: boolean
}

type RecordedCatalogSnapshotEnvelope = {
  get snapshot(): RecordedCatalogSnapshot
  set snapshot(value: RecordedCatalogSnapshot | RecordedRecord)
}
type RecordedProviderCommandCatalogsEnvelope = {
  catalogs: Record<string, RecordedProviderCommandCatalog & { backends: Array<RecordedRecord & { id: string }> }>
}
type RecordedProviderCatalogEnvelope = { catalog: RecordedProviderCatalog }

export type RecordedClientCatalogSnapshotReply = RecordedRecord & {
  ClientCatalogSnapshot: RecordedCatalogSnapshotEnvelope
}

export type RecordedProviderCommandCatalogsReply = RecordedRecord & {
  ProviderCommandCatalogs: RecordedProviderCommandCatalogsEnvelope
}

export type RecordedProviderCatalogReply = RecordedRecord & {
  ProviderCatalog: RecordedProviderCatalogEnvelope
}

export type RecordedSessionStateReply = RecordedRecord & {
  SessionState: RecordedSessionStatePayload
}

export type RecordedKernelReplyMap = {
  "client-catalog-snapshot": RecordedClientCatalogSnapshotReply
  "client-catalog-snapshot-codex-default-account": RecordedClientCatalogSnapshotReply
  "client-catalog-snapshot-codex-linked-account": RecordedClientCatalogSnapshotReply
  "client-catalog-snapshot-codex-signed-in": RecordedClientCatalogSnapshotReply
  "client-catalog-snapshot-two-codex-accounts": RecordedClientCatalogSnapshotReply
  "provider-command-catalogs": RecordedProviderCommandCatalogsReply
  "provider-catalog": RecordedProviderCatalogReply
  "session-state": RecordedSessionStateReply
}

/**
 * A fresh copy of a recorded reply, as the kernel sent it. Values that differ on every run are named placeholders
 * (`<session-id>`, `<codex-profile-id>`, ...). A test changes values in it, never adds a field.
 */
export function recordedKernelReply<Name extends RecordedKernelReply>(name: Name): RecordedKernelReplyMap[Name] {
  return JSON.parse(readFileSync(new URL(`../../../../apps/kernel/tests/client-wire/${name}.json`, import.meta.url), "utf8")) as RecordedKernelReplyMap[Name]
}

/** A recorded SessionState reply with test-specific fields merged into its payload and session object. */
export function recordedSessionStateReply(overrides?: {
  readonly session?: Record<string, unknown>
  readonly replaceSession?: Record<string, unknown>
  readonly agent_activity?: Record<string, unknown>
  readonly agent_activity_revision?: number
  readonly room_workflows?: unknown
}): RecordedSessionStateReply {
  const reply = recordedKernelReply("session-state")
  const payload = reply.SessionState
  if (overrides?.replaceSession) payload.session = overrides.replaceSession as RecordedSessionStatePayload["session"]
  else if (overrides?.session) Object.assign(payload.session, overrides.session)
  if (overrides?.agent_activity !== undefined) payload.agent_activity = overrides.agent_activity as Record<string, RecordedRecord>
  if (overrides?.agent_activity_revision !== undefined) payload.agent_activity_revision = overrides.agent_activity_revision
  if (overrides?.room_workflows !== undefined) payload.room_workflows = overrides.room_workflows as RecordedRecord
  return reply
}

/** A recorded ClientCatalogSnapshot reply with test-specific snapshot fields replaced or omitted (delta). */
export function recordedCatalogSnapshotReply(
  snapshotOverrides: Record<string, unknown>,
  options?: { readonly omit?: readonly string[] },
): Record<string, unknown> {
  const reply = recordedKernelReply("client-catalog-snapshot")
  const snapshot = reply.ClientCatalogSnapshot.snapshot as Record<string, unknown>
  for (const key of options?.omit ?? []) delete snapshot[key]
  Object.assign(snapshot, snapshotOverrides)
  return reply
}

/** The providers the pinned kernel lists, read from its catalog snapshot the way the web reads one. */
export function registerRecordedKernelProviders(): void {
  const { snapshot } = recordedKernelReply("client-catalog-snapshot").ClientCatalogSnapshot
  const providers = readProviderRegistry(snapshot.provider_commands, snapshot.provider_catalog as unknown as ProviderCatalog)
  if (!providers) throw new Error("the recorded catalog snapshot names no providers the web can read")
  clearProviderRegistry()
  setProviderRegistry(providers)
}
