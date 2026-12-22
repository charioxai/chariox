// SPDX-License-Identifier: AGPL-3.0-only
// Registers this tab as a UI surface on every connected kernel new enough for it, keeps each kernel's copy of its state current, and
// carries out the calls agents send it (UI plan part C, C0). A pop-out is part of its opener's screen and registers nothing.
// The shell loads it as its own chunk at mount (ui-surface-chunk.tsx), not in its first paint.
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"
import type { KernelId, Navigator, OutlineKernel, Store } from "@chariox/terminal-domain"
// Imported from its own module, not the package index: only the UI surface's chunks load the hub.
import { createUiSurfaceHub, uiSurfaceMinimumProtocolVersion } from "@chariox/terminal-domain/dist/ui-surface/ui-surface-hub.js"

import { reportBackgroundReadError } from "../ui-error.js"
import { agentPresence } from "../ui-actions/agent-presence-chunk.js"
import type { ShellUiContext } from "../ui-actions/shell-ui-actions.js"
import { createShellUiHost } from "../ui-actions/shell-ui-host.js"
import { shellUiState, uiClientIdentity, type ShellUiStateInput } from "../ui-actions/shell-ui-state.js"
import type { UiPresence } from "../ui-actions/ui-presence.js"

/**
 * The kernels this tab registers with: the person's own connected kernels new enough for UI surfaces. A machine another account shared
 * with the person is left out, so that account's agents can neither read this screen nor drive it.
 */
export function uiSurfaceKernels(outline: readonly OutlineKernel[]): readonly KernelId[] {
  return outline.filter(kernel => !kernel.shared && kernel.connectivity.state === "connected"
    && (kernel.connectivity.protocol ?? 0) >= uiSurfaceMinimumProtocolVersion).map(kernel => kernel.id)
}

export type ShellUiSnapshot = Omit<ShellUiStateInput, "identity" | "focusedAtMs" | "viewport">

export interface UiSurfaceProps {
  readonly host: HTMLElement
  readonly navigator: Pick<Navigator, "openViewLink">
  readonly outline: readonly OutlineKernel[]
  /** False in a pop-out and before the shell knows its person. */
  readonly enabled: boolean
  readonly context: ShellUiContext | null
  readonly snapshot: ShellUiSnapshot | null
  /** Where the agents using this screen show; the shell draws its pill and pointer from it. */
  readonly presence: Store<UiPresence>
  /** Called after an agent opens or focuses an App, Browser, Room or window (Row 1372). */
  readonly onSurfaceOpened?: () => void
}

/** Draws nothing: a component so that the shell can load it as its own chunk. */
export const UiSurface = memo(function UiSurface({ host, navigator, outline, enabled, context, snapshot, presence, onSurfaceOpened }: UiSurfaceProps): null {
  const view = host.ownerDocument.defaultView!
  const latest = useRef(context)
  useLayoutEffect(() => { latest.current = context })
  const latestSurfaceOpened = useRef(onSurfaceOpened)
  useLayoutEffect(() => { latestSurfaceOpened.current = onSurfaceOpened })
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
  }), [navigator, identity, uiHost, restores])
  useEffect(() => {
    // A closing tab ends its surfaces at once, so a call meant for it fails now instead of at its deadline.
    const leave = () => hub.close()
    const restored = (event: PageTransitionEvent) => { if (event.persisted) setRestores(count => count + 1) }
    view.addEventListener("pagehide", leave)
    view.addEventListener("pageshow", restored)
    return () => { view.removeEventListener("pagehide", leave); view.removeEventListener("pageshow", restored); hub.close() }
  }, [hub, view])

  const ready = enabled ? uiSurfaceKernels(outline).join("\n") : ""
  useEffect(() => {
    const stops = ready.split("\n").filter(Boolean).map(id => hub.retain(id as KernelId))
    // The agent presence layer loads now: no agent can call the tab before it registers, so its pointer is in before the first call.
    if (stops.length > 0) void agentPresence.load().catch(() => {})
    return () => { for (const stop of stops) stop() }
  }, [hub, ready])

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

  // Defer shellUiState assembly and JSON diffing to a post-paint effect so tap/transition renders never serialize state synchronously.
  const lastPublishedRef = useRef<{ readonly hub: typeof hub; readonly stateKey: string } | null>(null)
  useEffect(() => {
    if (!snapshot) {
      lastPublishedRef.current = null
      return
    }
    if (view.document.hidden) return
    const uiState = shellUiState({ ...snapshot, identity, focusedAtMs, viewport })
    const stateKey = JSON.stringify(uiState)
    if (lastPublishedRef.current?.hub === hub && lastPublishedRef.current.stateKey === stateKey) return
    lastPublishedRef.current = { hub, stateKey }
    hub.setState(uiState)
  }, [hub, snapshot, identity, focusedAtMs, viewport, visibleRev, view])
  return null
})
