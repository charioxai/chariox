// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Registers this tab as a UI surface on every connected kernel new enough for it, keeps each kernel's copy of its state current, and
// carries out the calls agents send it (UI plan part C, C0). A pop-out is part of its opener's screen and registers nothing.
// The shell loads it as its own chunk at mount (ui-surface-chunk.tsx), not in its first paint.
import { createElement, memo, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactElement } from "react"
import { LOCAL_DAEMON_PROTOCOL_VERSION } from "@chariox/kernel-client/kernel-types"
import { pendingKernelRemovalsResource, type KernelId, type Navigator, type OutlineKernel, type Store } from "@chariox/terminal-domain"
import { activeDesk, activeTabForFrame, type ShellState } from "@chariox/terminal-os-model"
// Imported from its own module, not the package index: only the UI surface's chunks load the hub.
import { createUiSurfaceHub, type UiSurfaceMismatch } from "@chariox/terminal-domain/dist/ui-surface/ui-surface-hub.js"
import { uiSurfaceMinimumProtocolVersion } from "@chariox/terminal-domain/dist/ui-surface/ui-surface-minimum.js"

import { useOptionalDataStore } from "./data-context.js"
import { reportBackgroundReadError } from "../ui-error.js"
import { sendMachineCommand } from "../machines/machine-commands.js"
import { getBrowserChromeState, subscribeBrowserChrome } from "../ui-actions/browser-commands.js"
import { setAgentSetting } from "../ui-actions/agent-setting-action.js"
import { agentPresence } from "../ui-actions/agent-presence-chunk.js"
import type { CarryControls } from "../carry-state.js"
import type { LinkCarrier } from "../link-developer-tool.js"
import { sendSettingsCommand } from "../ui-actions/settings-commands.js"
import type { ShellUiContext } from "../ui-actions/shell-ui-actions.js"
import { createShellUiHost } from "../ui-actions/shell-ui-host.js"
import { shellUiState, uiClientIdentity, type PanelShows, type ShellUiStateInput } from "../ui-actions/shell-ui-state.js"
import type { UiPresence } from "../ui-actions/ui-presence.js"
import { useStore } from "../use-store.js"
import { sendWorkflowCommand } from "../workflows/workflow-commands.js"

/**
 * The kernels this tab registers with: the person's own connected kernels new enough for UI surfaces. A machine another account shared
 * with the person is left out, so that account's agents can neither read this screen nor drive it.
 */
export function uiSurfaceKernels(outline: readonly OutlineKernel[]): readonly KernelId[] {
  return outline.filter(kernel => !kernel.shared && kernel.connectivity.state === "connected"
    && (kernel.connectivity.protocol ?? 0) >= uiSurfaceMinimumProtocolVersion).map(kernel => kernel.id)
}

const emptyLinkCarriers: readonly LinkCarrier[] = []
const noLinkSubscribe = () => () => {}
const noLinkSnapshot = () => emptyLinkCarriers

export type ShellUiSnapshot = Omit<ShellUiStateInput, "identity" | "focusedAtMs" | "viewport" | "panel"> & { readonly panel: Omit<ShellUiStateInput["panel"], "shows"> }

export type ShellUiBaseContext = Omit<ShellUiContext, "reload" | "rebindShortcut" | "carry" | "origin" | "agentSetting" | "workflowCommand" | "machineCommand" | "settingsCommand" | "filesEnv" | "browserCommand" | "browserRegionCommand" | "readPendingKernelRemovals" | "root"> & {
  readonly rebindRef?: { readonly current: ShellUiContext["rebindShortcut"] | null }
  readonly carryRef?: { readonly current: CarryControls | null }
}

function workflowScope(doc: Document, state: ShellState, windowId?: string): HTMLElement | null {
  const id = windowId ?? activeDesk(state).focusedWindowId
  if (!id) return null
  const el = [...doc.querySelectorAll<HTMLElement>("[data-window-id]")].find(w => w.dataset.windowId === id) ?? null
  if (!el) return null
  const frame = state.desks.flatMap(desk => desk.windows).find(candidate => candidate.id === id)
  const tab = frame ? activeTabForFrame(frame) : null
  return (tab ? [...el.querySelectorAll<HTMLElement>("[data-tab-subwindow]")].find(child => child.dataset.tabSubwindow === tab.id) : null) ?? el
}

const mismatchReloadPrefix = "chariox:ui-surface-mismatch-reload:"

function mismatchReloadKey(kernelId: KernelId, protocol: number | null): string {
  return `${mismatchReloadPrefix}${kernelId}:${protocol ?? "unknown"}`
}

function clearMismatchReloadKeys(view: Window, kernelId: KernelId): void {
  try {
    const prefix = `${mismatchReloadPrefix}${kernelId}:`
    const keys: string[] = []
    for (let i = 0; i < view.sessionStorage.length; i += 1) {
      const key = view.sessionStorage.key(i)
      if (key?.startsWith(prefix)) keys.push(key)
    }
    for (const key of keys) view.sessionStorage.removeItem(key)
  } catch {
    // Restricted storage contexts cannot read sessionStorage.
  }
}

const activeCallSelector = "dialog.call-layer, [data-phone-incall], [data-call-state], [data-person-call-banner], [data-person-call-dock-layer], [data-incoming-call-banners]"

/** Reloads at most once per (kernel, protocol) when no call or typed draft would be interrupted. */
function tryAutoReloadOnce(view: Window, host: HTMLElement, reloadKey: string, reloadPage: () => void): boolean {
  const doc = host.ownerDocument
  if (doc.querySelector(activeCallSelector)) return false
  const active = doc.activeElement as HTMLElement | null
  if (active && (active.tagName === "TEXTAREA" || active.tagName === "INPUT" || active.isContentEditable)) {
    const value = "value" in active ? String((active as HTMLInputElement).value ?? "") : (active.textContent ?? "")
    if (value.trim().length > 0) return false
  }
  const promptInput = host.querySelector<HTMLTextAreaElement>("[data-prompt-input]")
  if (promptInput && promptInput.value.trim().length > 0) return false
  try {
    if (view.sessionStorage.getItem(reloadKey) === "1") return false
    view.sessionStorage.setItem(reloadKey, "1")
  } catch {
    return false
  }
  reloadPage()
  return true
}

export interface ReloadNoticeProps {
  readonly kernelId: KernelId
  readonly name: string
  readonly older: "machine" | "page" | null
  readonly onReload: () => void
  readonly onDismiss: () => void
}

export interface UiSurfaceProps {
  readonly host: HTMLElement
  readonly navigator: Pick<Navigator, "openViewLink" | "roomNotice">
  readonly outline: readonly OutlineKernel[]
  /** False in a pop-out and before the shell knows its person. */
  readonly enabled: boolean
  readonly context: ShellUiBaseContext | null
  readonly snapshot: ShellUiSnapshot | null
  /** Where the agents using this screen show; the shell draws its pill and pointer from it. */
  readonly presence: Store<UiPresence>
  /** Called after an agent opens or focuses an App, Browser, Room or window (Row 1372). */
  readonly onSurfaceOpened?: () => void
  /** The agents panel's filters, grouping and search, kept apart so that the panel's keystrokes redraw only this component. */
  readonly panelShows: Store<PanelShows | null>
  /** Override for reloading the page after a version mismatch (defaults to `view.location.reload()`). */
  /** Only a mounted shell presents notices. Headless registration and snapshot readers omit this. */
  readonly ReloadNotice?: (props: ReloadNoticeProps) => ReactElement
  readonly onReloadPage?: () => void
}

/** Draws nothing unless a kernel refused this page's version, in which case it names the side that needs updating. */
export const UiSurface = memo(function UiSurface({ host, navigator, outline, enabled, context, snapshot, presence, onSurfaceOpened, panelShows, ReloadNotice, onReloadPage }: UiSurfaceProps): ReactElement | null {
  const view = host.ownerDocument.defaultView!
  const data = useOptionalDataStore()
  const latest = useRef<ShellUiContext | null>(null)
  // The Room notice shows only when no other notice does, as ShellToasts draws them.
  const roomNotice = useStore(navigator.roomNotice)
  useLayoutEffect(() => {
    latest.current = context ? {
      ...context,
      notice: context.notice ?? (roomNotice ? { dismiss: () => navigator.roomNotice.update(() => null) } : null),
      reload: () => { setTimeout(() => view.location.reload(), 50) },
      rebindShortcut: (action, binding) => context.rebindRef?.current?.(action, binding) ?? { rebound: false, reason: "Shortcuts are not ready yet." },
      carry: context.carryRef?.current ?? null,
      origin: view.location.origin,
      agentSetting: (agent, field, value) => setAgentSetting(navigator as Navigator, agent, field, value),
      workflowCommand: (command, windowId) => sendWorkflowCommand(workflowScope(host.ownerDocument, context.state, windowId), command),
      machineCommand: command => sendMachineCommand(host, command),
      settingsCommand: (selector, command) => sendSettingsCommand(host.ownerDocument, selector, command),
      readPendingKernelRemovals: () => {
        const current = data?.view(pendingKernelRemovalsResource, null, undefined)
        return current?.state === "data" ? current.data : null
      },
    } : null
  })
  const latestSurfaceOpened = useRef(onSurfaceOpened)
  const latestReloadPage = useRef<() => void>(() => view.location.reload())
  useLayoutEffect(() => {
    latestSurfaceOpened.current = onSurfaceOpened
    latestReloadPage.current = onReloadPage ?? (() => view.location.reload())
  })
  const [mismatches, setMismatches] = useState<ReadonlyMap<KernelId, { readonly older: ReloadNoticeProps["older"]; readonly key: string }>>(() => new Map())
  const [dismissedMismatchKeys, setDismissedMismatchKeys] = useState<ReadonlySet<string>>(() => new Set())
  const identity = useMemo(() => uiClientIdentity(view), [view])
  const uiHost = useMemo(() => createShellUiHost({
    context: () => latest.current, root: () => host.ownerDocument, presence,
    onSurfaceOpened: () => latestSurfaceOpened.current?.(),
  }), [host, presence])
  // A page restored from the back/forward cache gets a new hub: the one it left with is closed for good.
  const [restores, setRestores] = useState(0)
  const hub = useMemo(() => createUiSurfaceHub({
    openLink: kernelId => navigator.openViewLink(kernelId),
    identity,
    host: uiHost,
    log: (message, detail) => reportBackgroundReadError(`ui-surface.${message}`, new Error(JSON.stringify(detail))),
    onMismatch: (mismatch: UiSurfaceMismatch) => {
      const { protocol } = mismatch
      const older = protocol === null || !Number.isSafeInteger(protocol) || protocol <= 0 || protocol === LOCAL_DAEMON_PROTOCOL_VERSION
        ? null : protocol < LOCAL_DAEMON_PROTOCOL_VERSION ? "machine" : "page"
      const key = mismatchReloadKey(mismatch.kernelId, mismatch.protocol)
      setMismatches(current => {
        const next = new Map(current)
        next.set(mismatch.kernelId, { older, key })
        return next
      })
      setDismissedMismatchKeys(current => {
        if (!current.has(key)) return current
        const next = new Set(current)
        next.delete(key)
        return next
      })
      if (older === "page") tryAutoReloadOnce(view, host, key, () => latestReloadPage.current())
    },
    onMismatchCleared: kernelId => {
      clearMismatchReloadKeys(view, kernelId)
      setMismatches(current => {
        if (!current.has(kernelId)) return current
        const next = new Map(current)
        next.delete(kernelId)
        return next
      })
    },
  }), [navigator, identity, uiHost, restores, view, host])
  useEffect(() => {
    // A closing tab ends its surfaces at once, so a call meant for it fails now instead of at its deadline.
    const leave = () => hub.close()
    const restored = (event: PageTransitionEvent) => { if (event.persisted) setRestores(count => count + 1) }
    view.addEventListener("pagehide", leave)
    view.addEventListener("pageshow", restored)
    return () => { view.removeEventListener("pagehide", leave); view.removeEventListener("pageshow", restored); hub.close() }
  }, [hub, view])

  const readyEntries = enabled
    ? outline
        .flatMap(kernel => (!kernel.shared && kernel.connectivity.state === "connected"
          && (kernel.connectivity.protocol ?? 0) >= uiSurfaceMinimumProtocolVersion
          ? [[kernel.id, kernel.connectivity.protocol ?? 0] as const]
          : []))
        .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    : []
  const readyKey = readyEntries.map(([id, protocol]) => `${id}\t${protocol}`).join("\n")
  const retainedRef = useRef(new Map<KernelId, { readonly protocol: number; readonly release: () => void }>())

  useEffect(() => {
    const retained = retainedRef.current
    const desired = new Map<KernelId, number>()
    for (const line of readyKey.split("\n")) {
      if (!line) continue
      const sep = line.lastIndexOf("\t")
      if (sep <= 0) continue
      desired.set(line.slice(0, sep) as KernelId, Number(line.slice(sep + 1)))
    }
    for (const [id, entry] of [...retained.entries()]) {
      if (desired.get(id) !== entry.protocol) {
        entry.release()
        retained.delete(id)
      }
    }
    for (const [id, protocol] of desired) {
      if (!retained.has(id)) {
        retained.set(id, { protocol, release: hub.retain(id, protocol) })
      }
    }
    setMismatches(current => {
      let changed = false
      for (const id of current.keys()) {
        if (!desired.has(id)) { changed = true; break }
      }
      if (!changed) return current
      const next = new Map(current)
      for (const id of next.keys()) {
        if (!desired.has(id)) next.delete(id)
      }
      return next
    })
    // The agent presence layer loads now: no agent can call the tab before it registers, so its pointer is in before the first call.
    if (retained.size > 0) void agentPresence.load().catch(() => {})
  }, [hub, readyKey])

  useEffect(() => {
    const retained = retainedRef.current
    return () => {
      for (const entry of retained.values()) entry.release()
      retained.clear()
    }
  }, [hub])

  const [focusedAtMs, setFocusedAtMs] = useState(() => view.document.hasFocus() ? Date.now() : 0)
  const [viewport, setViewport] = useState(() => ({ width: view.innerWidth, height: view.innerHeight, dpr: view.devicePixelRatio }))
  const [visibleRev, setVisibleRev] = useState(0)
  useEffect(() => {
    let resizeRaf: number | null = null
    const flushResize = () => {
      resizeRaf = null
      if (view.document.hidden) return
      setViewport(current => (
        current.width === view.innerWidth && current.height === view.innerHeight && current.dpr === view.devicePixelRatio
          ? current
          : { width: view.innerWidth, height: view.innerHeight, dpr: view.devicePixelRatio }
      ))
    }
    const focused = () => setFocusedAtMs(Date.now())
    const resized = () => {
      if (view.document.hidden) return
      if (typeof view.requestAnimationFrame === "function") {
        if (resizeRaf === null) resizeRaf = view.requestAnimationFrame(flushResize)
      } else {
        flushResize()
      }
    }
    const onVisibility = () => {
      if (view.document.hidden) {
        if (resizeRaf !== null && typeof view.cancelAnimationFrame === "function") {
          view.cancelAnimationFrame(resizeRaf)
          resizeRaf = null
        }
        return
      }
      flushResize()
      setVisibleRev(value => value + 1)
    }
    view.addEventListener("focus", focused)
    view.addEventListener("resize", resized)
    view.document.addEventListener("visibilitychange", onVisibility)
    return () => {
      view.removeEventListener("focus", focused)
      view.removeEventListener("resize", resized)
      view.document.removeEventListener("visibilitychange", onVisibility)
      if (resizeRaf !== null && typeof view.cancelAnimationFrame === "function") view.cancelAnimationFrame(resizeRaf)
    }
  }, [view])

  const shows = useStore(panelShows)
  const browserChrome = useSyncExternalStore(subscribeBrowserChrome, getBrowserChromeState, getBrowserChromeState)
  const linkCarriers = context?.linkCarriers
  const links = useSyncExternalStore(linkCarriers ? linkCarriers.subscribe : noLinkSubscribe, linkCarriers ? linkCarriers.snapshot : noLinkSnapshot, noLinkSnapshot)
  // Defer shellUiState assembly and JSON diffing to a post-paint effect so tap/transition renders never serialize state synchronously.
  const lastPublishedRef = useRef<{ readonly hub: typeof hub; readonly stateKey: string } | null>(null)
  useEffect(() => {
    if (!snapshot) {
      lastPublishedRef.current = null
      return
    }
    if (view.document.hidden) return
    const uiState = shellUiState({ ...snapshot, notice: snapshot.notice ?? roomNotice, panel: { ...snapshot.panel, shows }, browsers: browserChrome.browsers, browserRegions: browserChrome.regions, linkCarriers: links, identity, focusedAtMs, viewport })
    const stateKey = JSON.stringify(uiState)
    if (lastPublishedRef.current?.hub === hub && lastPublishedRef.current.stateKey === stateKey) return
    lastPublishedRef.current = { hub, stateKey }
    hub.setState(uiState)
  }, [hub, snapshot, roomNotice, shows, browserChrome, links, identity, focusedAtMs, viewport, visibleRev, view])
  // Each notice has one remedy and one machine. Dismissal leaves other
  // mismatches pending, including ones which need the opposite remedy.
  const visible = [...mismatches].find(([, entry]) => !dismissedMismatchKeys.has(entry.key))
  if (!ReloadNotice || !visible) return null
  const [kernelId, { key, older }] = visible
  return createElement(ReloadNotice, {
    key,
    kernelId,
    name: outline.find(kernel => kernel.id === kernelId)?.name ?? kernelId,
    older,
    onReload: () => latestReloadPage.current(),
    onDismiss: () => setDismissedMismatchKeys(current => new Set(current).add(key)),
  })
})
