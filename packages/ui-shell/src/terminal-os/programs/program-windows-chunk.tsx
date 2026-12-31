// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useRef, type ReactNode } from "react"
import type { DataStore, FilesRegistryApi, KernelId, Navigator } from "@chariox/terminal-domain"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { ChunkLoadFailed } from "../chunk-load-failed.js"
import { deferredChunk, useDeferredChunk, type DeferredChunk } from "../deferred-chunk.js"
import { LoadingMark } from "../loading-mark.js"
import { withWindowDecoders } from "../data/window-decoders.js"
import { cachedViewMarks, type CachedWindowKind } from "../../platform/os-view-cache-window.js"
import { loadAppsLauncher, loadRoomWindows, loadWorkflowWindows } from "../lazy-surfaces.js"
import { loadNotificationCenter, readyNotificationCenter } from "../notification-center/notification-center-chunk.js"
import { loadRoomBrowser, roomBrowserChunk } from "../room-browser-chunk.js"
import { roomTerminalChunk } from "../room-terminal-chunk.js"
import { compactScreen } from "../use-compact.js"
import { filesBrowserChunk } from "./files/files-browser-chunk.js"
import { withPressStyles } from "../press-ready.js"

type Windows = typeof import("./program-windows.js")
type SettingsEntry = typeof import("./settings-window-entry.js")
const windows = deferredChunk("windows", withPressStyles(() => import("./program-windows.js")), withWindowDecoders)
const settings = deferredChunk("settings", withPressStyles(async () => {
  const entry = await import("./settings-window-entry.js")
  // Desktop Settings paints its sidebar and active section page together; resolve both chunks before first mount.
  if (typeof window === "undefined" || typeof window.matchMedia !== "function" || !window.matchMedia(compactScreen).matches) {
    await entry.loadSettingsPages().catch(() => {})
  }
  return entry
}), withWindowDecoders)
export const loadWindows = windows.load
export const loadSettingsWindow = settings.load
export const prepareDesktopTerminal = (host: RoomBrowserHost, navigator: Navigator, kernelId: KernelId, compact = false): Promise<void> | null => {
  const mod = roomTerminalChunk.state()
  return mod !== "loading" && mod !== "failed"
    ? mod.prepareMachineTerminal(host, navigator, kernelId, undefined, compact)
    : roomTerminalChunk.load().then(m => m.prepareMachineTerminal(host, navigator, kernelId, undefined, compact) ?? undefined, () => {})
}

const featureTargets = new Set(["settings", "room", "workflows", "apps", "notifications", "files", "terminal", "browser"])

/** Resolves the lazy chunk target for a built-in Desk/Dock tile ID (`dock-apps.ts` uses `"room"` for Rooms). */
export function phoneFeaturePreloadTarget(feature: string | undefined): "settings" | "room" | "workflows" | "apps" | "notifications" | "files" | "terminal" | "browser" | "windows" | null {
  return !feature || feature === "desktop" ? null : featureTargets.has(feature) ? feature as "settings" | "room" | "workflows" | "apps" | "notifications" | "files" | "terminal" | "browser" : "windows"
}

/** Starts fetching the lazy chunk(s) for a built-in Desk/Dock tile on touchstart so cold taps overlap chunk load with finger dwell (Row 1394). */
export function preloadPhoneFeatureChunk(feature: string | undefined): void {
  const target = phoneFeaturePreloadTarget(feature)
  if (!target) return
  if (target === "settings") { void loadSettingsWindow().catch(() => {}); return }
  if (target === "room") { void loadRoomWindows().catch(() => {}); return }
  if (target === "workflows") { void loadWorkflowWindows().catch(() => {}); return }
  if (target === "apps") { void loadAppsLauncher().catch(() => {}); return }
  void loadWindows().catch(() => {})
  if (target === "notifications" && !readyNotificationCenter()) void loadNotificationCenter().catch(() => {})
  else if (target === "files" && filesBrowserChunk.state() === "loading") void filesBrowserChunk.load().catch(() => {})
  else if (target === "terminal") void roomTerminalChunk.load().catch(() => {})
  else if (target === "browser" && roomBrowserChunk.state() === "loading") void roomBrowserChunk.load().catch(() => {})
}

/** Returns the shell's FilesRegistry once the deferred windows chunk has loaded, keeping Files out of the cold Room bundle. */
export function useShellFilesRegistry(navigator: Navigator, data: DataStore): FilesRegistryApi | undefined {
  const state = useDeferredChunk(windows)
  return state === "loading" || state === "failed" ? undefined : state.filesRegistryFor(navigator, data)
}

/** Closes any deferred shell registries opened for this navigator when TerminalOs unmounts. */
export function useCloseShellRegistries(navigator: Navigator): void {
  useEffect(() => () => {
    const winState = windows.state()
    if (winState !== "loading" && winState !== "failed") winState.closeShellRegistries(navigator)
    const setState = settings.state()
    if (setState !== "loading" && setState !== "failed") setState.closeAccountRegistry(navigator)
  }, [navigator])
}

function renderChunk<M>(state: M | "loading" | "failed", cached: CachedWindowKind | undefined, render: (module: M) => ReactNode): ReactNode {
  if (state === "loading") return <LoadingMark {...(cached ? cachedViewMarks(cached, false) : {})} />
  if (state === "failed") return <div className="workflow-settings" data-chunk-failed {...(cached ? cachedViewMarks(cached, true) : {})}><ChunkLoadFailed message="This window did not load." /></div>
  return render(state)
}

/** Settings loads in its own lightweight chunk so opening Settings on phone never waits on the full windows bundle. */
export const SettingsChunkedWindow = memo(function SettingsChunkedWindow({ cached, render }: { readonly cached?: CachedWindowKind; readonly render: (entry: SettingsEntry) => ReactNode }) {
  return renderChunk(useDeferredChunk(settings), cached, render)
})
/**
 * A window whose code is in the windows chunk: the loading mark until the chunk is in, and a reload to offer if the load failed.
 * A window the first-paint cache keeps (`cached`) marks its loading body as that view, not yet holding its content, so a reload keeps the cached copy over it;
 * the failure is what the window holds, so the cached copy gives way to it.
 */
const SecondaryChunkGate = memo(function SecondaryChunkGate({
  state,
  chunk,
  cached,
  render,
}: {
  readonly state: Windows | "loading" | "failed"
  readonly chunk: DeferredChunk<unknown>
  readonly cached?: CachedWindowKind
  readonly render: (windows: Windows) => ReactNode
}) {
  const second = useDeferredChunk(chunk)
  return renderChunk(
    state === "failed" || second === "failed" ? "failed" : state === "loading" || second === "loading" ? "loading" : state,
    cached,
    render,
  )
})

function secondaryChunkFor(cached: CachedWindowKind | undefined, secondary: "browser" | "terminal" | undefined): DeferredChunk<unknown> | null {
  if (cached === "files") return filesBrowserChunk
  if (secondary === "browser") return roomBrowserChunk
  if (secondary === "terminal") return roomTerminalChunk
  return null
}

export const ChunkedWindow = memo(function ChunkedWindow({ cached, secondary, preload, render }: { readonly cached?: CachedWindowKind; readonly secondary?: "browser" | "terminal"; readonly preload?: () => void; readonly render: (windows: Windows) => ReactNode }) {
  // Files, Browser, Terminal and Notifications load a second chunk: start it alongside the windows chunk so cold opens avoid a serial waterfall.
  const extra = secondaryChunkFor(cached, secondary)
  if (extra && extra.state() === "loading") void extra.load().catch(() => {})
  else if (cached === "notifications" && !readyNotificationCenter()) void loadNotificationCenter().catch(() => {})
  const preloaded = useRef(false)
  const state = useDeferredChunk(windows)
  if (state === "loading" && preload && !preloaded.current) { preloaded.current = true; preload() }
  return extra
    ? <SecondaryChunkGate state={state} chunk={extra} cached={cached} render={render} />
    : renderChunk(state, cached, render)
})

/** Loads the windows chunk (and hot phone surfaces on compact viewports) once the shell is idle after first paint. */
export function useIdleWindowsLoad(host: HTMLElement, warm?: readonly (() => Promise<unknown>)[]) {
  useEffect(() => {
    const view = host.ownerDocument.defaultView, ric = view?.requestIdleCallback
    const load = () => {
      if (warm) for (const fn of warm) void fn().catch(() => {})
      void windows.load().catch(() => {})
      void settings.load().catch(() => {})
      void loadRoomBrowser().catch(() => {})
      void roomTerminalChunk.load().catch(() => {})
      void filesBrowserChunk.load().catch(() => {})
    }
    const idle = ric ? ric.call(view, load) : view?.setTimeout(load, 200)
    return () => { if (idle !== undefined) (ric ? view.cancelIdleCallback : view!.clearTimeout).call(view, idle) }
  }, [host, Boolean(warm)])
}
