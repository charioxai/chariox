// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Registers this tab as a UI surface on every connected kernel new enough for it, keeps each kernel's copy of its state current, and
// carries out the calls agents send it (UI plan part C, C0). A pop-out is part of its opener's screen and registers nothing.
// The shell loads it as its own chunk at mount (ui-surface-chunk.tsx), not in its first paint.
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"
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
export function UiSurface({ host, navigator, outline, enabled, context, snapshot, presence, onSurfaceOpened }: UiSurfaceProps): null {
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
  useEffect(() => {
    const focused = () => setFocusedAtMs(Date.now())
    const resized = () => setViewport(current => (
      current.width === view.innerWidth && current.height === view.innerHeight && current.dpr === view.devicePixelRatio
        ? current
        : { width: view.innerWidth, height: view.innerHeight, dpr: view.devicePixelRatio }
    ))
    view.addEventListener("focus", focused)
    view.addEventListener("resize", resized)
    return () => { view.removeEventListener("focus", focused); view.removeEventListener("resize", resized) }
  }, [view])

  const uiState = useMemo(() => snapshot ? shellUiState({ ...snapshot, identity, focusedAtMs, viewport }) : null, [snapshot, identity, focusedAtMs, viewport])
  const stateKey = useMemo(() => uiState ? JSON.stringify(uiState) : null, [uiState])
  const latestState = useRef(uiState)
  latestState.current = uiState
  useEffect(() => { if (stateKey && latestState.current) hub.setState(latestState.current) }, [hub, stateKey])
  return null
}
