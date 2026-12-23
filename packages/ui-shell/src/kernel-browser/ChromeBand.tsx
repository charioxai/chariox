// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { browserCanvasProjection } from "./browser-page-geometry.js"
import { memo, useEffect, useRef } from "react"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import { attachBrowserDisplay } from "./display.js"
import type { BrowserViewport } from "./input.js"
import { bindBrowserCanvasInput } from "./canvas-text-input.js"
import { browserFailureReason, emitBrowserDiagnostic } from "./diagnostics.js"
import { abortableWait, isDisplayUnavailableError, waitForReadiness, waitUntilDisplayReady, type DisplayReadiness } from "./display-readiness.js"
import { isRetiredDisplayReference } from "@chariox/kernel-transport/browser-kernel-errors"
import { browserInputInterrupted, browserInputWaiting, browserTabStripInterrupted } from "./failure-wording.js"
import { bindBrowserCanvasWheel } from "./canvas-wheel-input.js"
import { supportsBrowserChromePopups, supportsWarmOmniboxList } from "./mirror-policy.js"
import { bindBandGestures, type UnplacedClick } from "./band-gestures.js"
import { BandKeyOutbox, inputNotice, interruptionNotice, queueableRefusal } from "./band-key-outbox.js"
import { WINDOW_REBIND_HOLD_MS } from "./window-rebind-hold.js"
import { BandKeyHold, BandWheelHold } from "./band-key-hold.js"
import { watchElement } from "./watched.js"
import { firstFrameDeadline } from "./band-first-frame.js"
import { isBandNavigationCancelKey } from "./band-navigation.js"

let toolbarSampledAt = 0, probe: CanvasRenderingContext2D | null | undefined
/** The Room view's actions cover the right end of Chrome's toolbar row: they take that row's own colour (read from the picture just inside Chrome's window frame, at most once a second). */
function matchToolbar(screen: HTMLCanvasElement): void {
  const now = performance.now()
  if (now - toolbarSampledAt < 1000 || screen.width < 12 || !screen.height) return
  try {
    // One pixel is copied to a tiny canvas made for reading, so the band's own canvas is never read back.
    if (probe === undefined) { const tiny = screen.ownerDocument.createElement("canvas"); tiny.width = tiny.height = 1; probe = tiny.getContext("2d", { willReadFrequently: true }) }
    if (!probe) return
    probe.clearRect(0, 0, 1, 1)
    probe.drawImage(screen, screen.width - 10, Math.round(screen.height * 0.735), 1, 1, 0, 0, 1, 1)
    const [r, g, b, a] = probe.getImageData(0, 0, 1, 1).data
    if (a === 255) { toolbarSampledAt = now; screen.parentElement?.style.setProperty("--band-toolbar-bg", `rgb(${r} ${g} ${b})`) }
  } catch { /* an unreadable canvas keeps the surface colour */ }
}

/** How long after a lost connection a display that never ended counts as alive again. */
const DISPLAY_OUTLIVES_MS = 3000

/** (BROWSER-UX-14): the kernel Chrome's own tab strip and omnibox,
 * streamed as the protocol 519 `browser_chrome` region. The kernel binds the window,
 * crops the band and routes its input to the natively active Tab; this canvas only
 * paints it and forwards the person's clicks, wheel and keys. */
export const ChromeBand = memo(function ChromeBand({ client, tabId, generation, deviceScaleFactor, windowGeneration, unscaled=false, fitWidth, holdKeys, displayReady, onViewport, onUnavailable, onInputError, onReply, onInput, attachDisplay = attachBrowserDisplay }: {
  client: UserAppKernelClient; tabId: string; generation: number; deviceScaleFactor: 1 | 2; windowGeneration: number
  /** An Enter in the band is swapping the Tab's document: typed keys wait for the new document (see BandKeyHold). */
  unscaled?: boolean
  /** The window box's width now: the picture is stretched to it while a live resize re-binds the window. */
  fitWidth?: number
  holdKeys?: boolean
  /** Row 668: false while the browser display is restarting/recovering; waits until true before re-subscribing. */
  displayReady?: DisplayReadiness
  onViewport(viewport: BrowserViewport | null): void
  /** The band failed before its first frame: the window shows its own strip and address bar instead. */
  onUnavailable(): void
  onInputError(message: string): void
  /** Protocol 540: Chrome's UI took the input; its reply may name the window it left (PERF_AUDIT 4.2.2/4.2.6). */
  onReply?(reply: unknown, input: KernelBrowserInput): void
  /** Every input the band sends (the viewer learns of a navigation from the Enter before any reply). */
  onInput?(input: KernelBrowserInput): void
  attachDisplay?: typeof attachBrowserDisplay
}) {
  // The outbox outlives a re-bind to another Tab: input the old Tab id refused waits for the new band.
  const outbox = useRef(new BandKeyOutbox({ now: () => performance.now(), maxAgeMs: 15_000, max: 256 })).current
  // So do the input being delivered one at a time, and what was refused before: a new band waits for the answer the old one still owes.
  const delivery = useRef({ busy: false, next: () => {} }).current, refused = useRef(new WeakSet<KernelBrowserInput>()).current
  const hold = useRef(new BandKeyHold()).current, wheelHold = useRef(new BandWheelHold(() => performance.now())).current, holding = useRef(!!holdKeys), release = useRef(() => {})
  holding.current = !!holdKeys
  useEffect(() => { if (!holdKeys) release.current() }, [holdKeys])
  const lastViewport = useRef<BrowserViewport | null>(null) // the band's frame size, kept while a new band display has no frame yet
  const canvas = useRef<HTMLCanvasElement>(null), unavailable = useRef(onUnavailable), inputError = useRef(onInputError), replied = useRef(onReply), sent = useRef(onInput)
  unavailable.current = onUnavailable
  inputError.current = onInputError
  replied.current = onReply
  sent.current = onInput
  const epoch = useRef<string | null>(null)
  const fit = useRef(fitWidth), project = useRef(() => {})
  fit.current = fitWidth
  // Chrome's window frame around the page it shows (the picture is that much wider than the box it was made for), learned from frames whose width is within it of the box; a frame of another size (a resize in flight) leaves it as it was.
  const frameExtra = useRef<number | undefined>(undefined)
  useEffect(() => { project.current() }, [fitWidth])
  // Owned by the component like the outbox: the shown error lives in the modal, so a rebind to another Tab keeps who may clear it.
  const notice = useRef(inputNotice(message => inputError.current(message))).current
  useEffect(() => {
    // Queued input belongs to one browser epoch. A rebind to another Tab, or to the window a live resize re-bound,
    // keeps it with the band size it was aimed at (the drain re-aims a click at a new width, never at a new height).
    if (epoch.current !== String(generation)) { epoch.current = String(generation); outbox.clear(); hold.clear(); wheelHold.clear(); lastViewport.current = null }
    const screen = canvas.current!
    // A stream runs while a person can see its canvas, and while the mounted view that owns it is hidden (BUX-4).
    const watched = watchElement(screen, { retain: () => true })
    const projectNow=()=>{const style=browserCanvasProjection(unscaled,lastViewport.current,fit.current&&frameExtra.current!==undefined?fit.current+frameExtra.current:undefined);if(style)Object.assign(screen.style,style)}
    project.current=projectNow
    projectNow()
    let active = true, display: Awaited<ReturnType<typeof attachBrowserDisplay>> | undefined
    const abort = new AbortController()
    let lastFailure = "display_starting", deadline: ReturnType<typeof firstFrameDeadline> | undefined
    // A reconnect that heals within seconds is the normal window-retirement path: it never shows a notice.
    const interruption = interruptionNotice(message => inputError.current(message))
    const started = performance.now()
    // Input taken while the display reconnects, or refused because the band's Tab just closed, waits (bounded) and goes out in order once a frame is observed again.
    let ready = false, lastDrain = 0, heldAt: number | null = null, flushTimer: ReturnType<typeof setTimeout> | undefined, outlivesTimer: typeof flushTimer
    const aimOf = (viewport: BrowserViewport | null) => viewport ? `${viewport.width}x${viewport.height}` : undefined
    const markAway = () => {
      const lost = display
      ready = false
      outbox.away()
      // A display that outlives the lost connection sends no picture while Chrome's bar stands still: it takes input again without one.
      clearTimeout(outlivesTimer)
      outlivesTimer = setTimeout(() => { if (active && lost && display === lost && !ready) { ready = true; flush() } }, DISPLAY_OUTLIVES_MS)
    }
    /** Held input goes out as soon as the band can take it, at most once per 250 ms: a bar that stands still paints no further frame to wait for. */
    const flush = () => {
      if (!active || !ready || !display || delivery.busy || flushTimer !== undefined || !outbox.pending) return
      const wait = lastDrain + 250 - performance.now()
      if (wait > 0) { flushTimer = setTimeout(() => { flushTimer = undefined; flush() }, wait); return }
      lastDrain = performance.now()
      deliverBatch(outbox.drain(aimOf(display.viewport ?? lastViewport.current)))
      if (heldAt !== null) { emitBrowserDiagnostic(screen,{stage:"band_input_released",reason:"drained",elapsed_ms:Math.round(lastDrain-started),duration_ms:Math.round(lastDrain-heldAt)}); heldAt = null }
    }
    delivery.next = flush
    const unwatchTransport = client.onKernelEvent?.(event => {
      if (active && (event.event === "display_transport_lost" || event.event === "transport_closed")) markAway()
    })
    const unwatchReady = displayReady?.subscribe(ok => { if (active && !ok) markAway() })
    const deliver = (input: KernelBrowserInput, requeueOnRefusal = true): Promise<"ok" | "requeue" | "failed"> => {
      const target = display
      if (!target) {
        if (active) {
          markAway()
          if (requeueOnRefusal) outbox.push(input, aimOf(lastViewport.current))
        }
        return Promise.resolve("requeue")
      }
      return target.input(input).then(reply => {
        notice.accepted()
        if (supportsWarmOmniboxList(client.localDaemonProtocolVersion)) replied.current?.(reply, input)
        return "ok" as const
      }).catch(error => {
        const reason = browserFailureReason(error)
        if (queueableRefusal(reason, input)) {
          refused.add(input)
          if (active) {
            if (input.kind === "scroll") {
              const aim = display?.viewport ?? lastViewport.current
              if (aim) wheelHold.push(input, aim)
              return "failed" as const
            }
            // The band's Tab closed or its window re-binds: the next picture, normally the new band's, says when it goes on.
            markAway()
            if (!requeueOnRefusal || outbox.push(input, aimOf(lastViewport.current))) {
              setTimeout(() => { if (active && outbox.pending) inputError.current(browserInputWaiting(reason)) }, 3000)
              return requeueOnRefusal ? "failed" as const : "requeue" as const
            }
          } else if (!requeueOnRefusal) return "requeue" as const
        }
        notice.failed(browserInputInterrupted(reason))
        return "failed" as const
      })
    }
    // A click, and what was refused before, is answered before the next input goes out: nothing typed after it can overtake it
    // or reach the field that had the focus before.
    const needsAnswer = (item: KernelBrowserInput) => item.kind === "click" && !item.button || refused.has(item)
    // Input that comes back waits for the band that is there then, unless the browser itself is another one by now.
    const deliverBatch = (initial: KernelBrowserInput[]) => {
      if (!initial.some(needsAnswer)) { for (const item of initial) void deliver(item); return }
      const aim = aimOf(lastViewport.current) // the size a click was aimed at, also when a new band has another one by the time it comes back
      const giveBack = (items: KernelBrowserInput[], lostClick = false) => { if (epoch.current === String(generation)) outbox.prepend(items, aim, lostClick) }
      delivery.busy = true
      void (async () => {
        try {
          for (let batch = initial; batch.length > 0;) {
            if (!active || !ready || !display) return giveBack(batch)
            if (batch.some(needsAnswer)) {
              const [item, ...rest] = batch as [KernelBrowserInput, ...KernelBrowserInput[]]
              const outcome = await deliver(item, false)
              if (outcome === "requeue") return giveBack(batch)
              if (outcome === "failed") return giveBack(rest, item.kind === "click")
              batch = rest
            } else {
              for (const item of batch) void deliver(item)
              batch = []
            }
            if (batch.length === 0 && active && ready && display && outbox.pending) batch = outbox.drain(aimOf(display.viewport ?? lastViewport.current))
          }
        } finally {
          delivery.busy = false
          delivery.next()
        }
      })()
    }
    const send = (input: KernelBrowserInput, notify = true) => {
      if (notify) sent.current?.(input)
      if (!display || !ready || delivery.busy || outbox.pending) {
        if (input.kind === "scroll") {
          const aim = display?.viewport ?? lastViewport.current
          if (aim) wheelHold.push(input, aim)
          return
        }
        if (heldAt === null) { heldAt = performance.now(); emitBrowserDiagnostic(screen,{stage:"band_input_held",reason:!display?"no_display":!ready?"not_ready":delivery.busy?"draining":"pending",elapsed_ms:Math.round(heldAt-started)}) }
        if (!outbox.push(input, aimOf(lastViewport.current))) inputError.current(browserInputWaiting(lastFailure))
        flush()
        return
      }
      deliverBatch([input])
    }
    // Keys typed while a navigation swaps documents wait here; they go through `send` (in order) once the viewer reports the new document live.
    const route = (input: KernelBrowserInput) => {
      if (holding.current && isBandNavigationCancelKey(input)) {
        holding.current = false
        sent.current?.(input)
        for (const queued of hold.release()) send(queued, false)
        send(input, false)
        return
      }
      if (!hold.take(input, holding.current)) send(input)
    }
    release.current = () => { for (const input of hold.release()) send(input, false) }
    const releaseKeys = bindBrowserCanvasInput(screen, route, client.localDaemonProtocolVersion)
    const releaseWheel = bindBrowserCanvasWheel(screen, send, () => display?.viewport ?? lastViewport.current)
    const holdClick = (click: UnplacedClick) => {
      if (heldAt === null) { heldAt = performance.now(); emitBrowserDiagnostic(screen,{stage:"band_input_held",reason:"no_frame",elapsed_ms:Math.round(heldAt-started)}) }
      outbox.place(click)
    }
    const releaseGestures = bindBandGestures(screen, send, () => display?.viewport ?? lastViewport.current, supportsBrowserChromePopups(client.localDaemonProtocolVersion), holdClick)
    void (async () => {
      // A retired window ends this subscription; the next state read names the new epoch.
      let painted = false
      const resume = { hint: null }
      for (let delay = 250; active; delay = Math.min(4000, delay * 2)) {
        if (displayReady && !displayReady.value) {
          await waitForReadiness(displayReady, abort.signal)
          if (!active) return
          delay = 250
        }
        let unavailableDisplay = false, retiredDisplay = false
        try {
          display = await attachDisplay(client, { tab_id: tabId, generation, device_scale_factor: deviceScaleFactor, target: { kind: "browser_chrome", window_generation: windowGeneration } }, screen, undefined, { resume, watched, presentedSize: viewport => { lastViewport.current = viewport; if (fit.current) { const extra = viewport.width - fit.current; if (extra >= 0 && extra <= 32) frameExtra.current = extra } projectNow() } })
          deadline = firstFrameDeadline(watched)
          while (active) { if (await (painted ? display.next() : deadline.within(display.next()))) { painted = true; matchToolbar(screen); lastViewport.current = display.viewport ?? lastViewport.current; ready = true
            flush()
            if (!delivery.busy && !outbox.pending && wheelHold.pending && display.viewport) {
              const queuedWheel = wheelHold.drain(display.viewport)
              if (queuedWheel) deliver(queuedWheel)
            }
            if (active) interruption.healed() } if (active) onViewport(display.viewport); delay = 250 }
        } catch (error) {
          lastFailure = browserFailureReason(error)
          unavailableDisplay = (displayReady !== undefined && !displayReady.value) || isDisplayUnavailableError(error)
          retiredDisplay = isRetiredDisplayReference(error)
          if (active) {
            emitBrowserDiagnostic(screen,{stage:"chrome_display_error",reason:lastFailure,elapsed_ms:Math.round(performance.now()-started)})
            if (!unavailableDisplay) interruption.raised(browserTabStripInterrupted(lastFailure))
            // a live resize retires the window under a re-binding band: its old binding is refused, or its
            // capture of the window that is still changing size fails, until the next state read names the new window.
            // That is a rebind, not a band that cannot paint; one that does not paint within the hold is let go.
            const rebinding = unscaled && performance.now() - started < WINDOW_REBIND_HOLD_MS
            if (!painted && !rebinding && !unavailableDisplay) { active = false; unavailable.current(); return }
          }
        }
        finally { ready = false; if (active) outbox.away(); deadline?.close(); deadline = undefined; const skipRemote = unavailableDisplay || retiredDisplay; await display?.close({ preserveFrame: active, suspend: active && !skipRemote, ...(skipRemote ? { skipRemote: true } : {}) }).catch(() => {}); display = undefined }
        if (!active) return
        if (unavailableDisplay) {
          await waitUntilDisplayReady({ client, ready: displayReady, requireWindow: true, signal: abort.signal, active: () => active })
          delay = 250
        } else {
          await abortableWait(delay, abort.signal)
        }
      }
    })()
    // A re-bind (live resize, another Tab) keeps the last band frame on this same canvas until the new binding paints.
    return () => { active = false; clearTimeout(flushTimer); clearTimeout(outlivesTimer); unwatchTransport?.(); unwatchReady?.(); outbox.away(); abort.abort(); watched.close(); interruption.healed(); releaseKeys(); releaseWheel(); releaseGestures(); void display?.close({ preserveFrame: true }).catch(() => {}) }
  }, [client, tabId, generation, deviceScaleFactor, windowGeneration, unscaled, displayReady, onViewport])
  return <canvas ref={canvas} className="kernel-browser-band" tabIndex={0} role="img" aria-label="Browser tab strip and address bar" />
})
