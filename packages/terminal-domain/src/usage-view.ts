// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { providerFamilyName } from "./launch/provider-catalog.js"
// Presentation facts shared by every renderer of the kernel usage references.
import type { AgentUsageSnapshot, UsageAccount, UsageMeter } from "./usage-reference.js"
import type { KernelId } from "./platform/kernel-link.js"
import { kernelIsListed, type KernelsState } from "./navigator/kernels-store.js"

export interface NamedUsageAccount extends UsageAccount { readonly kernelId: KernelId; readonly kernelName: string }
export interface UsageMeterView { readonly id: string; readonly text: string; readonly title: string; readonly percent: number | null; readonly observedAtMs: number }
export interface UsageAccountView { readonly key: string; readonly name: string; readonly kernelName: string; readonly status: string; readonly statusTitle: string; readonly meters: readonly UsageMeterView[] }
export interface ProviderUsageView { readonly provider: string; readonly label: string; readonly accounts: readonly UsageAccountView[] }
export interface AgentContextView { readonly percent: string; readonly label: string; readonly title: string }
export interface ExecutionRouteView { readonly target: string; readonly via?: string; readonly targetReachable: boolean | null; readonly viaReachable: boolean; readonly label: string }

let localeDateTimeFormatter: Intl.DateTimeFormat | null = null
let localeNumberFormatter: Intl.NumberFormat | null = null
const formatLocaleDateTime = (ms: number) =>
  (localeDateTimeFormatter ??= new Intl.DateTimeFormat(undefined, { year: "numeric", month: "numeric", day: "numeric", hour: "numeric", minute: "2-digit", second: "2-digit" })).format(ms)
const formatLocaleNumber = (value: number) =>
  (localeNumberFormatter ??= new Intl.NumberFormat()).format(value)

export function providerUsageView(accounts: readonly NamedUsageAccount[]): readonly ProviderUsageView[] {
  const grouped = new Map<string, NamedUsageAccount[]>()
  for (const account of accounts) {
    const key = `${account.provider}:${account.account_id}`
    let bucket = grouped.get(key)
    if (!bucket) { bucket = []; grouped.set(key, bucket) }
    bucket.push(account)
  }
  const rows = [...grouped.entries()].map(([key, copies]) => {
    // A report can update the numbers without changing the row's name or key.
    copies.sort((a, b) => a.profile_id.localeCompare(b.profile_id) || a.kernelId.localeCompare(b.kernelId))
    const account = copies[0]!
    const signedIn = copies.find(copy => copy.auth_state === "authenticated")
    const meters = new Map<string, UsageMeter>()
    for (const copy of copies) for (const meter of copy.usage.meters ?? []) {
      if (meterText(meter) !== null && (!meters.has(meter.meter_id) || meters.get(meter.meter_id)!.observed_at_ms < meter.observed_at_ms)) meters.set(meter.meter_id, meter)
    }
    return { provider: account.provider, key, name: [account.label, account.identity_summary?.trim()].filter(Boolean).join(" · "), kernelName: [...new Set(copies.map(copy => copy.kernelName))].sort().join(", "),
      status: accountStatus(signedIn ?? account),
      statusTitle: [...new Set(copies.flatMap(copy => copy.services.filter(service => service.auth_state === "authenticated").map(service => service.label)))].sort().join(", "),
      meters: [...meters.values()].sort((a, b) => (a.window_duration_minutes ?? Number.MAX_SAFE_INTEGER) - (b.window_duration_minutes ?? Number.MAX_SAFE_INTEGER) || a.meter_id.localeCompare(b.meter_id)).map(meter => ({
        id: meter.meter_id, text: `${meter.label} ${meterText(meter)}`, title: [meter.resets_at_ms ? `Resets ${formatLocaleDateTime(meter.resets_at_ms)}` : "", `Observed ${formatLocaleDateTime(meter.observed_at_ms)}`].filter(Boolean).join(" · "), percent: typeof meter.used_percent === "number" ? Math.max(0, Math.min(100, meter.used_percent)) : null, observedAtMs: meter.observed_at_ms,
      })),
    }
  }).sort((a, b) => a.name.localeCompare(b.name) || a.key.localeCompare(b.key))
  const byProvider = new Map<string, typeof rows>()
  for (const row of rows) {
    let bucket = byProvider.get(row.provider)
    if (!bucket) { bucket = []; byProvider.set(row.provider, bucket) }
    bucket.push(row)
  }
  return [...byProvider.keys()].sort().map(provider => ({
    provider, label: providerFamilyName(provider),
    accounts: byProvider.get(provider)!,
  }))
}
function accountStatus(account: NamedUsageAccount): string {
  switch (account.auth_state) {
    case "not_configured": return "Not signed in"
    case "unknown": return "Sign-in not checked"
    case "expired": return "Sign in again"
    case "error": return "Sign-in unavailable"
    default: {
      const services = account.services.filter(service => service.auth_state === "authenticated").map(service => service.label).sort()
      if (services.length || account.provider === "opencode" || account.provider === "antigravity") return "Login saved"
      return account.usage.availability === "error" ? "Not measured yet" : account.usage.observed_at_ms === undefined ? "Usage not checked" : "Usage not reported"
    }
  }
}
/** How long ago a reading was taken, for "updated 3 min ago". */
export function usageAge(observedAtMs: number, nowMs: number): string {
  const minutes = Math.max(0, Math.floor((nowMs - observedAtMs) / 60_000))
  if (minutes < 1) return "just now"
  if (minutes < 60) return `${minutes} min ago`
  if (minutes < 24 * 60) return `${Math.floor(minutes / 60)} h ago`
  return `${Math.floor(minutes / (24 * 60))} d ago`
}
function meterText(meter: UsageMeter): string | null {
  const rolling = meter.kind === "rolling_limit" && typeof meter.window_duration_minutes === "number" && meter.window_duration_minutes > 0
  if (rolling && typeof meter.used_percent === "number" && Number.isFinite(meter.used_percent)) return `${meter.used_percent}%`
  // The window ended after the last reading, so its percent no longer describes the account.
  if (rolling && meter.state === "unknown") return "not measured yet"
  if (meter.kind === "credit_balance" && typeof meter.remaining === "number" && Number.isFinite(meter.remaining)) return `${meter.remaining}${meter.unit ? ` ${meter.unit}` : ""}`
  return null
}
export function agentContextView(context: AgentUsageSnapshot["context"]): AgentContextView | null {
  if (!context?.limit_tokens) return null
  const percent = Math.max(0, Math.min(100, Math.round(context.used_tokens / context.limit_tokens * 100)))
  return { percent: `${percent}%`, label: `${percent}% of context used`, title: `${formatLocaleNumber(context.used_tokens)} / ${formatLocaleNumber(context.limit_tokens)} tokens` }
}
/** `homeKernelId` is the kernel the agent's Room is on. A machine counts as reachable until it is determined lost: one not heard from yet is not unreachable. */
export function executionRouteView(kernels: KernelsState, route: AgentUsageSnapshot["route"] | undefined, kernelName: string, homeKernelId: KernelId): ExecutionRouteView {
  const home = kernels.byId[homeKernelId]
  const reachable = home ? kernelIsListed(home) : false
  // A listed kernel is called what the directory calls it (its alias); the name the route reports is the kernel's own.
  const targetKernel = route ? kernels.byId[route.target_kernel_id] : undefined
  const viaKernel = route?.via_kernel_id ? kernels.byId[route.via_kernel_id] : undefined
  const target = targetKernel?.name ?? route?.target ?? kernelName, via = route?.via ? viaKernel?.name ?? route.via : undefined
  const targetReachable = !via ? reachable : targetKernel ? kernelIsListed(targetKernel) : null
  return { target, via, targetReachable, viaReachable: reachable, label: `Machine: ${target}${via ? ` via ${via}` : ""} ${targetReachable === null ? "status unknown" : targetReachable ? "reachable" : "unreachable"}` }
}
