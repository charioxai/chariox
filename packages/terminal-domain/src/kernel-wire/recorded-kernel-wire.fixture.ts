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

/**
 * A fresh copy of a recorded reply, as the kernel sent it. Values that differ on every run are named placeholders
 * (`<session-id>`, `<codex-profile-id>`, ...). A test changes values in it, never adds a field.
 */
// eslint-disable-next-line @typescript-eslint/no-explicit-any -- tests read nested kernel JSON
export function recordedKernelReply(name: RecordedKernelReply): Record<string, any> {
  return JSON.parse(readFileSync(new URL(`../../../../apps/kernel/tests/client-wire/${name}.json`, import.meta.url), "utf8"))
}

/** A recorded SessionState reply with test-specific fields merged into its payload and session object. */
// eslint-disable-next-line @typescript-eslint/no-explicit-any -- tests read nested kernel JSON
export function recordedSessionStateReply(overrides?: {
  readonly session?: Record<string, unknown>
  readonly replaceSession?: Record<string, unknown>
  readonly agent_activity?: Record<string, unknown>
  readonly agent_activity_revision?: number
  readonly room_workflows?: unknown
}): Record<string, any> {
  const reply = recordedKernelReply("session-state")
  const payload = reply.SessionState
  if (overrides?.replaceSession) payload.session = overrides.replaceSession
  else if (overrides?.session) Object.assign(payload.session, overrides.session)
  if (overrides?.agent_activity !== undefined) payload.agent_activity = overrides.agent_activity
  if (overrides?.agent_activity_revision !== undefined) payload.agent_activity_revision = overrides.agent_activity_revision
  if (overrides?.room_workflows !== undefined) payload.room_workflows = overrides.room_workflows
  return reply
}

/** The providers the pinned kernel lists, read from its catalog snapshot the way the web reads one. */
export function registerRecordedKernelProviders(): void {
  const { snapshot } = recordedKernelReply("client-catalog-snapshot").ClientCatalogSnapshot
  const providers = readProviderRegistry(snapshot.provider_commands, snapshot.provider_catalog as ProviderCatalog)
  if (!providers) throw new Error("the recorded catalog snapshot names no providers the web can read")
  clearProviderRegistry()
  setProviderRegistry(providers)
}
