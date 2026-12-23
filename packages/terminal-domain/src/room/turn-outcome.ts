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

/** What a failed turn tells the reader: a plain headline for its kind, then the kernel's own reason when it says more. */
export function turnOutcomeExplanation(outcome: TurnOutcome): { readonly headline: string; readonly reason: string } {
  const headline = headlines[outcome.kind]
  const raw = outcome.reason.trim()
  let reason = raw && raw.toLowerCase() !== headline.toLowerCase() ? raw : ""
  if (outcome.kind === "stream_ended" && outcome.retryable && !/\b(?:send|try again|continue)\b/i.test(reason)) {
    const nextStep = "Send your message again to continue."
    reason = reason ? `${reason.endsWith(".") || reason.endsWith("!") || reason.endsWith("?") ? reason : `${reason}.`} ${nextStep}` : nextStep
  }
  return { headline, reason }
}
