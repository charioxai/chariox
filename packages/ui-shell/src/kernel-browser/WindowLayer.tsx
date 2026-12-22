// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { browserCanvasProjection } from "./browser-page-geometry.js"
import type { BrowserViewport } from "./input.js"
import { memo, useEffect, useRef } from "react"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { attachBrowserDisplay } from "./display.js"
import { browserFailureReason, emitBrowserDiagnostic } from "./diagnostics.js"
import { abortableWait, isDisplayUnavailableError, waitForReadiness, waitUntilDisplayReady, type DisplayReadiness } from "./display-readiness.js"
import { isRetiredDisplayReference } from "@chariox/kernel-transport/browser-kernel-errors"
import { watchElement } from "./watched.js"

/** (BROWSER-UX-05/09, protocol 560): the owner's view of the kernel Chrome window's page area,
 * one `browser_window` display per window epoch under every Tab's surface. It is bound to the window, not to a Tab
 * or document, so a new Tab, a Tab switch or a navigation shows Chrome's own pixels at once, before any per-Tab
 * surface exists; a Tab's mirror paints on top when its first packet applies. View-only: input stays with the
 * mirror and the band. While no Tab is changing, the display is suspended after a short grace (nothing streams
 * under a settled mirror) and resumed the moment one starts. */
export const WINDOW_LAYER_GRACE_MS = 1500
/** A stream runs only while a person can see its canvas. The canvas is hidden until its first frame is wanted
 * (`.kernel-browser-window-layer` under a native page without `data-window-front`), so a demanded layer stays watched
 * regardless of that rule, or the preview that waits for its first frame could never start its stream. */
export function watchWindowLayer(screen: Element, wanted: () => boolean) {
  return watchElement(screen, { retain: wanted })
}

export const WindowLayer = memo(function WindowLayer({ client, tabId, generation, deviceScaleFactor, windowGeneration, unscaled=false, wanted, immediate=false, displayReady, onPainted }: {
  client: UserAppKernelClient; tabId: string; generation: number; deviceScaleFactor: 1 | 2; windowGeneration: number
  /** A Tab is opening or changing: Chrome's window is what the person should see. */
  unscaled?: boolean
  wanted: boolean
  /** The page's own surface shows the new document: suspend without the grace once no longer wanted. */
  immediate?: boolean
  /** Row 668: false while the browser display is restarting/recovering; waits until true before re-subscribing. */
  displayReady?: DisplayReadiness
  /** Whether the layer currently holds a live frame of the window (false once its display ends or is suspended). */
  onPainted(painted: boolean): void
}) {
  const lastViewport=useRef<BrowserViewport|null>(null)
  const canvas = useRef<HTMLCanvasElement>(null), wantedNow = useRef(wanted), immediateNow = useRef(immediate), painted = useRef(onPainted), wake = useRef<() => void>(() => {})
  wantedNow.current = wanted
  immediateNow.current = immediate
  painted.current = onPainted
  const refreshWatch = useRef<() => void>(() => {})
  useEffect(() => { wake.current(); refreshWatch.current() }, [wanted])
  useEffect(() => {
    const screen = canvas.current!
    const watched = watchWindowLayer(screen, () => wantedNow.current)
    refreshWatch.current = watched.refresh
    const project=()=>{const style=browserCanvasProjection(unscaled,lastViewport.current);if(style)Object.assign(screen.style,style)}
    project()
    let active = true, display: Awaited<ReturnType<typeof attachBrowserDisplay>> | undefined
    const abort = new AbortController()
    const resume = { hint: null }
    const started = performance.now()
    // Resolves when `wanted` changes or the grace elapses.
    const settled = (ms: number) => new Promise<void>(resolve => { const timer = setTimeout(done, ms); function done() { clearTimeout(timer); wake.current = () => {}; resolve() } wake.current = done })
    void (async () => {
      let first = true
      for (let delay = 250; active; delay = Math.min(4000, delay * 2)) {
        while (active && !first && !wantedNow.current) await settled(60_000)
        if (!active) return
        if (displayReady && !displayReady.value) {
          await waitForReadiness(displayReady, abort.signal)
          if (!active) return
          delay = 250
          continue
        }
        first = false
        let idleSince = 0, suspended = false, unavailableDisplay = false, retiredDisplay = false
        try {
          display = await attachBrowserDisplay(client, { tab_id: tabId, generation, device_scale_factor: deviceScaleFactor, target: { kind: "browser_window", window_generation: windowGeneration } }, screen, undefined, { resume, watched, presentedSize: viewport => { if (!active) return; lastViewport.current = viewport; project() } })
          while (active) {
            if (await display.next() && active) { painted.current(true); delay = 250 }
            if (wantedNow.current) idleSince = 0
            else if (immediateNow.current || idleSince && performance.now() - idleSince >= WINDOW_LAYER_GRACE_MS) { suspended = true; break }
            else if (!idleSince) idleSince = performance.now()
          }
        } catch (error) {
          unavailableDisplay = (displayReady !== undefined && !displayReady.value) || isDisplayUnavailableError(error)
          retiredDisplay = isRetiredDisplayReference(error)
          if (active) emitBrowserDiagnostic(screen, { stage: "window_display_error", reason: browserFailureReason(error), elapsed_ms: Math.round(performance.now() - started) })
        } finally {
          if (active) painted.current(false)
          const skipRemote = unavailableDisplay || retiredDisplay
          await display?.close({ preserveFrame: active, suspend: active && !skipRemote, ...(skipRemote ? { skipRemote: true } : {}) }).catch(() => {}); display = undefined
        }
        if (!active) return
        if (unavailableDisplay) {
          await waitUntilDisplayReady({ client, ready: displayReady, requireWindow: true, signal: abort.signal, active: () => active })
          delay = 250
        } else if (!suspended) {
          await abortableWait(delay, abort.signal)
        }
      }
    })()
    return () => { active = false; abort.abort(); watched.close(); wake.current(); painted.current(false); void display?.close().catch(() => {}) }
  }, [client, tabId, generation, deviceScaleFactor, windowGeneration, unscaled, displayReady])
  return <canvas ref={canvas} className="kernel-browser-window-layer" aria-hidden="true" />
})
