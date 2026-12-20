// SPDX-License-Identifier: AGPL-3.0-only
/** The kernel's closed turn outcome vocabulary. */
const kinds = ["completed", "cancelled", "interrupted_by_restart", "overloaded", "usage_limit", "sign_in_required", "provider_crashed", "model_refused", "network", "other"] as const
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

export const turnOutcomeFailed = (outcome: TurnOutcome): boolean => outcome.kind !== "completed" && outcome.kind !== "cancelled"

const headlines: Record<TurnOutcome["kind"], string> = {
  completed: "",
  cancelled: "",
  interrupted_by_restart: "The machine restarted during this turn.",
  overloaded: "The provider is overloaded right now.",
  usage_limit: "The provider's usage limit was reached.",
  sign_in_required: "The provider needs you to sign in again.",
  provider_crashed: "The provider stopped unexpectedly.",
  model_refused: "The model refused this request.",
  network: "The connection to the provider failed.",
  other: "This turn could not finish.",
  unknown: "This turn could not finish.",
}

/** What a failed turn tells the reader: a plain headline for its kind, then the kernel's own reason when it says more. */
export function turnOutcomeExplanation(outcome: TurnOutcome): { readonly headline: string; readonly reason: string } {
  const headline = headlines[outcome.kind]
  const reason = outcome.reason.trim()
  return { headline, reason: reason && reason.toLowerCase() !== headline.toLowerCase() ? reason : "" }
}
