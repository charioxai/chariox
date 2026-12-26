// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Bounded single-slot dormant App host shell cache (Row 1600 Step 2).
// Holds at most ONE verified empty static host + srcdoc document (CSS + passive bootstrap only;
// ZERO App JS executed, ZERO timers, ZERO kernel UserAppView held while closed), adopted without reload
// via Element.prototype.moveBefore on reopen after fresh kernel authorization confirms exact package & generation.
import { prepareDormantAppView, type AppViewTheme, type DormantAppView } from "@chariox/app-view-host/client.mjs"
import type { KernelId } from "@chariox/terminal-domain"

export const APP_VIEW_STANDBY_TTL_MS = 60_000
export const APP_VIEW_STANDBY_WARM_DELAY_MS = 60

export interface AppViewStandbyIdentity {
  readonly kernelId: KernelId
  readonly installationId: string
  readonly packageDigest: string
  readonly generation: string
  readonly trust: unknown
  readonly allowedOrigins: readonly string[]
  readonly theme: AppViewTheme
}

export interface AppViewStandbySpec extends AppViewStandbyIdentity {
  readonly hostUrl: string
  readonly bundle: unknown
}

interface StandbyEntry {
  readonly key: string
  readonly kernelId: KernelId
  readonly installationId: string
  readonly themeKey: string
  readonly dormant: DormantAppView
  readonly ttlTimer: ReturnType<typeof setTimeout>
}

interface DocumentStandbyState {
  container: HTMLDivElement | null
  warmTimer: ReturnType<typeof setTimeout> | null
  pendingHint: { readonly kernelId: KernelId; readonly installationId: string; readonly themeKey: string } | null
  entry: StandbyEntry | null
  listening: boolean
  onVisibilityChange: (() => void) | null
  onPageHide: (() => void) | null
}

const byDocument = new WeakMap<Document, DocumentStandbyState>()

export function supportsAppViewStandby(container?: Element | null): boolean {
  if (container && typeof (container as Element & { moveBefore?: unknown }).moveBefore === "function") return true
  return typeof Element !== "undefined" && typeof (Element.prototype as Element & { moveBefore?: unknown }).moveBefore === "function"
}

function trustIdentityKey(trust: unknown): string {
  if (!trust || typeof trust !== "object") return ""
  const rec = trust as Record<string, unknown>
  return JSON.stringify([
    typeof rec.publisherId === "string" ? rec.publisherId : "",
    typeof rec.keyId === "string" ? rec.keyId : "",
    typeof rec.contentDigest === "string" ? rec.contentDigest : "",
    typeof rec.publicKey === "string" ? rec.publicKey : "",
  ])
}

export function appViewStandbyThemeKey(theme: AppViewTheme): string {
  const tokenEntries = theme.tokens ? Object.entries(theme.tokens).sort(([a], [b]) => a.localeCompare(b)) : []
  return JSON.stringify([theme.base, theme.look ?? "", tokenEntries])
}

export function appViewStandbyKey(identity: AppViewStandbyIdentity): string {
  return JSON.stringify([
    identity.kernelId,
    identity.installationId,
    identity.packageDigest,
    identity.generation,
    trustIdentityKey(identity.trust),
    identity.allowedOrigins,
    appViewStandbyThemeKey(identity.theme),
  ])
}

function getState(doc: Document): DocumentStandbyState {
  let state = byDocument.get(doc)
  if (!state) {
    state = {
      container: null,
      warmTimer: null,
      pendingHint: null,
      entry: null,
      listening: false,
      onVisibilityChange: null,
      onPageHide: null,
    }
    byDocument.set(doc, state)
  }
  return state
}

function ensureLifecycleListeners(doc: Document, state: DocumentStandbyState): void {
  if (state.listening) return
  state.listening = true
  const onVisibilityChange = () => {
    if (doc.visibilityState === "hidden") clearAppViewStandby(doc)
  }
  const onPageHide = () => clearAppViewStandby(doc)
  state.onVisibilityChange = onVisibilityChange
  state.onPageHide = onPageHide
  doc.addEventListener?.("visibilitychange", onVisibilityChange)
  doc.defaultView?.addEventListener?.("pagehide", onPageHide)
}

function removeLifecycleListeners(doc: Document, state: DocumentStandbyState): void {
  if (!state.listening) return
  state.listening = false
  if (state.onVisibilityChange) doc.removeEventListener?.("visibilitychange", state.onVisibilityChange)
  if (state.onPageHide) doc.defaultView?.removeEventListener?.("pagehide", state.onPageHide)
  state.onVisibilityChange = null
  state.onPageHide = null
}

function disposeEntry(state: DocumentStandbyState): void {
  if (!state.entry) return
  clearTimeout(state.entry.ttlTimer)
  state.entry.dormant.dispose()
  state.entry = null
}

function removeContainerIfIdle(state: DocumentStandbyState): void {
  if (state.entry || state.warmTimer !== null) return
  if (state.container) {
    state.container.remove()
    state.container = null
  }
}

export function clearAppViewStandby(doc?: Document | null): void {
  const target = doc ?? (typeof document !== "undefined" ? document : null)
  if (!target) return
  const state = byDocument.get(target)
  if (!state) return
  if (state.warmTimer !== null) {
    clearTimeout(state.warmTimer)
    state.warmTimer = null
  }
  state.pendingHint = null
  disposeEntry(state)
  removeContainerIfIdle(state)
  removeLifecycleListeners(target, state)
}

/** True when a matching dormant shell is already loaded (so mount can skip preloading a second static host iframe). */
export function hasAppViewStandbyHint(doc: Document, kernelId: KernelId, installationId: string): boolean {
  const state = byDocument.get(doc)
  if (!state?.entry) return false
  return state.entry.kernelId === kernelId && state.entry.installationId === installationId && state.entry.dormant.isUsable()
}

/**
 * Schedules preparation of at most ONE dormant trusted App shell after clean window close.
 * Never runs App JS, never touches the kernel, and is a no-op when `moveBefore` is unavailable.
 */
export function scheduleAppViewStandby(
  doc: Document,
  spec: AppViewStandbySpec,
  options?: { readonly warmDelayMs?: number; readonly ttlMs?: number; readonly prepare?: typeof prepareDormantAppView },
): void {
  if (!doc.body || doc.visibilityState === "hidden" || !supportsAppViewStandby(doc.body)) return
  const state = getState(doc)
  // Strict LRU cap = 1: cancel any pending warm-up and evict any prior App's standby shell immediately.
  if (state.warmTimer !== null) {
    clearTimeout(state.warmTimer)
    state.warmTimer = null
  }
  disposeEntry(state)
  ensureLifecycleListeners(doc, state)

  const key = appViewStandbyKey(spec)
  const themeKey = appViewStandbyThemeKey(spec.theme)
  state.pendingHint = { kernelId: spec.kernelId, installationId: spec.installationId, themeKey }
  const warmDelayMs = Math.max(0, options?.warmDelayMs ?? APP_VIEW_STANDBY_WARM_DELAY_MS)
  const ttlMs = Math.max(1, options?.ttlMs ?? APP_VIEW_STANDBY_TTL_MS)
  const prepare = options?.prepare ?? prepareDormantAppView

  const startWarm = () => {
    state.warmTimer = null
    state.pendingHint = null
    if (!doc.body || doc.visibilityState === "hidden") {
      removeContainerIfIdle(state)
      return
    }
    if (!state.container || !state.container.isConnected) {
      const host = doc.createElement("div")
      host.className = "app-view-standby-host"
      host.setAttribute("data-app-view-standby", "")
      host.setAttribute("aria-hidden", "true")
      host.inert = true
      doc.body.append(host)
      state.container = host
    }
    try {
      const dormant = prepare(state.container, {
        hostUrl: spec.hostUrl,
        bundle: spec.bundle,
        trust: spec.trust,
        allowedOrigins: spec.allowedOrigins,
        theme: spec.theme,
      })
      const ttlTimer = setTimeout(() => {
        if (state.entry?.dormant === dormant) clearAppViewStandby(doc)
      }, ttlMs)
      state.entry = {
        key,
        kernelId: spec.kernelId,
        installationId: spec.installationId,
        themeKey,
        dormant,
        ttlTimer,
      }
      void dormant.ready.catch(() => {
        if (state.entry?.dormant === dormant) clearAppViewStandby(doc)
      })
    } catch {
      clearAppViewStandby(doc)
    }
  }

  if (warmDelayMs === 0) startWarm()
  else state.warmTimer = setTimeout(startWarm, warmDelayMs)
}

/**
 * Claims the dormant shell only on an exact cryptographic + theme match (take-once).
 * Any mismatch (App update, digest change, theme change, different App) evicts the stale shell immediately.
 */
export function takeAppViewStandby(doc: Document, identity: AppViewStandbyIdentity): DormantAppView | null {
  const state = byDocument.get(doc)
  if (!state) return null
  if (state.warmTimer !== null) {
    clearTimeout(state.warmTimer)
    state.warmTimer = null
    state.pendingHint = null
  }
  const entry = state.entry
  if (!entry) {
    removeContainerIfIdle(state)
    return null
  }
  const expectedKey = appViewStandbyKey(identity)
  clearTimeout(entry.ttlTimer)
  state.entry = null
  if (entry.key !== expectedKey || !entry.dormant.isUsable()) {
    entry.dormant.dispose()
    removeContainerIfIdle(state)
    return null
  }
  return entry.dormant
}
