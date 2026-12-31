// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3316: checks whether each owned, online App that declares `ui.links` has its required accounts connected
// (via existing `ListAppAccounts`), caching the boolean in ClientStorage so reloads and scrolls have zero layout shift.
import { useEffect, useMemo, useState } from "react"
import type { ClientStorage, ClientStorageKey, KernelId, Navigator, OutlineKernel } from "@chariox/terminal-domain"
import { readAppConnectNeeds } from "@chariox/terminal-domain/passkeys/app-connect"
import { listAppAccountsRequest } from "@chariox/terminal-domain/passkeys/app-install-follow"

import type { AppLinkDescriptor } from "../app-deep-links.js"
import type { MachineAppEntry } from "../machine-apps.js"

const MAX_CACHED_ENTRIES = 128

const appLinkReadinessStorageKey: ClientStorageKey<Readonly<Record<string, boolean>>> = {
  name: "chariox.appLinkReady.v1",
  parse(stored) {
    try {
      const parsed: unknown = JSON.parse(stored)
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return undefined
      const out: Record<string, boolean> = {}
      let count = 0
      for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
        if (typeof value === "boolean") {
          out[key] = value
          count += 1
          if (count >= MAX_CACHED_ENTRIES) break
        }
      }
      return out
    } catch {
      return undefined
    }
  },
  serialize(value) {
    const trimmed: Record<string, boolean> = {}
    const entries = Object.entries(value).slice(-MAX_CACHED_ENTRIES)
    for (const [key, ready] of entries) trimmed[key] = ready
    return JSON.stringify(trimmed)
  },
}

const readinessKey = (kernelId: string, installationId: string) => `${kernelId}\0${installationId}`
const cacheKey = (kernelId: string, installationId: string, generation?: string) => `${kernelId}\0${installationId}\0${generation ?? ""}`

type AccountChangeListener = (kernelId: KernelId, installationId: string) => void
const accountChangeListeners = new Set<AccountChangeListener>()

/** Notifies live link-readiness observers immediately when an App account is connected or changed. */
export function notifyAppAccountsChanged(kernelId: KernelId, installationId: string): void {
  for (const listener of accountChangeListeners) listener(kernelId, installationId)
}

function readCachedMap(storage?: ClientStorage): Map<string, boolean> {
  const saved = storage?.read(appLinkReadinessStorageKey)
  return saved ? new Map(Object.entries(saved)) : new Map()
}

function writeCachedMap(storage: ClientStorage | undefined, entries: ReadonlyMap<string, boolean>): void {
  if (!storage) return
  const out: Record<string, boolean> = {}
  for (const [key, value] of entries) out[key] = value
  storage.write(appLinkReadinessStorageKey, out)
}

export type LinkReadinessTarget = Pick<AppLinkDescriptor, "installationId" | "generation" | "links" | "online" | "shared"> & {
  readonly kernelId: KernelId
}

/**
 * Returns a map from `${kernelId}\0${installationId}` to whether an App's credentials are connected and ready
 * to claim external `ui.links` URLs. Only owned, online Apps that declare `links` are queried.
 */
export function useAppLinkReadiness(
  navigator: Pick<Navigator, "requestKernel">,
  apps: readonly LinkReadinessTarget[],
  storage?: ClientStorage,
): ReadonlyMap<string, boolean> {
  const targets = useMemo(
    () => apps.filter(app => !app.shared && app.online !== false && Boolean(app.links?.length)),
    [apps],
  )
  const targetSignature = useMemo(
    () => targets.map(app => cacheKey(app.kernelId, app.installationId, app.generation)).join("\n"),
    [targets],
  )
  const [byCacheKey, setByCacheKey] = useState<ReadonlyMap<string, boolean>>(() => readCachedMap(storage))

  useEffect(() => {
    if (targets.length === 0) return
    let ended = false
    const inFlight = new Set<string>()

    const checkOne = (target: LinkReadinessTarget) => {
      if (typeof navigator.requestKernel !== "function") return
      const cKey = cacheKey(target.kernelId, target.installationId, target.generation)
      if (ended || inFlight.has(cKey)) return
      inFlight.add(cKey)
      Promise.resolve()
        .then(() => navigator.requestKernel(target.kernelId, listAppAccountsRequest(target.installationId)))
        .then(answer => {
          if (ended) return
          const needs = readAppConnectNeeds(answer, target.installationId)
          if (needs === null) return
          const ready = needs.length === 0
          setByCacheKey(previous => {
            if (previous.get(cKey) === ready) return previous
            const next = new Map(previous)
            next.set(cKey, ready)
            writeCachedMap(storage, next)
            return next
          })
        }, () => undefined)
        .finally(() => { inFlight.delete(cKey) })
    }

    const checkAll = () => {
      for (const target of targets) checkOne(target)
    }

    checkAll()

    const onAccountChanged: AccountChangeListener = (kernelId, installationId) => {
      for (const target of targets) {
        if (target.kernelId === kernelId && target.installationId === installationId) checkOne(target)
      }
    }
    accountChangeListeners.add(onAccountChanged)

    const onVisibility = () => {
      if (typeof document !== "undefined" && document.visibilityState === "visible") checkAll()
    }
    if (typeof document !== "undefined") document.addEventListener("visibilitychange", onVisibility)

    return () => {
      ended = true
      accountChangeListeners.delete(onAccountChanged)
      if (typeof document !== "undefined") document.removeEventListener("visibilitychange", onVisibility)
    }
  }, [navigator, storage, targetSignature])

  return useMemo(() => {
    const out = new Map<string, boolean>()
    for (const target of targets) {
      const cached = byCacheKey.get(cacheKey(target.kernelId, target.installationId, target.generation))
      out.set(readinessKey(target.kernelId, target.installationId), cached === true)
    }
    return out
  }, [targets, byCacheKey])
}

export const appLinkReadinessKey = readinessKey

/** Attaches online and shared ownership metadata from `kernels` onto installed Apps for link matching. */
export function enrichAppLinkDescriptors(
  apps: readonly MachineAppEntry[],
  kernels: readonly OutlineKernel[],
  unknownOnline = false,
): readonly (AppLinkDescriptor & { readonly kernelId: KernelId })[] {
  const kernelsById = new Map(kernels.map(kernel => [kernel.id, kernel]))
  return apps.map(app => {
    const kernel = kernelsById.get(app.kernelId)
    return {
      ...app,
      online: kernel ? kernel.connectivity.state === "connected" : unknownOnline,
      shared: Boolean(kernel?.shared),
    }
  })
}

/** Combines installed Apps, machine connectivity/ownership, and live account readiness for conversation links. */
export function useAppLinkDescriptors(
  navigator: Pick<Navigator, "requestKernel">,
  apps: readonly MachineAppEntry[],
  kernels: readonly OutlineKernel[],
  storage?: ClientStorage,
): readonly (AppLinkDescriptor & { readonly kernelId: KernelId })[] {
  const enriched = useMemo(() => enrichAppLinkDescriptors(apps, kernels, false), [apps, kernels])
  const readiness = useAppLinkReadiness(navigator, enriched, storage)
  return useMemo(() => (
    enriched.map(app => ({
      ...app,
      linksReady: app.links?.length ? (readiness.get(readinessKey(app.kernelId, app.installationId)) === true) : true,
    }))
  ), [enriched, readiness])
}
