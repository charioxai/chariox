// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Which provider accounts a launch offers, how each reads (signed out, usage limit) and when a choice must wait.

import { formatBackendProviderLabel, providerFamilyId, providerFamilyName, providerHostsThirdPartyModels } from "./provider-catalog.js"
import type { ProviderAccountProfile } from "../provider-accounts/types.js"
export type { ProviderAccountProfile } from "../provider-accounts/types.js"

export function providerAccountFamily(provider: string): string {
  return providerFamilyId(provider) ?? provider
}

export function providerAccountProfilesForProvider(
  provider: string,
  profiles: readonly ProviderAccountProfile[] | undefined,
): readonly ProviderAccountProfile[] {
  const family = providerAccountFamily(provider)
  return (profiles ?? []).filter((profile) => profile.provider === family)
}

/**
 * Narrows OpenCode accounts to the credential service selected by the model.
 * Empty service metadata is kept for compatibility with older kernels that did
 * not report per-service credentials yet.
 */
export function providerAccountProfilesForModel(
  provider: string,
  profiles: readonly ProviderAccountProfile[] | undefined,
  model?: string | null,
): readonly ProviderAccountProfile[] {
  return providerAccountProfilesForProvider(provider, profiles)
    .filter((profile) => providerAccountProfileSupportsModel(profile, model))
}

export function providerAccountProfileSupportsModel(
  profile: ProviderAccountProfile,
  model?: string | null,
): boolean {
  if (providerAccountFamily(profile.provider) !== "opencode") return true
  const serviceId = openCodeServiceFromModel(model)
  if (!serviceId || !profile.services?.length) return true
  return profile.services.some((service) => service.service_id === serviceId)
}

export type ProviderAccountCapacityState = "ready" | "warning" | "exhausted" | "unknown"

export type ProviderAccountCapacity = {
  readonly state: ProviderAccountCapacityState
  readonly detail: string
}

function providerUsesCreditFallback(provider: string, family: string): boolean {
  return family !== "opencode" && !providerHostsThirdPartyModels(provider)
}

export function providerAccountCapacity(
  profile: ProviderAccountProfile,
  nowMs = Date.now(),
  model?: string | null,
): ProviderAccountCapacity {
  const usage = profile.usage
  if (!usage || !["available", "partial"].includes(usage.availability)) {
    return {
      state: "unknown",
      detail: usage?.availability === "stale" ? "usage status stale" : "usage status not reported",
    }
  }
  const meters = usage.meters ?? []
  const currentlyExhausted = (meter: typeof meters[number]): boolean => (
    (meter.observed_at_ms == null || nowMs - meter.observed_at_ms <= 24 * 60 * 60 * 1000)
    && meter.state === "exhausted"
    && (meter.resets_at_ms == null || meter.resets_at_ms > nowMs)
  )
  const family = providerAccountFamily(profile.provider)
  const selectedOpenCodeService = family === "opencode" ? openCodeServiceFromModel(model) : null
  const relevantMeters = providerAccountModelMeters(profile, model)
  const exhausted = relevantMeters.filter(currentlyExhausted)
  if (providerUsesCreditFallback(profile.provider, family)) {
    const exhaustedUsage = exhausted.filter((meter) => meter.kind !== "credit_balance" && meter.kind !== "spend_limit")
    const creditCapacity = meters.filter((meter) => meter.kind === "credit_balance" || meter.kind === "spend_limit")
    if (exhaustedUsage.length && creditCapacity.length && creditCapacity.every(currentlyExhausted)) {
      return {
        state: "exhausted",
        detail: "usage allowance and credits exhausted",
      }
    }
    if (exhaustedUsage.length) {
      const creditDetail = creditCapacity.length === 0
        ? "credits not reported"
        : creditCapacity.some((meter) => meter.state === "healthy" || meter.state === "warning")
          ? "credits available"
          : "credits not confirmed exhausted"
      return {
        state: "warning",
        detail: `usage allowance exhausted · ${creditDetail}`,
      }
    }
  } else if (exhausted.length) {
    return { state: "exhausted", detail: "usage exhausted" }
  }
  if (relevantMeters.some((meter) => meter.state === "warning")) {
    return { state: "warning", detail: "usage nearing limit" }
  }
  if (family === "opencode" && selectedOpenCodeService && relevantMeters.length === 0) {
    return { state: "unknown", detail: `${openCodeServiceLabel(profile, selectedOpenCodeService)} balance not reported` }
  }
  if (family === "opencode" && !selectedOpenCodeService && meters.some((meter) => currentlyExhausted(meter) && openCodeMeterService(meter))) {
    return { state: "warning", detail: "one OpenCode service is exhausted" }
  }
  return { state: "ready", detail: "usage available" }
}

/** Pre-admission gate. OpenCode owns service fallback (Go may draw Zen credits), so only its own refusal stops a run. */
export function providerAccountAdmissionBlocked(profile: ProviderAccountProfile, nowMs = Date.now(), model?: string | null): boolean {
  return providerAccountFamily(profile.provider) !== "opencode" && providerAccountCapacity(profile, nowMs, model).state === "exhausted"
}

export function providerAccountOptionLabel(profile: ProviderAccountProfile, nowMs = Date.now(), model?: string | null): string {
  if (openCodeNeedsNoSignIn(profile, model)) return FREE_OPENCODE_ACCOUNT_LABEL
  const serviceId = providerAccountFamily(profile.provider) === "opencode" ? openCodeServiceFromModel(model) : null
  const serviceLabel = serviceId ? openCodeServiceLabel(profile, serviceId) : null
  const base = serviceLabel && profile.label.localeCompare(serviceLabel, "en", { sensitivity: "base" }) !== 0
    ? `${profile.label} · ${serviceLabel}`
    : profile.label
  const status = providerAccountStatusLabel(profile, nowMs, model)
  return status ? `${base} · ${status}` : base
}

/**
 * The one short reason an account cannot take work right now, shown inline
 * after its name. Healthy accounts have no status.
 */
export function providerAccountStatusLabel(profile: ProviderAccountProfile, nowMs = Date.now(), model?: string | null): string | null {
  if (openCodeNeedsNoSignIn(profile, model)) return null
  if (profile.auth_state === "not_configured") return "sign in"
  if (profile.auth_state !== "authenticated" && profile.auth_state !== "unknown") return "sign in again"
  if (providerAccountFamily(profile.provider) === "opencode" && profile.services?.length) {
    const serviceId = openCodeServiceFromModel(model)
    if (serviceId) {
      const service = profile.services.find((candidate) => candidate.service_id === serviceId)
      if (!service || service.auth_state === "not_configured") return "sign in"
      if (service.auth_state !== "authenticated" && service.auth_state !== "unknown") return "sign in again"
    }
  }
  if (providerAccountCapacity(profile, nowMs, model).state !== "exhausted") return null
  const until = providerAccountRecoveryMs(profile, nowMs, model)
  return until === null ? "usage limit reached" : `usage limit until ${utcDayMonth(until)}`
}

type UsageMeter = NonNullable<NonNullable<ProviderAccountProfile["usage"]>["meters"]>[number]

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]

function utcDayMonth(ms: number): string {
  const date = new Date(ms)
  return `${date.getUTCDate()} ${MONTHS[date.getUTCMonth()]}`
}


function accountWarningSubject(provider: string, selected: ProviderAccountProfile): string {
  const label = selected.label.trim()
  const family = providerAccountFamily(provider)
  const escapedFamily = family.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")
  const internalProfileId = label.toLowerCase() === selected.profile_id.trim().toLowerCase()
    && (selected.origin === "default" || new RegExp(`^${escapedFamily}-\\d+$`, "i").test(label))
  if (!label || internalProfileId) {
    const display = formatBackendProviderLabel(provider)
    return display !== "No provider selected" ? display : providerFamilyName(provider)
  }
  return label
}

export function providerAccountWarning(
  provider: string,
  profiles: readonly ProviderAccountProfile[] | undefined,
  accountProfileId?: string,
  remoteExecution?: Readonly<Record<string, unknown>> | null,
  model?: string | null,
): string | null {
  // Worker credentials are resolved by the worker kernel, outside this inventory.
  if (remoteExecution && remoteExecution.kind !== "local") return null
  if (profiles === undefined) return null
  const accounts = providerAccountProfilesForProvider(provider, profiles)
  const selected = !accountProfileId || accountProfileId === "default"
    ? accounts.find((profile) => profile.is_default)
    : accounts.find((profile) => profile.profile_id === accountProfileId)
  if (!selected) {
    if ((!accountProfileId || accountProfileId === "default") && providerAccountFamily(provider) === "opencode" && isFreeOpenCodeModel(model)) return null
    return `${accountProfileId ?? "default"} is not available on this machine. Sign in on this machine, or copy login from the machine that owns the account.`
  }
  if (openCodeNeedsNoSignIn(selected, model)) return null
  if (selected.auth_state === "authenticated") {
    if (!providerAccountAdmissionBlocked(selected, Date.now(), model)) return null
    const reset = providerAccountCapacityResetLabel(selected, Date.now(), model)
    const alternative = accounts.find(candidate => candidate.auth_state === "authenticated"
      && !providerAccountAdmissionBlocked(candidate, Date.now(), model))
    return `${selected.label} has exhausted its allowance${reset ? `; ${reset}` : ""}. Select ${alternative ? `another signed-in account ${alternative.label}` : "another account with quota, or wait for its allowance to reset"}.`
  }
  const alternative = accounts.find((profile) => profile.auth_state === "authenticated")
  const requirement = selected?.auth_state === "unknown"
    ? "sign-in not checked. Refresh its status in Settings > Accounts"
    : "needs sign-in. Sign in through Settings > Accounts"
  return `${accountWarningSubject(provider, selected)} ${requirement}${alternative ? `, or select signed-in account ${alternative.label}` : ""}.`
}

/**
 * The warning for an account that is signed out, for a provider nobody chose: a new Room or Assistant does not
 * start on it by default. Unchecked, signed-in and exhausted accounts, and free OpenCode models, have none.
 */
export function signedOutAccountWarning(
  provider: string,
  profiles: readonly ProviderAccountProfile[],
  accountProfileId: string,
  model?: string | null,
): string | null {
  const selected = providerAccountProfilesForProvider(provider, profiles).find((profile) => profile.profile_id === accountProfileId)
  if (!selected || selected.auth_state === "authenticated" || selected.auth_state === "unknown") return null
  return providerAccountWarning(provider, profiles, accountProfileId, null, model)
}

const FREE_OPENCODE_MODEL_LEAVES =new Set(["big-pickle", "gpt-5-nano"])

/** Account row label shown when a free OpenCode model runs without any signed-in account. */
export const FREE_OPENCODE_ACCOUNT_LABEL = "Free model · no sign-in needed"

export function isFreeOpenCodeModel(model?: string | null): boolean {
  const normalized = model?.trim().toLowerCase()
  if (!normalized || openCodeServiceFromModel(normalized) !== "opencode") return false
  const slash = normalized.indexOf("/")
  const leaf = slash === -1 ? normalized : normalized.slice(slash + 1)
  return leaf.endsWith("-free") || FREE_OPENCODE_MODEL_LEAVES.has(leaf)
}

function openCodeNeedsNoSignIn(profile: ProviderAccountProfile, model?: string | null): boolean {
  if (providerAccountFamily(profile.provider) !== "opencode" || !isFreeOpenCodeModel(model)) return false
  if (profile.auth_state === "not_configured") return true
  if (profile.auth_state === "authenticated" && profile.services?.length) {
    const zen = profile.services.find((service) => service.service_id === "opencode")
    return !zen || zen.auth_state === "not_configured"
  }
  return false
}

function openCodeServiceFromModel(model?: string | null): string | null {
  const normalized = model?.trim()
  if (!normalized || normalized === "default") return null
  const separator = normalized.indexOf("/")
  if (separator === -1) return "opencode"
  return separator > 0 && separator < normalized.length - 1 ? normalized.slice(0, separator) : null
}

function openCodeMeterService(meter: NonNullable<NonNullable<ProviderAccountProfile["usage"]>["meters"]>[number]): string | null {
  if (meter.service_id) return meter.service_id
  return meter.meter_id.startsWith("go/") ? "opencode-go" : null
}

function openCodeServiceLabel(profile: ProviderAccountProfile, serviceId: string): string {
  const reported = profile.services?.find((service) => service.service_id === serviceId)?.label
  if (reported) return reported
  if (serviceId === "opencode-go") return "OpenCode Go"
  if (serviceId === "opencode") return "OpenCode Zen"
  return serviceId
}

export function providerAccountOptionTitles(
  provider: string,
  profiles: readonly ProviderAccountProfile[] | undefined,
): Readonly<Record<string, string>> {
  return Object.fromEntries(providerAccountProfilesForProvider(provider, profiles)
    .flatMap((profile) => {
      const identity = profile.identity_summary?.trim()
      return identity ? [[profile.profile_id, identity] as const] : []
    }))
}

export function providerAccountDisplayValue(
  profileId: string | null | undefined,
  labels: Readonly<Record<string, string>> = {},
  defaultProfileId?: string | null,
): string {
  const normalized = profileId?.trim() || "default"
  // MP-08/MP-10/MP-11: a scoped inventory miss is not a negative account observation.
  return labels[normalized]
    ?? (normalized === "default" && defaultProfileId ? labels[defaultProfileId] : undefined)
    ?? "Account status not checked"
}




export function providerAccountCapacityResetLabel(profile: ProviderAccountProfile, nowMs = Date.now(), model?: string | null): string | null {
  const reset = providerAccountRecoveryMs(profile, nowMs, model)
  return reset === null ? null : `resets ${new Date(reset).toISOString().slice(0, 16).replace("T", " ")} UTC`
}

/**
 * First scheduled instant an exhausted account is admitted again, from the same
 * condition as providerAccountCapacity: first-party providers reopen when every
 * exhausted allowance window resets or any credit/spend meter resets; multi-service
 * hosts when every exhausted meter resets. Null when nothing is scheduled.
 */
function providerAccountRecoveryMs(profile: ProviderAccountProfile, nowMs: number, model?: string | null): number | null {
  if (providerAccountCapacity(profile, nowMs, model).state !== "exhausted") return null
  // A group reopens when every exhausted meter has reset; one without a scheduled reset keeps it closed.
  const reopens = (meters: readonly UsageMeter[]): number | null => {
    const live = meters.filter(meter => meter.state === "exhausted" && (meter.resets_at_ms == null || meter.resets_at_ms > nowMs)
      && (meter.observed_at_ms == null || nowMs - meter.observed_at_ms <= 24 * 60 * 60 * 1000))
    return live.length && live.every(meter => meter.resets_at_ms != null) ? Math.max(...live.map(meter => meter.resets_at_ms!)) : null
  }
  const isCredit = (meter: UsageMeter): boolean => meter.kind === "credit_balance" || meter.kind === "spend_limit"
  const modelMeters = providerAccountModelMeters(profile, model)
  const family = providerAccountFamily(profile.provider)
  if (!providerUsesCreditFallback(profile.provider, family)) return reopens(modelMeters)
  const credits = (profile.usage?.meters ?? []).filter(isCredit)
  const options = [reopens(modelMeters.filter(meter => !isCredit(meter))), ...credits.map(meter => reopens([meter]))]
    .filter((reset): reset is number => reset !== null)
  return options.length ? Math.min(...options) : null
}

function providerAccountModelMeters(profile: ProviderAccountProfile, model?: string | null) {
  const meters = profile.usage?.meters ?? []
  const family = providerAccountFamily(profile.provider)
  const selectedOpenCodeService = family === "opencode" ? openCodeServiceFromModel(model) : null
  const codexModel = model?.trim().replace(/^codex\//, "")
  return family === "opencode" && selectedOpenCodeService
    ? meters.filter((meter) => openCodeMeterService(meter) === selectedOpenCodeService)
    : family === "opencode"
      ? meters.filter((meter) => openCodeMeterService(meter) == null)
      : family === "codex" ? meters.filter((meter) => {
        if (!codexModel || codexModel === "default" || !meter.meter_id.startsWith("rolling/")) return true
        const bucket = meter.meter_id.split("/").at(-1)
        if (bucket !== "codex" && bucket !== "codex_bengalfox") return true
        return bucket === (codexModel === "gpt-5.3-codex-spark" ? "codex_bengalfox" : "codex")
      }) : meters
}
