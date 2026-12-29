// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useRef, type RefObject } from "react"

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
const FOLDED_TAP_MAX_PX = 8
const EXIT_MS = 110
const SPRING_MS = 140
// The Desk is asked for right after the way out; a page this slow, or one that keeps its window, gets the bars back in place.
const ARRIVE_LIMIT_MS = 1500
const EASE_OUT = "cubic-bezier(0.22, 1, 0.36, 1)"

function allowsMotion(frame: HTMLElement, height: number): boolean {
  const view = frame.ownerDocument.defaultView
  return Boolean(view?.matchMedia?.("(prefers-reduced-motion: no-preference)")?.matches && height > 0)
}

function isInsideStrip(target: EventTarget | null | undefined, element: HTMLElement, extra: HTMLElement | null): boolean {
  if (!target) return true
  if (typeof (target as Node).nodeType !== "number") return false
  return element.contains(target as Node) || Boolean(extra && extra.contains(target as Node))
}

function edgeTouchCount(event: TouchEvent, element: HTMLElement, extra: HTMLElement | null): number {
  let count = 0
  for (let i = 0; i < event.touches.length; i++) {
    if (isInsideStrip(event.touches[i]?.target, element, extra)) count += 1
  }
  return count
}

function startedTouch(event: TouchEvent, element: HTMLElement, extra: HTMLElement | null): Touch | undefined {
  if (event.changedTouches) {
    for (let i = 0; i < event.changedTouches.length; i++) {
      const item = event.changedTouches[i]
      if (item && isInsideStrip(item.target, element, extra)) return item
    }
  }
  for (let i = 0; i < event.touches.length; i++) {
    const item = event.touches[i]
    if (item && isInsideStrip(item.target, element, extra)) return item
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

// Reserve the two noninteractive edge strips for a single finger. The sheet
// only observes touches, leaving native controls and scrolling alone.
export function useEdgeSwipe(
  ref: RefObject<HTMLElement | null>,
  zone: "top" | "bottom" | "panel",
  perform: () => void,
  getDragTargets?: () => EdgeSwipeDragTargets | null,
  onTap?: () => void,
) {
  // React 19.2.6 does not refresh useEffectEvent inside React.memo components (row 2387),
  // freezing callbacks from the first render (e.g. locked=true in PhoneStatusBar). Keep them in refs.
  const performRef = useRef(perform)
  const dragTargetsRef = useRef(getDragTargets)
  const onTapRef = useRef(onTap)
  useLayoutEffect(() => {
    performRef.current = perform
    dragTargetsRef.current = getDragTargets
    onTapRef.current = onTap
  })
  const run = () => performRef.current()
  const resolveDrag = () => dragTargetsRef.current?.() ?? null
  useLayoutEffect(() => {
    const element = ref.current!
    const dir = zone === "top" ? 1 : -1
    let foldedHandle: HTMLElement | null = null
    let start: { readonly id: number; readonly x: number; readonly y: number; readonly onRange: boolean; readonly onHandle: boolean; lastY: number; lastT: number; vy: number; maxMove: number } | null = null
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

    const isFoldedStrip = () =>
      zone === "bottom"
      && element.dataset.phoneFoldedHandle === "true"
      && element.parentElement?.dataset.phoneOverlay !== "true"

    const isOnFoldedHandle = (event: TouchEvent, touch: Touch): boolean => {
      if (!foldedHandle) return false
      const rect = foldedHandle.getBoundingClientRect()
      if (rect.width > 0 && rect.height > 0) {
        return touch.clientX >= rect.left && touch.clientX <= rect.right && touch.clientY >= rect.top && touch.clientY <= rect.bottom
      }
      const target = event.target as Node | null
      return Boolean(target && foldedHandle.contains(target))
    }

    const setHandlePressed = (pressed: boolean) => {
      if (!foldedHandle) return
      if (pressed) foldedHandle.dataset.pressed = "true"
      else delete foldedHandle.dataset.pressed
    }

    function cancel() {
      const active = drag
      start = null
      drag = null
      setHandlePressed(false)
      if (active) {
        clearInline(active.home, active.frame, active.controls, active.dock)
      }
    }

    function down(event: TouchEvent) {
      const touch = startedTouch(event, element, foldedHandle)
      // Chrome may adjust a nearby contact onto the strip. Only claim starts inside the bottom edge.
      if (zone === "bottom" && touch) {
        const edgeRect = element.getBoundingClientRect()
        const stripTop = edgeRect.height > 0 ? edgeRect.top : (foldedHandle?.getBoundingClientRect().top ?? edgeRect.top)
        if (touch.clientY < stripTop) return cancel()
      }
      // Quick Settings ("panel") allows vertical swipe-up starting on brightness/volume range sliders;
      // horizontal drags cancel in move() so the slider keeps horizontal control.
      const excluded = zone === "panel"
        ? "input:not([type=range]),textarea,[contenteditable=true]"
        : "input,textarea,[contenteditable=true]"
      const valid = edgeTouchCount(event, element, foldedHandle) === 1 && touch && !(event.target as Element).closest(excluded)
      if (!valid) return cancel()
      if (arrived) {
        // On its way to the Desk: a second touch brings it there at once and drags nothing, the window is already leaving.
        settling?.finish?.()
        return cancel()
      }
      if (settling) {
        const prev = settling
        clearSettle()
        clearInline(prev.home, prev.frame, prev.controls, prev.dock)
      }
      const onRange = zone === "panel" && Boolean((event.target as Element).closest("input[type=range]"))
      const onHandle = isFoldedStrip() && isOnFoldedHandle(event, touch)
      start = { id: touch.identifier, x: touch.clientX, y: touch.clientY, onRange, onHandle, lastY: touch.clientY, lastT: event.timeStamp, vy: 0, maxMove: 0 }
      if (onHandle) setHandlePressed(true)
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
      if (edgeTouchCount(event, element, foldedHandle) !== 1) return cancel()
      const touch = findTouch(event.touches, start.id) ?? findTouch(event.changedTouches, start.id)
      if (!touch) return cancel()
      const prevY = start.lastY
      const prevT = start.lastT
      start.lastY = touch.clientY
      start.lastT = event.timeStamp
      const dx = Math.abs(touch.clientX - start.x)
      const dy = Math.abs(touch.clientY - start.y)
      start.maxMove = Math.max(start.maxMove, Math.hypot(dx, dy))
      if (start.maxMove > FOLDED_TAP_MAX_PX) setHandlePressed(false)
      if (drag) {
        const upward = Math.max(0, start.y - touch.clientY)
        const dt = Math.max(1, event.timeStamp - drag.lastT)
        drag.vy = (drag.lastY - touch.clientY) / dt
        drag.lastY = touch.clientY
        drag.lastT = event.timeStamp
        // A real thumb arc often drifts sideways before sweeping up (row 2387): wait for vertical
        // travel to catch up rather than cancelling early, so slanted starts still go home while
        // purely sideways wiggles never lift the window. When sharing the strip with the folded
        // prompt tap handle, keep an 8 px deadzone so a trembling tap never jitters the window.
        const engageMin = start.onHandle ? FOLDED_TAP_MAX_PX : 0
        if (!drag.engaged && (upward <= engageMin || upward < dx)) return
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
        cancel()
        run()
      }
    }

    function end(event: TouchEvent) {
      if (!start) return
      const touch = findTouch(event.changedTouches, start.id)
      if (!touch) {
        // An unrelated resting finger elsewhere on the glass lifted; keep tracking our edge touch.
        if (event.changedTouches && event.changedTouches.length > 0) return
        return cancel()
      }
      const origin = start
      const active = drag
      start = null
      drag = null
      setHandlePressed(false)
      if (edgeTouchCount(event, element, foldedHandle) !== 0) {
        if (active) clearInline(active.home, active.frame, active.controls, active.dock)
        return
      }
      const dx = Math.abs(touch.clientX - origin.x)
      const dy = Math.abs(touch.clientY - origin.y)
      const maxMove = Math.max(origin.maxMove, Math.hypot(dx, dy))
      const distance = (touch.clientY - origin.y) * dir
      if (active?.engaged) {
        const rawDt = Math.max(0, event.timeStamp - active.lastT)
        const vy = touch.clientY !== active.lastY ? (active.lastY - touch.clientY) / Math.max(1, rawDt) : rawDt <= 80 ? active.vy : 0
        const committed = (distance >= COMMIT_PX || (distance >= FLICK_PX && vy >= FLICK_PX_PER_MS)) && distance > dx * 1.5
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
      if (committed) {
        run()
        return
      }
      if (origin.onHandle && isFoldedStrip() && maxMove <= FOLDED_TAP_MAX_PX && onTapRef.current) {
        if (event.cancelable) event.preventDefault()
        onTapRef.current()
      }
    }

    function onCancel(event: TouchEvent) {
      if (start && event.changedTouches && event.changedTouches.length > 0 && !findTouch(event.changedTouches, start.id)) {
        return
      }
      cancel()
    }

    // Chrome adjusts touches toward mouse targets. Keep the handle eligible without taking focus.
    function keepFocus(event: MouseEvent) { event.preventDefault() }
    const bindHandle = (target: HTMLElement | null) => {
      if (foldedHandle === target) return
      if (foldedHandle) {
        setHandlePressed(false)
        foldedHandle.removeEventListener("touchstart", down)
        foldedHandle.removeEventListener("touchmove", move)
        foldedHandle.removeEventListener("touchcancel", onCancel)
        foldedHandle.removeEventListener("touchend", end)
      }
      foldedHandle = target
      if (foldedHandle) {
        foldedHandle.addEventListener("touchstart", down, { passive: false })
        foldedHandle.addEventListener("touchmove", move, { passive: true })
        foldedHandle.addEventListener("touchcancel", onCancel)
        foldedHandle.addEventListener("touchend", end, { passive: false })
      }
    }
    const syncHandle = () => {
      if (zone !== "bottom") return
      const host = element.parentElement
      const next = element.dataset.phoneFoldedHandle === "true"
        ? host?.querySelector<HTMLElement>(':scope > .shell > .prompt-bar[data-phone-folded="true"]:not([data-phone-folded-voice="true"]) > .phone-show-prompt') ?? null
        : null
      bindHandle(next)
    }
    if (zone === "bottom" && element.dataset.phoneFoldedHandle !== "true" && element.parentElement?.querySelector(':scope > .shell > .desktop[data-phone-folded-handle="true"]')) {
      element.dataset.phoneFoldedHandle = "true"
    }
    const ViewObserver = zone === "bottom" ? element.ownerDocument.defaultView?.MutationObserver : undefined
    const handleObserver = ViewObserver ? new ViewObserver(syncHandle) : null
    handleObserver?.observe(element, { attributes: true, attributeFilter: ["data-phone-folded-handle"] })
    syncHandle()

    if (zone === "bottom") element.addEventListener("mousedown", keepFocus)
    element.addEventListener("touchstart", down, { passive: zone === "panel" })
    element.addEventListener("touchmove", move, { passive: true })
    element.addEventListener("touchcancel", onCancel)
    element.addEventListener("touchend", end, { passive: zone === "panel" })
    return () => {
      handleObserver?.disconnect()
      bindHandle(null)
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
