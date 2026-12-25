// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Read-only kernel facts shared by the System and Prompt bars.
import type { KernelLink, KernelRequest } from "./platform/kernel-link.js"
import { createStore } from "./store.js"
import { PROVIDER_ACCOUNTS_PROTOCOL, USAGE_SNAPSHOT_PROTOCOL, type UsageReading, type UsageReference, type UsageRefreshOptions } from "./usage-link.js"

export {
  PROVIDER_ACCOUNTS_PROTOCOL,
  USAGE_ALERT_PROTOCOL,
  USAGE_SNAPSHOT_PROTOCOL,
  kernelEntrySupportsUsageAlert,
  kernelSupportsUsageAlert,
  type UsageReading,
  type UsageReference,
} from "./usage-link.js"
export interface UsageMeter {
  readonly meter_id: string
  readonly label: string
  readonly kind: string
  readonly scope: string
  readonly used_percent?: number
  readonly remaining?: number
  readonly used?: number
  readonly unit?: string
  readonly window_duration_minutes?: number
  readonly resets_at_ms?: number
  readonly state?: string
  readonly observed_at_ms: number
}
export type UsageUnitKind = "subscription" | "credit"
export type UsageAlertUnit = "percent_per_hour" | "usd_per_hour" | "window_percent" | "spend_usd"
export type UsageAlertTarget =
  | { readonly kind: "agent"; readonly session_id: string; readonly agent_id: string }
  | { readonly kind: "account"; readonly provider: string; readonly profile_id: string }
export interface UsageAlertRule {
  readonly target: UsageAlertTarget
  readonly unit: UsageAlertUnit
  readonly threshold: number
}
export interface SetUsageAlertInput {
  readonly target: UsageAlertTarget
  readonly unit: UsageAlertUnit
  readonly threshold: number | null
}
export interface AccountAgentUsageShare {
  readonly session_id: string
  readonly session_alias?: string
  readonly agent_id: string
  readonly agent_label?: string
  readonly share_percent: number
  readonly window_percent?: number
  readonly spend_nanodollars?: string
  readonly total_tokens: number
  readonly tokens_per_hour: number
}
export interface AccountUsageSummary {
  readonly unit_kind: UsageUnitKind
  readonly meter_id?: string
  readonly meter_label?: string
  readonly used_percent?: number
  readonly percent_per_hour?: number
  readonly currency?: string
  readonly spend_nanodollars?: string
  readonly spend_nanodollars_per_hour?: string
  readonly total_tokens: number
  readonly tokens_per_hour: number
  readonly rate_window_secs: number
  readonly top_agents?: readonly AccountAgentUsageShare[]
}
export interface AgentConsumptionSummary {
  readonly unit_kind: UsageUnitKind
  readonly account_profile?: string
  readonly account_label?: string
  readonly meter_id?: string
  readonly meter_label?: string
  readonly window_percent?: number
  readonly window_percent_per_hour?: number
  readonly currency?: string
  readonly cost_nanodollars?: string
  readonly cost_nanodollars_per_hour?: string
  readonly total_tokens: number
  readonly tokens_per_hour: number
  readonly rate_window_secs: number
}
export interface AccountUsageFreshness {
  readonly observedAtMs: number | null
  /** Duration of the reading's window in ms (rolling meter window or summary rate window), or null if unbounded. */
  readonly windowMs: number | null
  /** Reset boundary of the rolling meter in ms, when reported. */
  readonly resetsAtMs: number | null
  /** True when the kernel already marked this usage snapshot stale or the rolling meter expired. */
  readonly availabilityStale: boolean
}
export interface UsageAccount {
  readonly provider: string
  readonly profile_id: string
  readonly account_id: string
  readonly auth_state: string
  readonly services: readonly { readonly service_id: string; readonly label: string; readonly auth_state: string }[]
  readonly label: string
  readonly identity_summary?: string | null
  readonly usage: { readonly availability: string; readonly meters?: readonly UsageMeter[]; readonly observed_at_ms?: number }
  readonly summary?: AccountUsageSummary
  readonly alert?: UsageAlertRule
}
export interface AgentUsageSnapshot {
  readonly session_id: string
  readonly agent_id: string
  readonly context?: { readonly used_tokens: number; readonly limit_tokens?: number }
  readonly route: { readonly target: string; readonly target_kernel_id: string; readonly via?: string; readonly via_kernel_id?: string }
  readonly consumption?: AgentConsumptionSummary
  readonly alert?: UsageAlertRule
}

export function providerUsageReference(link: KernelLink): UsageReference<readonly UsageAccount[]> {
  return observe(link, PROVIDER_ACCOUNTS_PROTOCOL, { GetProviderUsageSnapshot: {} }, response => {
    const accounts = record(response.ProviderUsageSnapshot)?.accounts
    if (!validUsageAccounts(accounts)) throw new Error("The machine did not return provider usage.")
    return accounts
  }, { ListProviderAccountProfiles: {} })
}
export function agentUsageReference(link: KernelLink, sessionId: string, agentId: string): UsageReference<AgentUsageSnapshot> {
  return observe(link, USAGE_SNAPSHOT_PROTOCOL, { GetAgentUsageSnapshot: { session_id: sessionId, agent_id: agentId } }, response => {
    const snapshot = record(record(response.AgentUsageSnapshot)?.snapshot)
    const route = record(snapshot?.route)
    if (!snapshot || snapshot.session_id !== sessionId || snapshot.agent_id !== agentId || !route || typeof route.target !== "string" || typeof route.target_kernel_id !== "string") throw new Error("The machine did not return this agent’s usage and route.")
    const context = record(snapshot.context)
    if (snapshot.context !== undefined && (!context || !count(context.used_tokens) || (context.limit_tokens !== undefined && (!count(context.limit_tokens) || context.limit_tokens === 0)))) throw new Error("The machine returned invalid context usage.")
    if (snapshot.consumption !== undefined && !validConsumption(snapshot.consumption)) throw new Error("The machine returned invalid agent consumption.")
    if (snapshot.alert !== undefined && !validUsageAlert(snapshot.alert)) throw new Error("The machine returned an invalid usage alert.")
    return snapshot as unknown as AgentUsageSnapshot
  })
}
export function accountUsageFreshness(account: UsageAccount, options?: { readonly remembered?: boolean }): AccountUsageFreshness | null {
  const remembered = options?.remembered === true
  const availabilityStale = remembered || account.usage.availability === "stale"
  // Credit summaries are computed fresh from turn history on every GetProviderUsageSnapshot request;
  // they do not display a meter reading, so never date or expire them using meter timestamps or rate_window_secs.
  if (account.summary?.unit_kind === "credit") {
    return availabilityStale ? { observedAtMs: null, windowMs: null, resetsAtMs: null, availabilityStale: true } : null
  }
  const meters = account.usage.meters ?? []
  const rollingMeters = meters.filter(candidate => candidate.kind === "rolling_limit")
  let meter: UsageMeter | undefined
  if (account.summary?.meter_id) {
    meter = rollingMeters.find(candidate => candidate.meter_id === account.summary!.meter_id)
  }
  if (!meter && rollingMeters.length > 0) {
    meter = rollingMeters
      .filter(candidate => typeof candidate.window_duration_minutes === "number" && candidate.window_duration_minutes > 0)
      .sort((left, right) => (left.window_duration_minutes ?? Number.MAX_SAFE_INTEGER) - (right.window_duration_minutes ?? Number.MAX_SAFE_INTEGER) || left.meter_id.localeCompare(right.meter_id))[0]
  }
  const positiveMs = (value: unknown): number | null => typeof value === "number" && Number.isFinite(value) && value > 0 ? value : null
  const observedAtMs = positiveMs(meter?.observed_at_ms) ?? positiveMs(account.usage.observed_at_ms)
  const windowMs = meter && typeof meter.window_duration_minutes === "number" && Number.isFinite(meter.window_duration_minutes) && meter.window_duration_minutes > 0
    ? meter.window_duration_minutes * 60_000
    : null
  const resetsAtMs = positiveMs(meter?.resets_at_ms)
  const stale = availabilityStale || (meter?.kind === "rolling_limit" && meter.state === "unknown")
  if (observedAtMs === null && resetsAtMs === null && !stale) return null
  return { observedAtMs, windowMs, resetsAtMs, availabilityStale: stale }
}
export function isAccountUsageStale(freshness: AccountUsageFreshness | undefined, nowMs: number): boolean {
  if (!freshness) return false
  if (freshness.availabilityStale) return true
  if (freshness.resetsAtMs !== null && nowMs >= freshness.resetsAtMs) return true
  if (freshness.observedAtMs !== null && freshness.windowMs !== null && Math.max(0, nowMs - freshness.observedAtMs) > freshness.windowMs) return true
  return false
}
export function validUsageAccounts(value: unknown): value is readonly UsageAccount[] { return Array.isArray(value) && value.every(usageAccount) }
function usageAccount(value: unknown): boolean {
  const account = record(value), usage = record(account?.usage)
  if (!account || typeof account.provider !== "string" || typeof account.profile_id !== "string" || typeof account.label !== "string" || typeof account.account_id !== "string" || !account.account_id || !["unknown", "not_configured", "authenticated", "expired", "error"].includes(String(account.auth_state)) || !Array.isArray(account.services) || !account.services.every(value => { const service = record(value); return service && ["service_id", "label", "auth_state"].every(key => typeof service[key] === "string") }) || !usage || typeof usage.availability !== "string") return false
  if (usage.observed_at_ms !== undefined && usage.observed_at_ms !== null && !count(usage.observed_at_ms)) return false
  if (account.identity_summary !== undefined && account.identity_summary !== null && typeof account.identity_summary !== "string") return false
  if (account.summary !== undefined && !validAccountSummary(account.summary)) return false
  if (account.alert !== undefined && !validUsageAlert(account.alert)) return false
  return usage.meters === undefined || Array.isArray(usage.meters) && usage.meters.every(value => {
    const meter = record(value)
    return meter !== null && ["meter_id", "label", "kind", "scope"].every(key => typeof meter[key] === "string")
      && count(meter.observed_at_ms)
      && ["used_percent", "remaining", "used"].every(key => meter[key] === undefined || typeof meter[key] === "number" && Number.isFinite(meter[key]))
      && ["window_duration_minutes", "resets_at_ms"].every(key => meter[key] === undefined || count(meter[key]))
      && (meter.unit === undefined || typeof meter.unit === "string")
  })
}
const finiteOpt = (value: unknown) => value === undefined || typeof value === "number" && Number.isFinite(value) && value >= 0
const strOpt = (value: unknown) => value === undefined || typeof value === "string"
const nanoOpt = (value: unknown) => value === undefined || typeof value === "string" && /^(0|[1-9][0-9]*)$/.test(value)
function validAccountAgentShare(value: unknown): boolean {
  const item = record(value)
  return item !== null && typeof item.session_id === "string" && typeof item.agent_id === "string"
    && strOpt(item.session_alias) && strOpt(item.agent_label)
    && typeof item.share_percent === "number" && Number.isFinite(item.share_percent) && item.share_percent >= 0
    && finiteOpt(item.window_percent) && nanoOpt(item.spend_nanodollars)
    && count(item.total_tokens) && count(item.tokens_per_hour)
}
function validAccountSummary(value: unknown): boolean {
  const item = record(value)
  return item !== null && (item.unit_kind === "subscription" || item.unit_kind === "credit")
    && count(item.total_tokens) && count(item.tokens_per_hour) && count(item.rate_window_secs)
    && strOpt(item.meter_id) && strOpt(item.meter_label) && strOpt(item.currency)
    && finiteOpt(item.used_percent) && finiteOpt(item.percent_per_hour)
    && nanoOpt(item.spend_nanodollars) && nanoOpt(item.spend_nanodollars_per_hour)
    && (item.top_agents === undefined || Array.isArray(item.top_agents) && item.top_agents.every(validAccountAgentShare))
}
function validUsageAlert(value: unknown): boolean {
  const item = record(value), target = item && record(item.target)
  return !!target && typeof item.threshold === "number" && Number.isFinite(item.threshold) && item.threshold > 0
    && (item.unit === "percent_per_hour" || item.unit === "usd_per_hour" || item.unit === "window_percent" || item.unit === "spend_usd")
    && (target.kind === "agent" ? typeof target.session_id === "string" && typeof target.agent_id === "string" : target.kind === "account" && typeof target.provider === "string" && typeof target.profile_id === "string")
}
function validConsumption(value: unknown): boolean {
  const item = record(value)
  return item !== null && (item.unit_kind === "subscription" || item.unit_kind === "credit")
    && count(item.total_tokens) && count(item.tokens_per_hour) && count(item.rate_window_secs)
    && strOpt(item.account_profile) && strOpt(item.account_label) && strOpt(item.meter_id) && strOpt(item.meter_label) && strOpt(item.currency)
    && finiteOpt(item.window_percent) && finiteOpt(item.window_percent_per_hour)
    && nanoOpt(item.cost_nanodollars) && nanoOpt(item.cost_nanodollars_per_hour)
}
function count(value: unknown): value is number { return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 }
function record(value: unknown): Record<string, unknown> | null { return value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null }
function observe<T>(link: KernelLink, minimumProtocol: number, request: KernelRequest, read: (response: Record<string, unknown>) => T, activePrepRequest?: KernelRequest): UsageReference<T> {
  const state = createStore<UsageReading<T>>({ snapshot: null, error: null })
  let closed = false, pending = false, again = false, againActive = false, generation = 0, unsupported = false
  const supported = () => { const status = link.status(); return status.state === "ready" && (status.protocol === null || status.protocol >= minimumProtocol) }
  const refresh = async (options?: UsageRefreshOptions) => {
    if (closed || unsupported || !supported()) return
    const active = options?.active === true
    if (pending) { again = true; if (active) againActive = true; return }
    pending = true
    const reading = generation
    try {
      if (active && activePrepRequest) {
        // Explicit panel open (Usage menu / Settings → Accounts) asks the kernel to renew
        // stale usage and check for outside logins before reading the usage snapshot.
        await link.send<Record<string, unknown>>(activePrepRequest, { timeoutMs: 5_000 }).catch(() => {})
        if (closed || reading !== generation) return
      }
      const response = await link.send<Record<string, unknown>>(request, { timeoutMs: 5_000 })
      if (closed || reading !== generation) return
      state.update(() => ({ snapshot: read(response), error: null }))
    } catch (error) {
      if (closed || reading !== generation) return
      const reason = error instanceof Error ? error.message : String(error)
      if (/unknown variant|unknown method|unsupported.*request|not supported/i.test(reason)) { unsupported = true; state.update(() => ({ snapshot: null, error: null })) }
      else state.update(shown => ({ snapshot: shown.snapshot, error: reason }))
    } finally {
      pending = false
      if (again) { const nextActive = againActive; again = false; againActive = false; void refresh(nextActive ? { active: true } : undefined) }
    }
  }
  // A reply that left before a disconnect describes a link that is gone; the last answer stays until a new one arrives.
  const stopStatus = link.onStatus(() => { generation++; unsupported = false; void refresh() })
  void refresh()
  return { state, refresh(options) { void refresh(options) }, close() { closed = true; generation++; stopStatus() } }
}
