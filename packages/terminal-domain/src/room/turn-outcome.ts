// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { formatRuntimeNoticeMessage } from "@chariox/kernel-client/runtime-notice"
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
const usageOverHeadline = /^Usage is over on /i

/** What a failed turn tells the reader: a plain headline for its kind, then the kernel's own reason when it says more.
 * When usage is over, the kernel's usage-over sentence (with local time anchored to the turn's own timestamp) stands directly as the card's calm headline. */
export function turnOutcomeExplanation(outcome: TurnOutcome, referenceMs?: number): { readonly headline: string; readonly reason: string } {
  const headline = headlines[outcome.kind]
  const formatted = formatRuntimeNoticeMessage(outcome.reason, referenceMs !== undefined ? { timestampMs: referenceMs } : {}).trim()
  if (outcome.kind === "usage_limit") {
    if (usageOverHeadline.test(formatted)) return { headline: formatted, reason: "" }
    const reason = formatted.replace(resetClause, "").trim()
    return { headline, reason: reason && reason.toLowerCase() !== headline.toLowerCase() ? reason : "" }
  }
  return { headline, reason: formatted && formatted.toLowerCase() !== headline.toLowerCase() ? formatted : "" }
}
