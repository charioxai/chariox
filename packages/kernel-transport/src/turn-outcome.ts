// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/** The kernel's closed turn outcome vocabulary. */
const kinds = ["completed", "cancelled", "interrupted_by_restart", "overloaded", "usage_limit", "sign_in_required", "provider_crashed", "model_refused", "network", "stream_ended", "other"] as const
export interface TurnOutcome {
  readonly kind: typeof kinds[number] | "unknown"
  readonly retryable: boolean
  readonly reason: string
}

/** Validate once at the wire boundary; a newer kind keeps its kernel reason. */
export function readTurnOutcome(value: unknown): TurnOutcome | undefined {
  if (value === undefined || value === null) return undefined
  if (typeof value !== "object" || Array.isArray(value)) throw new Error("The machine returned a malformed turn outcome.")
  const outcome = value as Record<string, unknown>
  if (typeof outcome.kind !== "string" || typeof outcome.retryable !== "boolean" || typeof outcome.reason !== "string") throw new Error("The machine returned a malformed turn outcome.")
  return { kind: kinds.includes(outcome.kind as typeof kinds[number]) ? outcome.kind as typeof kinds[number] : "unknown", retryable: outcome.retryable, reason: outcome.reason }
}
