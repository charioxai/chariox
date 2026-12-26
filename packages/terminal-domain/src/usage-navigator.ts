// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the System and Prompt bars show of kernel usage. The Prompt bar's agent reads
// when it opens and when its turn ends. The System bar's accounts read when it opens
// and, because only an open menu shows their numbers, when the menu opens or a turn
// ends under it. Which accounts exist is read again when a kernel's account list
// changes, menu open or not. Nothing polls and no session event is read.
import type { Navigator } from "./navigator/navigator.js"
import type { AgentRef } from "./prompt-target.js"
import type { ClientStorage, ClientStorageKey } from "./platform/client-storage.js"
import type { KernelId } from "./platform/kernel-link.js"
import { createStore } from "./store.js"
import { onTurnEnd } from "./turn-end.js"
import { accountUsageFreshness, agentUsageReference, isAccountUsageStale, providerUsageReference, validUsageAccounts, type AccountUsageFreshness, type AccountUsageSummary, type AgentUsageSnapshot, type UsageAccount, type UsageAlertRule } from "./usage-reference.js"
import { openUsage, usageReadable, PROVIDER_ACCOUNTS_PROTOCOL, type UsageReading, type UsageRefreshOptions, type UsageTiming } from "./usage-link.js"
import { kernelConnectivity, type KernelItem } from "./navigator/kernels-store.js"
import { subscribeProviderRegistry } from "./launch/provider-catalog.js"
import { providerUsageView, type ProviderUsageView } from "./usage-view.js"

export interface ProviderUsageReading {
  readonly providers: readonly ProviderUsageView[]
  /** Aggregated usage and burn rate per kernel/provider/profile_id for Settings > Accounts. */
  readonly accountSummaries: Readonly<Record<string, AccountUsageSummary>>
  /** Freshness metadata (observation time, window duration, reset boundary, kernel stale flag) per account key. */
  readonly accountUsageFreshness: Readonly<Record<string, AccountUsageFreshness>>
  /** Active person-set usage notification rules per kernel/provider/profile_id (row 537). */
  readonly accountAlerts: Readonly<Record<string, UsageAlertRule>>
  readonly error: string | null
  /** Shown values were kept from before: stored by an earlier visit or from before the kernel link dropped. */
  readonly stale: boolean
  /** Nothing is known yet, neither stored nor answered. */
  readonly pending: boolean
}

const STALE_REFRESH_COOLDOWN_MS = 60_000

export interface UsagePersistence { readonly storage: ClientStorage; readonly principal: string }

interface KnownAccounts { readonly id: KernelId; readonly name: string; readonly accounts: readonly UsageAccount[] }
/** The last accounts each kernel reported, for the first frame of the next visit. */
function knownAccountsKey(principal: string): ClientStorageKey<readonly KnownAccounts[]> {
  return {
    name: `chariox.os.v1.provider-usage:${encodeURIComponent(principal)}`,
    parse(stored) {
      try {
        const value = JSON.parse(stored) as { principal?: unknown; kernels?: unknown }
        const kernels = value.kernels
        return value.principal === principal && Array.isArray(kernels) && kernels.every(k => typeof k?.id === "string" && typeof k.name === "string" && validUsageAccounts(k.accounts)) ? kernels as KnownAccounts[] : undefined
      } catch { return undefined }
    },
    serialize: kernels => JSON.stringify({ principal, kernels }),
  }
}

// Constructed during rendering, activated only by the renderer's committed lifecycle.
export function agentUsageForNavigator(navigator: Pick<Navigator, "kernels" | "agents" | "openViewLink">, agent: AgentRef | null, timing?: UsageTiming) {
  const state = createStore<UsageReading<AgentUsageSnapshot>>({ snapshot: null, error: null })
  let stop = () => {}
  let active = false
  let refresh = () => {}
  return { state, refresh() { refresh() }, start() {
    if (active || !agent) return
    active = true
    const usage = openUsage(navigator, agent.kernelId, link => agentUsageReference(link, agent.sessionId, agent.agentId), timing)
    const publish = () => state.update(() => usage.state.get())
    const unsubscribe = usage.state.subscribe(publish)
    const stopTurns = onTurnEnd(navigator.agents, end => { if (end.kernelId === agent.kernelId && end.roomId === agent.sessionId && end.agentId === agent.agentId) usage.refresh() })
    refresh = usage.refresh
    stop = () => { unsubscribe(); stopTurns(); refresh = () => {}; usage.close() }
    publish()
  }, close() { stop(); stop = () => {}; active = false; state.update(() => ({ snapshot: null, error: null })) } }
}

export function providerUsageForNavigator(navigator: Pick<Navigator, "kernels" | "agents" | "directoryPhase" | "accountIdentities" | "openViewLink">, persistence: UsagePersistence, timing?: UsageTiming) {
  const key = knownAccountsKey(persistence.principal)
  const values = new Map<KernelId, KnownAccounts>((persistence.storage.read(key) ?? []).map(known => [known.id, known]))
  const revisions = new Map<KernelId, number>()
  const lastStaleRefresh = new Map<KernelId, { readonly revision: number; readonly atMs: number }>()
  const fresh = new Set<KernelId>()
  const failures = new Map<KernelId, string>()
  let sessions = new Map<KernelId, { readonly refresh: (options?: UsageRefreshOptions) => void; readonly close: () => void }>()
  let stopKernels = () => {}, stopDirectory = () => {}, stopTurns = () => {}, stopAccounts = () => {}, stopRegistry = () => {}, active = false, menuOpen = false
  // A kernel that is still connecting, or connected and not yet answered, may still show buttons.
  const undecided = (kernel: KernelItem) => {
    const state = kernelConnectivity(kernel).state
    return state === "unknown" || state === "connecting" || state === "reconnecting" || (usageReadable(kernel) && !fresh.has(kernel.id))
  }
  const reading = (): ProviderUsageReading => {
    const kernels = navigator.kernels.get()
    const accounts: (UsageAccount & { readonly kernelId: KernelId; readonly kernelName: string })[] = []
    const accountSummaries: Record<string, AccountUsageSummary> = {}
    const accountUsageFreshnessMap: Record<string, AccountUsageFreshness> = {}
    const accountAlerts: Record<string, UsageAlertRule> = {}
    let stale = false
    for (const { id, name, accounts: kernelAccounts } of values.values()) {
      const remembered = !fresh.has(id)
      if (kernelAccounts.length > 0 && remembered) stale = true
      const kernelName = kernels.byId[id]?.name ?? name
      for (let i = 0; i < kernelAccounts.length; i++) {
        const account = kernelAccounts[i]!
        accounts.push({ ...account, kernelId: id, kernelName })
        const accountKey = `${id}:${account.provider}:${account.profile_id}`
        if (account.summary) accountSummaries[accountKey] = account.summary
        const freshness = accountUsageFreshness(account, { remembered })
        if (freshness) accountUsageFreshnessMap[accountKey] = freshness
        if (account.alert) accountAlerts[accountKey] = account.alert
      }
    }
    let error: string | null = null
    if (failures.size > 0) {
      const lines: string[] = []
      for (let i = 0; i < kernels.order.length; i++) {
        const id = kernels.order[i]!
        const failure = failures.get(id)
        if (failure !== undefined) lines.push(`Cannot read ${kernels.byId[id]!.name} provider usage: ${failure}`)
      }
      if (lines.length > 0) error = lines.join("\n")
    }
    let pending = false
    if (values.size === 0 && failures.size === 0) {
      if (kernels.order.length === 0) {
        pending = true
      } else {
        for (let i = 0; i < kernels.order.length; i++) {
          if (undecided(kernels.byId[kernels.order[i]!]!)) { pending = true; break }
        }
      }
    }
    return {
      providers: providerUsageView(accounts), accountSummaries, accountUsageFreshness: accountUsageFreshnessMap, accountAlerts, error, stale, pending,
    }
  }
  const state = createStore<ProviderUsageReading>(reading())
  const publish = () => state.update(() => reading())
  const watch = (kernel: KernelItem) => {
    const id = kernel.id
    const usage = openUsage(navigator, id, link => providerUsageReference(link), timing)
    const stopReading = usage.state.subscribe(() => {
      const { snapshot, error } = usage.state.get()
      if (error) { failures.set(id, error); fresh.delete(id) } else failures.delete(id)
      if (snapshot && !error) remember(id, navigator.kernels.get().byId[id]?.name ?? kernel.name, snapshot)
      publish()
    })
    sessions.set(id, { refresh: usage.refresh, close: () => { stopReading(); usage.close() } })
  }
  const remember = (id: KernelId, name: string, accounts: readonly UsageAccount[]) => {
    values.set(id, { id, name, accounts })
    revisions.set(id, (revisions.get(id) ?? 0) + 1)
    fresh.add(id)
    persistence.storage.write(key, [...values.values()])
  }
  // Cache-first: a remembered reading is read again; otherwise the stale rule decides, and an unknown age is never fresh.
  const kernelNeedsRead = (id: KernelId, nowMs: number): boolean => {
    if (!fresh.has(id)) return true
    const known = values.get(id)
    if (!known) return true
    return known.accounts.some(account => {
      const freshness = accountUsageFreshness(account) ?? undefined
      if (isAccountUsageStale(freshness, nowMs)) return true
      // Credit summaries are computed on each read, so only a metered reading has an age to be unknown.
      const metered = account.summary ? account.summary.unit_kind !== "credit" : Boolean(account.usage.meters?.length)
      return metered && (freshness?.observedAtMs ?? null) === null
    })
  }
  const refreshIfStale = (kernelId?: KernelId, nowMs = Date.now()): boolean => {
    const ids = kernelId ? (sessions.has(kernelId) ? [kernelId] : []) : [...sessions.keys()]
    let triggered = false
    for (const id of ids) {
      if (!kernelNeedsRead(id, nowMs)) continue
      const revision = revisions.get(id) ?? 0
      const previous = lastStaleRefresh.get(id)
      if (previous && previous.revision === revision && nowMs - previous.atMs < STALE_REFRESH_COOLDOWN_MS) continue
      lastStaleRefresh.set(id, { revision, atMs: nowMs })
      sessions.get(id)?.refresh({ active: true })
      triggered = true
    }
    return triggered
  }
  const reconcile = () => {
    const kernels = navigator.kernels.get()
    for (const [id, session] of sessions) if (!kernels.byId[id]) { session.close(); sessions.delete(id); fresh.delete(id); failures.delete(id); revisions.delete(id); lastStaleRefresh.delete(id) }
    for (let i = 0; i < kernels.order.length; i++) {
      const id = kernels.order[i]!
      const kernel = kernels.byId[id]!
      if (!sessions.has(id)) watch(kernel)
      // A kernel older than the provider-account protocol has no buttons to show, and is remembered as having none so the next visit reserves no room for them.
      const connectivity = kernelConnectivity(kernel)
      if (connectivity.state === "connected" && connectivity.protocol !== null && connectivity.protocol < PROVIDER_ACCOUNTS_PROTOCOL && !fresh.has(id)) remember(id, kernel.name, [])
    }
    // Values of a kernel whose link is not ready are kept, now marked as from before.
    for (const id of fresh) { const kernel = kernels.byId[id]; if (!kernel || !usageReadable(kernel)) fresh.delete(id) }
    // Kernels remembered from the last visit stay until the directory has been read.
    if (navigator.directoryPhase.get().state === "ready") for (const id of values.keys()) if (!kernels.byId[id]) values.delete(id)
    publish()
  }
  // Which buttons exist is the kernel's account list: read it again when that list changes, whether or not a menu is open.
  let identities = navigator.accountIdentities.get()
  const accountsChanged = () => {
    const now = navigator.accountIdentities.get()
    for (const key in now) {
      if (!Object.prototype.hasOwnProperty.call(now, key)) continue
      const id = key as KernelId
      if (id in identities && identities[id] !== now[id]) sessions.get(id)?.refresh()
    }
    identities = now
  }
  return {
    state,
    refreshKernel(kernelId: KernelId) {
      sessions.get(kernelId)?.refresh()
    },
    /** Re-reads only kernels whose usage is remembered, stale (isAccountUsageStale) or of unknown age. */
    refreshIfStale,
    /** An open menu shows the numbers: read them again now and at each turn end while it stays open. */
    setMenuOpen(open: boolean) {
      if (open && !menuOpen) for (const session of sessions.values()) session.refresh({ active: true })
      menuOpen = open
    },
    start() {
      if (active) return
      active = true
      stopKernels = navigator.kernels.subscribe(reconcile)
      stopDirectory = navigator.directoryPhase.subscribe(reconcile)
      identities = navigator.accountIdentities.get()
      stopAccounts = navigator.accountIdentities.subscribe(accountsChanged)
      stopTurns = onTurnEnd(navigator.agents, end => { if (menuOpen) sessions.get(end.kernelId)?.refresh() })
      stopRegistry = subscribeProviderRegistry(publish)
      reconcile()
    },
    close() {
      stopKernels(); stopDirectory(); stopTurns(); stopAccounts(); stopRegistry()
      stopRegistry = () => {}
      for (const session of sessions.values()) session.close()
      sessions = new Map(); fresh.clear(); failures.clear(); revisions.clear(); lastStaleRefresh.clear(); active = false; menuOpen = false
    },
  }
}
