// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export type { UsageLimitAction } from "@chariox/kernel-transport/agent-configuration"
// An agent a provider usage limit stopped, as the kernel keeps it on the agent record (`usage_limit_stop`).
import { providerAccountAdmissionBlocked, providerAccountProfilesForProvider } from "../launch/account-options.js"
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

export function readUsageLimit(value: unknown): RoomUsageLimit | undefined {
  const stop = object(value), state = object(stop?.state)
  if (!stop) return undefined
  const decision = state?.state === "asking" ? { state: "asking" } as const : state?.state === "declined" ? { state: "declined" } as const : state?.state === "armed" && typeof state.at_ms === "number" ? { state: "armed", atMs: state.at_ms } as const : undefined
  if (!decision) return undefined
  return { promptId: text(stop.prompt_id), provider: text(stop.provider), accountProfile: text(stop.account_profile), accountLabel: text(stop.account_label), resumesAtMs: typeof stop.resumes_at_ms === "number" ? stop.resumes_at_ms : null, decision }
}

/** What the stripe says. `time` writes a moment the way the client shows times: the person's own time zone and form. */
export function usageLimitWording(limit: RoomUsageLimit, time: (atMs: number) => string, nowMs = Date.now()): string {
  if (limit.decision.state === "armed" && limit.decision.atMs <= nowMs) return "Usage back: goes on soon"
  if (limit.decision.state === "armed") return `Resets ${time(limit.decision.atMs)}`
  if (limit.decision.state === "declined") return `Paused, left paused${limit.resumesAtMs === null || limit.resumesAtMs <= nowMs ? "" : `, resets ${time(limit.resumesAtMs)}`}: resume with \`agent resume\``
  return `Paused, ${limit.accountLabel} hit its usage limit${limit.resumesAtMs === null ? "" : `, resets ${time(limit.resumesAtMs)}`}`
}

/** The other signed-in accounts of the stopped provider that have room, by the test the account picker applies before a run. */
export function usageLimitAlternatives(limit: RoomUsageLimit, model: string | null, accounts: readonly ProviderAccountProfile[] | undefined, nowMs: number): readonly { readonly profileId: string; readonly label: string }[] {
  if (limit.decision.state !== "asking") return []
  return providerAccountProfilesForProvider(limit.provider, accounts)
    .filter(profile => profile.profile_id !== limit.accountProfile && !(limit.accountProfile === "default" && profile.is_default)
      && profile.auth_state === "authenticated" && !providerAccountAdmissionBlocked(profile, nowMs, model))
    .map(profile => ({ profileId: profile.profile_id, label: profile.label.trim() || profile.profile_id }))
}
