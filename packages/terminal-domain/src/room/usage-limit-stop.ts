// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export type { UsageLimitAction } from "@chariox/kernel-transport/agent-configuration"
// An agent a provider usage limit stopped, as the kernel keeps it on the agent record (`usage_limit_stop`).
import { providerAccountAdmissionBlocked, providerAccountProfilesForProvider } from "../launch/account-options.js"
import { providerName } from "../provider-accounts/copy-wording.js"
import type { ProviderAccountProfile } from "../provider-accounts/types.js"

/** The kernel raises a stop's decision for clients that have no stripe; this client decides on its stripe, so it is never shown as a card. */
export const usageLimitDecisionPrefix = "usage-limit-"

/** Any kernel decision for a usage-limit stop: this client decides on its stripe, never as a card. */
export const isStripeUsageLimitCard = (id: string): boolean => id.startsWith(usageLimitDecisionPrefix)

/** What the row says of a stop and what the person can still decide. A stop the kernel is already resuming shows nothing; one the person left paused still says paused. */
export interface RoomUsageLimit {
  /** The turn the limit stopped. */
  readonly promptId: string
  readonly provider: string
  readonly accountProfile: string
  readonly accountLabel: string
  /** When the provider says usage is back; null when it named no time. */
  readonly resumesAtMs: number | null
  readonly decision: { readonly state: "asking" } | { readonly state: "armed"; readonly atMs: number } | { readonly state: "declined" }
}

const object = (value: unknown): Record<string, unknown> | null => value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null
const text = (value: unknown): string => typeof value === "string" ? value : ""

/** Account name shown to the person: the account's label from Settings, Accounts, or the provider's name when unnamed or "default". */
export function usageLimitAccountLabel(limit: Pick<RoomUsageLimit, "provider" | "accountLabel">): string {
  const label = typeof limit.accountLabel === "string" ? limit.accountLabel.trim() : ""
  const provider = typeof limit.provider === "string" ? limit.provider.trim() : ""
  if (label && label.toLowerCase() !== "default" && label.toLowerCase() !== provider.toLowerCase()) return label
  return provider ? providerName(provider) : "this provider"
}

export function readUsageLimit(value: unknown): RoomUsageLimit | undefined {
  const stop = object(value), state = object(stop?.state)
  if (!stop) return undefined
  const decision = state?.state === "asking" ? { state: "asking" } as const : state?.state === "declined" ? { state: "declined" } as const : state?.state === "armed" && typeof state.at_ms === "number" ? { state: "armed", atMs: state.at_ms } as const : undefined
  if (!decision) return undefined
  const provider = text(stop.provider)
  const accountLabel = usageLimitAccountLabel({ provider, accountLabel: text(stop.account_label) })
  return { promptId: text(stop.prompt_id), provider, accountProfile: text(stop.account_profile), accountLabel, resumesAtMs: typeof stop.resumes_at_ms === "number" ? stop.resumes_at_ms : null, decision }
}

/** What the stripe says. `time` writes a moment the way the client shows times: the person's own time zone and form. */
export function usageLimitWording(limit: RoomUsageLimit, time: (atMs: number) => string, nowMs = Date.now()): string {
  if (limit.decision.state === "armed" && limit.decision.atMs <= nowMs) return "Trying again soon"
  if (limit.decision.state === "armed" && limit.resumesAtMs !== limit.decision.atMs) return `Next try at ${time(limit.decision.atMs)}`
  if (limit.decision.state === "armed") return `Resets ${time(limit.decision.atMs)}`
  if (limit.decision.state === "declined") return limit.resumesAtMs === null || limit.resumesAtMs <= nowMs ? "Paused" : `Paused, resets ${time(limit.resumesAtMs)}`
  return `Paused, ${usageLimitAccountLabel(limit)} hit its usage limit${limit.resumesAtMs === null ? "" : `, resets ${time(limit.resumesAtMs)}`}`
}

/** The other signed-in accounts of the stopped provider that have room, by the test the account picker applies before a run. */
export function usageLimitAlternatives(limit: RoomUsageLimit, model: string | null, accounts: readonly ProviderAccountProfile[] | undefined, nowMs: number): readonly { readonly profileId: string; readonly label: string }[] {
  if (limit.decision.state !== "asking") return []
  return providerAccountProfilesForProvider(limit.provider, accounts)
    .filter(profile => profile.profile_id !== limit.accountProfile && !(limit.accountProfile === "default" && profile.is_default)
      && profile.auth_state === "authenticated" && !providerAccountAdmissionBlocked(profile, nowMs, model))
    .map(profile => ({ profileId: profile.profile_id, label: profile.label.trim() || profile.profile_id }))
}
