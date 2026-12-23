// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Commands and live chrome state for the Browser window, Room Browser, and interaction browser regions (Row 908).
// Each command runs the mounted component's or KernelBrowserController's own real handler; no synthetic clicks.
import { useEffect, type RefObject } from "react"

export const BROWSER_COMMAND_EVENT = "chariox-browser-command"

export type BrowserCommand =
  | { readonly kind: "tabOpen"; readonly url?: string }
  | { readonly kind: "tabShow"; readonly tabId?: string; readonly region?: string }
  | { readonly kind: "tabFocus"; readonly tabId?: string; readonly index?: number }
  | { readonly kind: "tabClose"; readonly tabId?: string; readonly index?: number }
  | { readonly kind: "navigate"; readonly url: string; readonly tabId?: string }
  | { readonly kind: "back" }
  | { readonly kind: "forward" }
  | { readonly kind: "reload" }
  | { readonly kind: "view"; readonly mode: "room" | "card" }

export interface BrowserCommandEnvelope {
  readonly command: BrowserCommand
  handled: boolean
  code?: string
  message?: string
  detail?: Readonly<Record<string, unknown>>
  pending?: Promise<void>
}

export type BrowserCommandResult =
  | { readonly ok: true; readonly detail?: Readonly<Record<string, unknown>> }
  | { readonly ok: false; readonly code: string; readonly message: string }

export interface BrowserTabSnapshot {
  readonly id: string
  readonly url: string
  readonly title: string
  readonly active: boolean
  readonly readOnly: boolean
  readonly canGoBack: boolean | null
  readonly canGoForward: boolean | null
  readonly openedBy?: { readonly id: string; readonly kind: "agent" | "human"; readonly label: string }
}

export interface BrowserChromeSnapshot {
  readonly windowId: string | null
  readonly kernelId: string
  readonly roomId: string | null
  readonly mode: "room" | "card"
  readonly hasCardPage: boolean
  readonly activeTabId: string | null
  readonly url: string | null
  readonly canGoBack: boolean | null
  readonly canGoForward: boolean | null
  readonly tabs: readonly BrowserTabSnapshot[]
}

export interface BrowserRegionSnapshot {
  readonly ref: string
  readonly tabId: string
  readonly origin: string
  readonly roomAvailable: boolean
}

export interface BrowserChromeRegistryState {
  readonly browsers: readonly BrowserChromeSnapshot[]
  readonly regions: readonly BrowserRegionSnapshot[]
}

const browsers = new Map<symbol, { readonly key: string; readonly snapshot: BrowserChromeSnapshot }>()
const regions = new Map<symbol, { readonly key: string; readonly snapshot: BrowserRegionSnapshot }>()
const listeners = new Set<() => void>()
let cachedState: BrowserChromeRegistryState = { browsers: [], regions: [] }

function publishRegistry(): void {
  cachedState = {
    browsers: [...browsers.values()].map(entry => entry.snapshot),
    regions: [...regions.values()].map(entry => entry.snapshot),
  }
  for (const listener of listeners) listener()
}

/** Updates a mounted Browser view's chrome snapshot for `ui_state`; skips notifications when unchanged. */
export function setBrowserChromeSnapshot(token: symbol, snapshot: BrowserChromeSnapshot | null): void {
  if (snapshot === null) {
    if (!browsers.delete(token)) return
    publishRegistry()
    return
  }
  const key = JSON.stringify(snapshot)
  if (browsers.get(token)?.key === key) return
  browsers.set(token, { key, snapshot })
  publishRegistry()
}

/** Updates a mounted interaction card browser region's snapshot for `ui_state`; skips notifications when unchanged. */
export function setBrowserRegionSnapshot(token: symbol, snapshot: BrowserRegionSnapshot | null): void {
  if (snapshot === null) {
    if (!regions.delete(token)) return
    publishRegistry()
    return
  }
  const key = JSON.stringify(snapshot)
  if (regions.get(token)?.key === key) return
  regions.set(token, { key, snapshot })
  publishRegistry()
}

export function getBrowserChromeState(): BrowserChromeRegistryState {
  return cachedState
}

export function subscribeBrowserChrome(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

/** Finds the enclosing Desk window id for a mounted Browser element, or null outside a window. */
export function browserWindowIdOf(element: Element | null): string | null {
  return element?.closest<HTMLElement>("[data-window-id]")?.dataset.windowId ?? null
}

function findHost(scope: ParentNode | null, selector: string): HTMLElement | null {
  if (!scope) return null
  if ("matches" in scope && typeof (scope as Element).matches === "function" && (scope as Element).matches(selector)) return scope as HTMLElement
  return scope.querySelector<HTMLElement>(selector)
}

async function dispatchToHost(host: HTMLElement, command: BrowserCommand): Promise<BrowserCommandResult> {
  const detail: BrowserCommandEnvelope = { command, handled: false }
  const EventCtor = host.ownerDocument.defaultView?.CustomEvent ?? CustomEvent
  host.dispatchEvent(new EventCtor<BrowserCommandEnvelope>(BROWSER_COMMAND_EVENT, { detail }))
  if (detail.pending) await detail.pending
  if (!detail.handled) return { ok: false, code: detail.code ?? "not_applicable", message: detail.message ?? `No Browser control handles ${command.kind}.` }
  if (detail.code) return { ok: false, code: detail.code, message: detail.message ?? detail.code }
  return { ok: true, ...(detail.detail ? { detail: detail.detail } : {}) }
}

/** Dispatches a Browser chrome command to a mounted RoomBrowser or RoomBrowser pages container inside `scope`. */
export async function sendBrowserCommandToScope(scope: ParentNode | null, command: BrowserCommand): Promise<BrowserCommandResult> {
  if (command.kind === "view") {
    const pagesHost = findHost(scope, "[data-room-browser-pages]")
    if (pagesHost) return dispatchToHost(pagesHost, command)
    const browserHost = findHost(scope, "[data-room-browser]")
    if (browserHost) return dispatchToHost(browserHost, command)
    return { ok: false, code: "browser_not_open", message: "No Browser view is mounted in that window; open Browser or the Room's Browser view first." }
  }
  const host = findHost(scope, "[data-room-browser]")
  if (!host) {
    if (findHost(scope, "[data-room-browser-pages]")) {
      return { ok: false, code: "card_page_active", message: "The Room Browser is showing the Card page; switch to the Room browser first with browser.view {\"mode\":\"room\"}." }
    }
    return { ok: false, code: "browser_not_open", message: "No Browser view is mounted in that window; open Browser or the Room's Browser view first." }
  }
  return dispatchToHost(host, command)
}

/** Dispatches a Browser chrome command to the window identified by `windowId` (and optional `tabId` sub-window) under `root`. */
export async function sendBrowserCommand(root: ParentNode | null, windowId: string, command: BrowserCommand, tabId?: string): Promise<BrowserCommandResult> {
  if (!root) return { ok: false, code: "window_not_mounted", message: "Browser window commands are unavailable in this shell." }
  const windowEl = [...root.querySelectorAll<HTMLElement>("[data-window-id]")].find(element => element.dataset.windowId === windowId) ?? null
  if (!windowEl) return { ok: false, code: "window_not_mounted", message: `Window "${windowId}" is not mounted on screen.` }
  const scope = tabId
    ? [...windowEl.querySelectorAll<HTMLElement>("[data-tab-subwindow]")].find(element => element.dataset.tabSubwindow === tabId) ?? windowEl
    : windowEl
  return sendBrowserCommandToScope(scope, command)
}

/** Dispatches `tabShow` ("Open full tab") to a mounted interaction card browser region under `root`. */
export async function sendBrowserRegionCommand(root: ParentNode | null, command: Extract<BrowserCommand, { kind: "tabShow" }>): Promise<BrowserCommandResult> {
  if (!root) return { ok: false, code: "browser_region_not_open", message: "No interaction browser region is mounted on screen." }
  const all = [...root.querySelectorAll<HTMLElement>("[data-browser-region]")]
  const host = command.region !== undefined
    ? all.find(element => element.dataset.browserRegion === command.region) ?? null
    : command.tabId !== undefined
      ? all.find(element => element.dataset.browserTabId === command.tabId) ?? null
      : all[0] ?? null
  if (!host) {
    const why = command.region !== undefined
      ? `No open interaction browser region "${command.region}".`
      : command.tabId !== undefined
        ? `No open interaction browser region for tab "${command.tabId}".`
        : "No interaction browser region is currently open."
    return { ok: false, code: "browser_region_not_open", message: why }
  }
  return dispatchToHost(host, command)
}

/** Listens for Browser chrome commands on the given element ref. */
export function useBrowserCommands(ref: RefObject<HTMLElement | null>, run: (envelope: BrowserCommandEnvelope) => void): void {
  useEffect(() => {
    const host = ref.current
    if (!host) return
    const listener = (event: Event) => run((event as CustomEvent<BrowserCommandEnvelope>).detail)
    host.addEventListener(BROWSER_COMMAND_EVENT, listener)
    return () => host.removeEventListener(BROWSER_COMMAND_EVENT, listener)
  })
}
