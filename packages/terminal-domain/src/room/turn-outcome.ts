// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export { readTurnOutcome } from "@chariox/kernel-transport/turn-outcome"
import type { TurnOutcome } from "@chariox/kernel-transport/turn-outcome"
export type { TurnOutcome } from "@chariox/kernel-transport/turn-outcome"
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
  stream_ended: "The provider stopped responding.",
  other: "This turn could not finish.",
  unknown: "This turn could not finish.",
}

// The end of a provider's sentence that names when usage is back, in the forms the kernel reads into the agent's stop:
// "resets Dec 27, 4pm (UTC)", "Resets in 4h28m12s." A time in no form it reads stays, since nothing else shows it.
const resetClause = /[\s·,;|-]*\b(?:resets? (?:in|after) (?:\d+ ?[dhms] ?)+|resets (?:[a-z]{3,9} \d{1,2}, )?\d{1,2}(?::\d{2})?[ap]m \([^)]+\))\.?\s*$/i

/** What a failed turn tells the reader: a plain headline for its kind, then the kernel's own reason when it says more.
 * When usage is back is said once, by the agent's stop, in the reader's own time zone. */
export function turnOutcomeExplanation(outcome: TurnOutcome): { readonly headline: string; readonly reason: string } {
  const headline = headlines[outcome.kind]
  const reason = (outcome.kind === "usage_limit" ? outcome.reason.replace(resetClause, "") : outcome.reason).trim()
  return { headline, reason: reason && reason.toLowerCase() !== headline.toLowerCase() ? reason : "" }
}
