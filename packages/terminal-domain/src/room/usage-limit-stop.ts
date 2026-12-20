// SPDX-License-Identifier: AGPL-3.0-only
// An agent a provider usage limit stopped, as the kernel keeps it on the agent record (`usage_limit_stop`).
import { providerAccountAdmissionBlocked, providerAccountProfilesForProvider } from "../launch/account-options.js"
import type { ProviderAccountProfile } from "../provider-accounts/types.js"

/** The kernel raises a stop's decision for clients that have no stripe; this client decides on its stripe, so it is never shown as a card. */
export const usageLimitDecisionPrefix = "usage-limit-"

/** Any kernel decision for a usage-limit stop: this client decides on its stripe, never as a card. */
export const isStripeUsageLimitCard = (id: string): boolean => id.startsWith(usageLimitDecisionPrefix)

/** What the row says of a stop and what the person can still decide. A stop the kernel is already resuming shows nothing; one the person left paused still says paused. */
export interface RoomUsageLimit {
  readonly provider: string
  readonly accountProfile: string
  readonly accountLabel: string
  /** When the provider says usage is back; null when it named no time. */
  readonly resumesAtMs: number | null
  readonly decision: { readonly state: "asking" } | { readonly state: "armed"; readonly atMs: number } | { readonly state: "declined" }
}

/** The decision a person sends for a stop (`UpdateAgentConfig.usage_limit`). */
export type UsageLimitAction =
  | { readonly action: "resume_when_back" }
  | { readonly action: "not_now" }
  | { readonly action: "cancel" }
  | { readonly action: "continue_on"; readonly account_profile: string }

const object = (value: unknown): Record<string, unknown> | null => value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null
const text = (value: unknown): string => typeof value === "string" ? value : ""

export function readUsageLimit(value: unknown): RoomUsageLimit | undefined {
  const stop = object(value), state = object(stop?.state)
  if (!stop) return undefined
  const decision = state?.state === "asking" ? { state: "asking" } as const : state?.state === "declined" ? { state: "declined" } as const : state?.state === "armed" && typeof state.at_ms === "number" ? { state: "armed", atMs: state.at_ms } as const : undefined
  if (!decision) return undefined
  return { provider: text(stop.provider), accountProfile: text(stop.account_profile), accountLabel: text(stop.account_label), resumesAtMs: typeof stop.resumes_at_ms === "number" ? stop.resumes_at_ms : null, decision }
}

let utcMonthDayFormatter: Intl.DateTimeFormat | null = null
const formatUtcMonthDay = (ms: number) => (utcMonthDayFormatter ??= new Intl.DateTimeFormat("en-US", { month: "short", day: "numeric", timeZone: "UTC" })).format(ms)

const clock = (ms: number) => `${new Date(ms).toISOString().slice(11, 16)} UTC`
/** The reset with its date, so it reads the same on every client and day: "Nov 24 16:00 UTC". */
const dateClock = (ms: number) => `${formatUtcMonthDay(ms)} ${clock(ms)}`

export function usageLimitWording(limit: RoomUsageLimit): string {
  if (limit.decision.state === "armed") return `Paused, resets ${dateClock(limit.decision.atMs)}`
  if (limit.decision.state === "declined") return "Paused, left paused: resume with `agent resume`"
  return `Paused, ${limit.accountLabel} hit its usage limit${limit.resumesAtMs === null ? "" : `, resets ${dateClock(limit.resumesAtMs)}`}`
}

/** The other signed-in accounts of the stopped provider that have room, by the test the account picker applies before a run. */
export function usageLimitAlternatives(limit: RoomUsageLimit, model: string | null, accounts: readonly ProviderAccountProfile[] | undefined, nowMs: number): readonly { readonly profileId: string; readonly label: string }[] {
  if (limit.decision.state !== "asking") return []
  return providerAccountProfilesForProvider(limit.provider, accounts)
    .filter(profile => profile.profile_id !== limit.accountProfile && !(limit.accountProfile === "default" && profile.is_default)
      && profile.auth_state === "authenticated" && !providerAccountAdmissionBlocked(profile, nowMs, model))
    .map(profile => ({ profileId: profile.profile_id, label: profile.label.trim() || profile.profile_id }))
}
