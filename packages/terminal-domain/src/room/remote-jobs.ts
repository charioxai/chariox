// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { defineResource } from "../data/resource.js"
import { mergeValue } from "../data/merge.js"

export type OffloadPolicy = "off" | "when_busy" | "always_heavy"
export interface RemoteJobPolicy {
  readonly policy: OffloadPolicy | null
  readonly effective_policy: OffloadPolicy
  readonly inherited_policy: OffloadPolicy
  readonly source: "settings" | "project" | "session" | "agent"
}
/** A Room or one of its agents; or, with `project`, the project of that Room (the kernel finds the project from the Room). */
export type RemoteJobScope =
  | { readonly sessionId: string; readonly agentId?: string; readonly project?: never }
  | { readonly sessionId: string; readonly project: true; readonly agentId?: never }
export interface JobEstimate {
  readonly amount_micros: number
  readonly currency: string
  readonly kind: "estimate" | "per_minute"
  readonly memory_mib: number
  readonly minutes?: number
}

const object = (value: unknown): Record<string, unknown> | null => value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null
const positive = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value) && value >= 0
export const isOffloadPolicy = (value: unknown): value is OffloadPolicy => value === "off" || value === "when_busy" || value === "always_heavy"

export function readRemoteJobPolicy(value: unknown): RemoteJobPolicy | undefined {
  const row = object(value)
  if (!row || !(row.policy === null || isOffloadPolicy(row.policy)) || !isOffloadPolicy(row.effective_policy) || !isOffloadPolicy(row.inherited_policy) || !(row.source === "settings" || row.source === "project" || row.source === "session" || row.source === "agent")) return undefined
  return { policy: row.policy, effective_policy: row.effective_policy, inherited_policy: row.inherited_policy, source: row.source }
}

export const remoteJobPolicyResource = defineResource<RemoteJobPolicy, RemoteJobScope>({
  name: "room.remote_jobs", scope: "room", params: { encode: scope => JSON.stringify(scope.project ? [scope.sessionId, null, "project"] : [scope.sessionId, scope.agentId ?? null]) },
  cache: "persist", maxBytes: 1024, limit: 100, schema: 1, revision: "kernel-poll", feed: null, owners: ["room"],
  sanitize: readRemoteJobPolicy, merge: mergeValue,
})

export function readJobEstimate(value: unknown): JobEstimate | undefined {
  const row = object(value)
  if (!row || !positive(row.amount_micros) || typeof row.currency !== "string" || !/^[A-Z]{3}$/.test(row.currency) || !(row.kind === "estimate" || row.kind === "per_minute") || !positive(row.memory_mib) || (row.minutes !== undefined && !positive(row.minutes))) return undefined
  return { amount_micros: row.amount_micros, currency: row.currency, kind: row.kind, memory_mib: row.memory_mib, ...(row.minutes !== undefined ? { minutes: row.minutes } : {}) }
}

const OFFLOAD_POLICY_LABELS: Readonly<Record<OffloadPolicy, string>> = { off: "Off", when_busy: "When this machine is busy", always_heavy: "Always for heavy jobs" }
const OFFLOAD_POLICY_SHORT_LABELS: Readonly<Record<OffloadPolicy, string>> = { off: "Off", when_busy: "When busy", always_heavy: "Always for heavy jobs" }

export const offloadPolicyLabel = (policy: OffloadPolicy) => OFFLOAD_POLICY_LABELS[policy]
export const offloadPolicyShortLabel = (policy: OffloadPolicy) => OFFLOAD_POLICY_SHORT_LABELS[policy]
