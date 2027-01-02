// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useMemo, useRef, useSyncExternalStore } from "react"
import { agentUsageForNavigator, isKernelAwayMessage, providerUsageForNavigator, type AgentUsageSnapshot, type AgentRef, type ClientStorage, type KernelId, type Navigator, type ProviderUsageReading } from "@chariox/terminal-domain"
import { useStore } from "./use-store.js"
import { reportBackgroundReadError } from "./ui-error.js"

export function useAgentUsage(navigator: Navigator, agent: AgentRef | null) {
  const known = useRef(new Map<string, AgentUsageSnapshot>())
  const key = agent ? JSON.stringify([agent.kernelId, agent.sessionId, agent.agentId]) : null
  const usage = useMemo(() => agentUsageForNavigator(navigator, agent), [navigator, agent?.kernelId, agent?.sessionId, agent?.agentId])
  const reading = useStore(usage.state)
  useEffect(() => { usage.start(); return () => usage.close() }, [usage])
  useEffect(() => navigator.prompts.configurationChanges.subscribe(() => { const change = navigator.prompts.configurationChanges.get(); if (change && agent && change.kernelId === agent.kernelId && change.sessionId === agent.sessionId && (!change.agentId || change.agentId === agent.agentId)) usage.refresh() }), [navigator, usage, agent?.kernelId, agent?.sessionId, agent?.agentId])
  useEffect(() => { if (reading.error && !isKernelAwayMessage(reading.error)) reportBackgroundReadError("agent-usage", reading.error) }, [reading.error])
  if (key && reading.snapshot) known.current.set(key, reading.snapshot)
  return { snapshot: reading.snapshot ?? (key ? known.current.get(key) ?? null : null), refresh: usage.refresh }
}

type SharedProviderUsage = { readonly model: ReturnType<typeof providerUsageForNavigator>; refs: number; openMenus: number }
const sharedProviderUsage = new WeakMap<Navigator, Map<string, SharedProviderUsage>>()

function acquireProviderUsage(navigator: Navigator, storage: ClientStorage, principal: string): SharedProviderUsage {
  let byPrincipal = sharedProviderUsage.get(navigator)
  if (!byPrincipal) { byPrincipal = new Map(); sharedProviderUsage.set(navigator, byPrincipal) }
  let entry = byPrincipal.get(principal)
  if (!entry) { entry = { model: providerUsageForNavigator(navigator, { storage, principal }), refs: 0, openMenus: 0 }; byPrincipal.set(principal, entry) }
  return entry
}

export type ProviderUsageStateStore = {
  readonly get: () => ProviderUsageReading
  readonly subscribe: (listener: () => void) => () => void
}

export type ProviderUsageAccountsSlice = Pick<ProviderUsageReading, "accountSummaries" | "accountUsageFreshness" | "accountAlerts">

const emptyProviderUsage: ProviderUsageReading = { providers: [], accountSummaries: {}, accountUsageFreshness: {}, accountAlerts: {}, error: null, stale: false, pending: true }
export const emptyProviderUsageAccounts: ProviderUsageAccountsSlice = emptyProviderUsage
const emptyProviderUsageStore: ProviderUsageStateStore = { get: () => emptyProviderUsage, subscribe: () => () => {} }

function retainProviderUsage(navigator: Navigator, principal: string, entry: SharedProviderUsage): () => void {
  let byPrincipal = sharedProviderUsage.get(navigator)
  if (!byPrincipal) { byPrincipal = new Map(); sharedProviderUsage.set(navigator, byPrincipal) }
  if (entry.refs === 0) {
    byPrincipal.set(principal, entry)
    entry.model.start()
  }
  entry.refs += 1
  return () => {
    entry.refs -= 1
    if (entry.refs <= 0) {
      entry.model.close()
      const current = sharedProviderUsage.get(navigator)
      if (current?.get(principal) === entry) current.delete(principal)
    }
  }
}

function makeSetMenuOpen(entry: SharedProviderUsage | null): (open: boolean) => void {
  if (!entry) return () => {}
  let mine = false
  return (open: boolean) => {
    if (open === mine) return
    mine = open
    const wasOpen = entry.openMenus > 0
    entry.openMenus = Math.max(0, entry.openMenus + (open ? 1 : -1))
    entry.model.setMenuOpen(entry.openMenus > 0)
    // When another usage viewer (e.g. Agents panel) already held openMenus > 0, opening
    // Settings → Accounts still refreshes any stale or unknown-age reading on demand.
    if (open && wasOpen) entry.model.refreshIfStale()
  }
}

export function useProviderUsage(navigator: Navigator, storage: ClientStorage, principal: string) {
  const entry = useMemo(() => acquireProviderUsage(navigator, storage, principal), [navigator, storage, principal])
  const reading = useStore(entry.model.state)
  useEffect(() => retainProviderUsage(navigator, principal, entry), [entry, navigator, principal])
  useEffect(() => {
    // A kernel without usage data is left out of the menu; the reason is for the log.
    const message = reading.error?.split("\n").filter(error => !isKernelAwayMessage(error)).join("\n")
    if (message) console.warn("Provider usage unavailable", message)
  }, [reading.error])
  const setMenuOpen = useMemo(() => makeSetMenuOpen(entry), [entry])
  const refreshKernel = useCallback((kernelId: KernelId) => { entry.model.refreshKernel(kernelId) }, [entry])
  return { reading, setMenuOpen, refreshKernel }
}

/** Subscribes to only the Settings -> Accounts usage slice so unrelated pending/stale/error ticks do not re-render Settings. */
export function useProviderUsageAccounts(state?: ProviderUsageStateStore): ProviderUsageAccountsSlice {
  const store = state ?? emptyProviderUsageStore
  const cached = useRef<ProviderUsageAccountsSlice>(emptyProviderUsageAccounts)
  return useSyncExternalStore(
    store.subscribe,
    () => {
      const reading = store.get()
      const prev = cached.current
      if (
        prev.accountSummaries === reading.accountSummaries
        && prev.accountUsageFreshness === reading.accountUsageFreshness
        && prev.accountAlerts === reading.accountAlerts
      ) {
        return prev
      }
      const next: ProviderUsageAccountsSlice = {
        accountSummaries: reading.accountSummaries,
        accountUsageFreshness: reading.accountUsageFreshness,
        accountAlerts: reading.accountAlerts,
      }
      cached.current = next
      return next
    },
  )
}

/** Subscribes to only `accountSummaries` for the Agents panel while it is mounted. */
export function useProviderUsageSummaries(state?: ProviderUsageStateStore): ProviderUsageReading["accountSummaries"] {
  const store = state ?? emptyProviderUsageStore
  return useSyncExternalStore(store.subscribe, () => store.get().accountSummaries)
}

const noopSubscribe = () => () => {}

/** Subscribes only to whether provider usage is still undecided on a fresh visit (no cached reading yet). */
export function useProviderUsagePending(navigator: Navigator, storage: ClientStorage, principal: string | null): boolean {
  const entry = useMemo(() => principal === null ? null : acquireProviderUsage(navigator, storage, principal), [navigator, storage, principal])
  useEffect(() => {
    if (!entry || principal === null) return
    return retainProviderUsage(navigator, principal, entry)
  }, [entry, navigator, principal])
  return useSyncExternalStore(
    entry ? entry.model.state.subscribe : noopSubscribe,
    () => entry ? entry.model.state.get().pending : true,
  )
}

export function useOptionalProviderUsage(navigator: Navigator, storage: ClientStorage, principal: string | null) {
  const entry = useMemo(() => principal === null ? null : acquireProviderUsage(navigator, storage, principal), [navigator, storage, principal])
  const state: ProviderUsageStateStore = entry ? entry.model.state : emptyProviderUsageStore
  useEffect(() => {
    if (!entry || principal === null) return
    return retainProviderUsage(navigator, principal, entry)
  }, [entry, navigator, principal])
  // Settings → Accounts and the Agents panel each hold their own open state: one closing never stops the other's refresh.
  const setMenuOpen = useMemo(() => makeSetMenuOpen(entry), [entry])
  const setPanelOpen = useMemo(() => makeSetMenuOpen(entry), [entry])
  const refreshKernel = useCallback((kernelId: KernelId) => { entry?.model.refreshKernel(kernelId) }, [entry])
  const refreshStaleKernel = useCallback((kernelId: KernelId) => { entry?.model.refreshIfStale(kernelId) }, [entry])
  return { state, setMenuOpen, setPanelOpen, refreshKernel, refreshStaleKernel }
}
