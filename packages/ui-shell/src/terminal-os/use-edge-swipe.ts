// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useRef, type RefObject } from "react"
import {
  isPhoneSwipeTelemetryEnabled,
  PHONE_SWIPE_NO_END_MS,
  reportPhoneSwipe,
  type PhoneSwipeOutcome,
  type PhoneSwipeSurface,
} from "./phone-swipe-telemetry.js"

export interface EdgeSwipeDragTargets {
  readonly home: HTMLElement | null
  readonly frame: HTMLElement | null
  readonly controls?: HTMLElement | null
  readonly dock?: HTMLElement | null
  readonly prompt?: HTMLElement | null
}

const COMMIT_PX = 48
const FLICK_PX = 24
const FLICK_PX_PER_MS = 0.45
const EXIT_MS = 110
const SPRING_MS = 140
// The Desk is asked for right after the way out; a page this slow, or one that keeps its window, gets the bars back in place.
const ARRIVE_LIMIT_MS = 1500
const EASE_OUT = "cubic-bezier(0.22, 1, 0.36, 1)"

function allowsMotion(frame: HTMLElement, height: number): boolean {
  const view = frame.ownerDocument.defaultView
  return Boolean(view?.matchMedia?.("(prefers-reduced-motion: no-preference)")?.matches && height > 0)
}

function isInsideElement(target: EventTarget | null | undefined, element: HTMLElement): boolean {
  if (!target) return true
  return typeof (target as Node).nodeType === "number" && element.contains(target as Node)
}

function edgeTouchCount(event: TouchEvent, element: HTMLElement): number {
  let count = 0
  for (let i = 0; i < event.touches.length; i++) {
    if (isInsideElement(event.touches[i]?.target, element)) count += 1
  }
  return count
}

function startedTouch(event: TouchEvent, element: HTMLElement): Touch | undefined {
  if (event.changedTouches) {
    for (let i = 0; i < event.changedTouches.length; i++) {
      const item = event.changedTouches[i]
      if (item && isInsideElement(item.target, element)) return item
    }
  }
  for (let i = 0; i < event.touches.length; i++) {
    const item = event.touches[i]
    if (item && isInsideElement(item.target, element)) return item
  }
  return event.changedTouches?.[0] ?? event.touches[0]
}

function findTouch(list: TouchList | undefined, id: number): Touch | undefined {
  if (!list) return undefined
  for (let i = 0; i < list.length; i++) {
    const item = list[i]
    if (item && item.identifier === id) return item
  }
  return undefined
}

function telemetrySurfaceFor(zone: "top" | "bottom" | "panel"): PhoneSwipeSurface | null {
  if (zone === "bottom") return "home_edge"
  if (zone === "top") return "status_bar"
  return null
}

function monoNow(): number {
  return typeof performance !== "undefined" && typeof performance.now === "function" ? performance.now() : Date.now()
}

// Reserve the two noninteractive edge strips for a single finger. The sheet
// only observes touches, leaving native controls and scrolling alone.
export function useEdgeSwipe(
  ref: RefObject<HTMLElement | null>,
  zone: "top" | "bottom" | "panel",
  perform: () => void,
  getDragTargets?: () => EdgeSwipeDragTargets | null,
) {
  // React 19.2.6 does not refresh useEffectEvent inside React.memo components (row 2387),
  // freezing callbacks from the first render (e.g. locked=true in PhoneStatusBar). Keep them in refs.
  const performRef = useRef(perform)
  const dragTargetsRef = useRef(getDragTargets)
  useLayoutEffect(() => {
    performRef.current = perform
    dragTargetsRef.current = getDragTargets
  })
  const run = () => performRef.current()
  const resolveDrag = () => dragTargetsRef.current?.() ?? null
  useLayoutEffect(() => {
    const element = ref.current!
    const telemetrySurface = telemetrySurfaceFor(zone)
    const dir = zone === "top" ? 1 : -1
    let start: {
      readonly id: number
      readonly x: number
      readonly y: number
      readonly atMs: number
      readonly onRange: boolean
      lastX: number
      lastY: number
      lastT: number
      vy: number
      noEndTimer: ReturnType<typeof setTimeout> | null
    } | null = null
    let drag: {
      readonly home: HTMLElement | null
      readonly frame: HTMLElement
      readonly controls: HTMLElement | null
      readonly dock: HTMLElement | null
      readonly prompt: HTMLElement | null
      readonly height: number
      lastY: number
      lastT: number
      vy: number
      engaged: boolean
    } | null = null
    let arrived: (() => void) | null = null
    let settling: { readonly home: HTMLElement | null; readonly frame: HTMLElement; readonly controls: HTMLElement | null; readonly dock: HTMLElement | null; readonly finish: (() => void) | null } | null = null
    let settleTimer: ReturnType<typeof setTimeout> | null = null
    let settleCleanup: (() => void) | null = null

    const emitOutcome = (outcome: PhoneSwipeOutcome, upwardPx: number, sidewaysPx: number, durationMs: number) => {
      if (!telemetrySurface || !isPhoneSwipeTelemetryEnabled()) return
      reportPhoneSwipe({ surface: telemetrySurface, outcome, upwardPx, sidewaysPx, durationMs })
    }

    const clearNoEnd = (entry: typeof start) => {
      if (entry?.noEndTimer !== null && entry?.noEndTimer !== undefined) {
        clearTimeout(entry.noEndTimer)
        entry.noEndTimer = null
      }
    }

    const clearSettle = () => {
      if (settleTimer !== null) {
        clearTimeout(settleTimer)
        settleTimer = null
      }
      settleCleanup?.()
      settleCleanup = null
      settling = null
    }

    const clearInline = (home: HTMLElement | null, frame: HTMLElement, controls: HTMLElement | null, dock: HTMLElement | null) => {
      frame.style.removeProperty("transition")
      frame.style.removeProperty("transform")
      frame.style.removeProperty("transform-origin")
      frame.style.removeProperty("opacity")
      delete frame.dataset.homeDragging
      if (controls) {
        controls.style.removeProperty("transition")
        controls.style.removeProperty("opacity")
        delete controls.dataset.homeDragging
      }
      if (home) delete home.dataset.homeDragging
      if (dock) delete dock.dataset.homeDragging
    }

    /** The Dock and the input bar start for the Desk with the finger's lift, next to the leaving window. They must not wait for the
     * page to draw the Desk without a window, which takes longer than the way out. Their places are those of the Desk's own rules; the
     * window stays out until that Desk is there. */
    const arrive = ({ home, frame, controls, dock, prompt }: { readonly home: HTMLElement | null; readonly frame: HTMLElement; readonly controls: HTMLElement | null; readonly dock: HTMLElement | null; readonly prompt: HTMLElement | null }) => {
      const shell = dock?.parentElement
      if (!shell || !prompt) return
      dock.style.transform = "none"
      dock.style.opacity = "1"
      prompt.style.transform = "var(--prompt-desk-place)"
      const observer = new shell.ownerDocument.defaultView!.MutationObserver(() => { if (!shell.dataset.phoneWindow) arrived?.() })
      observer.observe(shell, { attributes: true, attributeFilter: ["data-phone-window"] })
      const timer = setTimeout(() => arrived?.(), ARRIVE_LIMIT_MS)
      arrived = () => {
        arrived = null
        observer.disconnect()
        clearTimeout(timer)
        for (const part of [dock, prompt]) part.style.removeProperty("transform")
        dock.style.removeProperty("opacity")
        clearInline(home, frame, controls, dock)
      }
    }

    function cancel() {
      const active = drag
      clearNoEnd(start)
      start = null
      drag = null
      if (active) {
        clearInline(active.home, active.frame, active.controls, active.dock)
      }
    }

    function down(event: TouchEvent) {
      const touch = startedTouch(event, element)
      // Chrome may adjust a nearby contact onto the strip. Only claim starts inside the bottom edge.
      if (zone === "bottom" && touch && touch.clientY < element.getBoundingClientRect().top) {
        emitOutcome("above_edge", 0, 0, 0)
        return cancel()
      }
      // Quick Settings ("panel") allows vertical swipe-up starting on brightness/volume range sliders;
      // horizontal drags cancel in move() so the slider keeps horizontal control.
      const excluded = zone === "panel"
        ? "input:not([type=range]),textarea,[contenteditable=true]"
        : "input,textarea,[contenteditable=true]"
      const touchCount = edgeTouchCount(event, element)
      if (!touch || touchCount !== 1) {
        emitOutcome("multi_touch", 0, 0, 0)
        return cancel()
      }
      if ((event.target as Element).closest(excluded)) {
        emitOutcome("excluded", 0, 0, 0)
        return cancel()
      }
      if (arrived) {
        // On its way to the Desk: a second touch brings it there at once and drags nothing, the window is already leaving.
        emitOutcome("arrived_guard", 0, 0, 0)
        settling?.finish?.()
        return cancel()
      }
      if (settling) {
        const prev = settling
        clearSettle()
        clearInline(prev.home, prev.frame, prev.controls, prev.dock)
      }
      if (start) {
        const prev = start
        clearNoEnd(prev)
        emitOutcome("no_end", (prev.lastY - prev.y) * dir, Math.abs(prev.lastX - prev.x), monoNow() - prev.atMs)
      }
      const onRange = zone === "panel" && Boolean((event.target as Element).closest("input[type=range]"))
      const entry = {
        id: touch.identifier,
        x: touch.clientX,
        y: touch.clientY,
        atMs: monoNow(),
        onRange,
        lastX: touch.clientX,
        lastY: touch.clientY,
        lastT: event.timeStamp,
        vy: 0,
        noEndTimer: null as ReturnType<typeof setTimeout> | null,
      }
      if (telemetrySurface && isPhoneSwipeTelemetryEnabled()) {
        entry.noEndTimer = setTimeout(() => {
          if (start !== entry) return
          entry.noEndTimer = null
          emitOutcome("no_end", (entry.lastY - entry.y) * dir, Math.abs(entry.lastX - entry.x), monoNow() - entry.atMs)
        }, PHONE_SWIPE_NO_END_MS)
      }
      start = entry
      if (zone === "bottom") {
        const targets = resolveDrag()
        // Measure frame height before toggling data-home-dragging so touchstart never triggers read-after-write layout (Row 1394).
        const frameHeight = targets?.frame ? targets.frame.offsetHeight : 0
        if (targets?.frame && allowsMotion(targets.frame, frameHeight)) {
          // Pre-warm Desk and promote the active window on touchstart so the first upward touchmove paints immediately (Row 1394).
          if (targets.home) targets.home.dataset.homeDragging = "true"
          targets.frame.dataset.homeDragging = "true"
          if (targets.controls) targets.controls.dataset.homeDragging = "true"
          drag = {
            home: targets.home,
            frame: targets.frame,
            controls: targets.controls ?? null,
            dock: targets.dock ?? null,
            prompt: targets.prompt ?? null,
            height: Math.max(320, frameHeight),
            lastY: touch.clientY,
            lastT: event.timeStamp,
            vy: 0,
            engaged: false,
          }
        } else {
          drag = null
        }
      } else {
        drag = null
      }
      if (event.cancelable && zone !== "panel") event.preventDefault()
    }

    function move(event: TouchEvent) {
      if (!start) return
      if (edgeTouchCount(event, element) !== 1) {
        emitOutcome("multi_touch", (start.lastY - start.y) * dir, Math.abs(start.lastX - start.x), monoNow() - start.atMs)
        return cancel()
      }
      const touch = findTouch(event.touches, start.id) ?? findTouch(event.changedTouches, start.id)
      if (!touch) return cancel()
      const prevY = start.lastY
      const prevT = start.lastT
      start.lastX = touch.clientX
      start.lastY = touch.clientY
      start.lastT = event.timeStamp
      const dx = Math.abs(touch.clientX - start.x)
      const dy = Math.abs(touch.clientY - start.y)
      if (drag) {
        const upward = Math.max(0, start.y - touch.clientY)
        const dt = Math.max(1, event.timeStamp - drag.lastT)
        drag.vy = (drag.lastY - touch.clientY) / dt
        drag.lastY = touch.clientY
        drag.lastT = event.timeStamp
        // A real thumb arc often drifts sideways before sweeping up (row 2387): wait for vertical
        // travel to catch up rather than cancelling early, so slanted starts still go home while
        // purely sideways wiggles never lift the window.
        if (!drag.engaged && (upward <= 0 || upward < dx)) return
        if (!drag.engaged) {
          drag.engaged = true
          if (drag.home) drag.home.dataset.homeDragging = "true"
          drag.frame.dataset.homeDragging = "true"
          if (drag.controls) drag.controls.dataset.homeDragging = "true"
          drag.frame.style.transition = "none"
          drag.frame.style.transformOrigin = "50% 100%"
          if (drag.controls) drag.controls.style.transition = "none"
        }
        const progress = Math.min(1, upward / Math.max(220, drag.height * 0.45))
        const lift = Math.round(upward * 0.55)
        const scale = (1 - progress * 0.14).toFixed(4)
        drag.frame.style.transform = `translate3d(0, ${-lift}px, 0) scale(${scale})`
        drag.frame.style.opacity = String(Math.max(0.18, 1 - progress * 0.72))
        if (drag.controls) drag.controls.style.opacity = String(Math.max(0, 1 - progress * 1.6))
        return
      }
      if (zone === "bottom") {
        // Commit bottom home swipes on touchend even over overlays (drag === null) so a swipe
        // that pulls back down leaves the sheet standing, while quick flicks still register.
        const dt = Math.max(1, event.timeStamp - prevT)
        start.vy = (prevY - touch.clientY) / dt
        return
      }
      if (start.onRange && dx > 12 && dx > dy) return cancel()
      const distance = (touch.clientY - start.y) * dir
      if (distance >= COMMIT_PX && distance > dx * 1.5) {
        const elapsed = monoNow() - start.atMs
        cancel()
        emitOutcome("quick_opened", distance, dx, elapsed)
        run()
      }
    }

    function end(event: TouchEvent) {
      if (!start) return
      const touch = findTouch(event.changedTouches, start.id) ?? (event.changedTouches?.length ? undefined : undefined)
      if (!touch) {
        // An unrelated resting finger elsewhere on the glass lifted; keep tracking our edge touch.
        if (event.changedTouches && event.changedTouches.length > 0) return
        return cancel()
      }
      const origin = start
      const active = drag
      clearNoEnd(origin)
      start = null
      drag = null
      if (edgeTouchCount(event, element) !== 0) {
        emitOutcome("multi_touch", (touch.clientY - origin.y) * dir, Math.abs(touch.clientX - origin.x), monoNow() - origin.atMs)
        if (active) clearInline(active.home, active.frame, active.controls, active.dock)
        return
      }
      const dx = Math.abs(touch.clientX - origin.x)
      const distance = (touch.clientY - origin.y) * dir
      const elapsed = monoNow() - origin.atMs
      if (active?.engaged) {
        const rawDt = Math.max(0, event.timeStamp - active.lastT)
        const vy = touch.clientY !== active.lastY ? (active.lastY - touch.clientY) / Math.max(1, rawDt) : rawDt <= 80 ? active.vy : 0
        const committed = (distance >= COMMIT_PX || (distance >= FLICK_PX && vy >= FLICK_PX_PER_MS)) && distance > dx * 1.5
        if (committed) emitOutcome("home_sent", distance, dx, elapsed)
        else emitOutcome(distance <= dx * 1.5 && dx > 0 ? "sideways" : "short", distance, dx, elapsed)
        const { home, frame, controls, dock, prompt } = active
        let finished = false
        const done = () => {
          if (finished) return
          finished = true
          clearSettle()
          if (!arrived) clearInline(home, frame, controls, dock)
          if (committed) run()
        }
        settling = { home, frame, controls, dock, finish: committed ? done : null }
        const onEnd = (e: TransitionEvent) => { if (e.target === frame && e.propertyName === "transform") done() }
        frame.addEventListener("transitionend", onEnd)
        settleCleanup = () => frame.removeEventListener("transitionend", onEnd)
        if (committed) {
          // Pre-warm hidden phone dock out of content-visibility:hidden during the committed exit transition
          // (keeping touchstart free of dock style recalc while avoiding a thaw stall at returnToDesk).
          if (dock) dock.dataset.homeDragging = "true"
          arrive(active)
          settleTimer = setTimeout(done, EXIT_MS + 25)
          frame.style.transition = `transform ${EXIT_MS}ms ${EASE_OUT}, opacity ${EXIT_MS}ms ease-out`
          frame.style.transform = "translate3d(0, -180px, 0) scale(0.84)"
          frame.style.opacity = "0"
          if (controls) {
            controls.style.transition = `opacity ${EXIT_MS}ms ease-out`
            controls.style.opacity = "0"
          }
        } else {
          settleTimer = setTimeout(done, SPRING_MS + 25)
          frame.style.transition = `transform ${SPRING_MS}ms ${EASE_OUT}, opacity ${SPRING_MS}ms ease-out`
          frame.style.transform = "translate3d(0, 0, 0) scale(1)"
          frame.style.opacity = "1"
          if (controls) {
            controls.style.transition = `opacity ${SPRING_MS}ms ease-out`
            controls.style.opacity = "1"
          }
        }
        return
      }
      if (active) clearInline(active.home, active.frame, active.controls, active.dock)
      const rawDt = Math.max(0, event.timeStamp - origin.lastT)
      const vy = touch.clientY !== origin.lastY ? (origin.lastY - touch.clientY) / Math.max(1, rawDt) : rawDt <= 80 ? origin.vy : 0
      const committed = zone === "bottom"
        ? (distance >= COMMIT_PX || (distance >= FLICK_PX && vy >= FLICK_PX_PER_MS)) && distance > dx * 1.5
        : distance >= COMMIT_PX && distance > dx * 1.5
      if (!committed) {
        emitOutcome(distance <= dx * 1.5 && dx > 0 ? "sideways" : "short", distance, dx, elapsed)
        return
      }
      emitOutcome(zone === "bottom" ? "home_sent" : "quick_opened", distance, dx, elapsed)
      run()
    }

    function onCancel(event: TouchEvent) {
      if (start && event.changedTouches && event.changedTouches.length > 0 && !findTouch(event.changedTouches, start.id)) {
        return
      }
      if (start) {
        emitOutcome("cancelled", (start.lastY - start.y) * dir, Math.abs(start.lastX - start.x), monoNow() - start.atMs)
      }
      cancel()
    }

    // Chrome adjusts touches toward mouse targets. Keep the handle eligible without taking focus.
    function keepFocus(event: MouseEvent) { event.preventDefault() }
    if (zone === "bottom") element.addEventListener("mousedown", keepFocus)
    element.addEventListener("touchstart", down, { passive: zone === "panel" })
    element.addEventListener("touchmove", move, { passive: true })
    element.addEventListener("touchcancel", onCancel)
    element.addEventListener("touchend", end, { passive: true })
    return () => {
      cancel()
      arrived?.()
      if (settling) {
        const pending = settling
        clearSettle()
        clearInline(pending.home, pending.frame, pending.controls, pending.dock)
      }
      if (zone === "bottom") element.removeEventListener("mousedown", keepFocus)
      element.removeEventListener("touchstart", down)
      element.removeEventListener("touchmove", move)
      element.removeEventListener("touchcancel", onCancel)
      element.removeEventListener("touchend", end)
    }
  }, [ref, zone])
}
