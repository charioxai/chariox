// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { phoneMediaQuery } from "@chariox/terminal-os-model"

const MAX = 5, SLOP = 8, TAP_MS = 300, TAP_PX = 40, COLUMN_MARGIN = 8
const INTERACTIVE = "a[href],button,input,textarea,select,label,summary,video,audio,canvas,[role=button],[role=link],[contenteditable]:not([contenteditable=false])"
const LAYERS = ".kernel-browser-page-inputs, .kernel-browser-page-pointer"
type Point = { readonly x: number; readonly y: number }
type Rect = Point & { readonly width: number; readonly height: number }

const parentOf = (element: Element): Element | null => element.assignedSlot ?? element.parentElement ?? (element.getRootNode() as Partial<ShadowRoot>).host ?? null
const lineage = (element: Element | null): Element[] => { const found: Element[] = []; for (let at = element; at && found.length < 512; at = parentOf(at)) found.push(at); return found }
const targetOf = (event: Event): Element | null => { const node = event.composedPath()[0] as Node | undefined; return node?.nodeType === 1 ? node as Element : node?.parentElement ?? null }
const styleOf = (element: Element) => element.ownerDocument.defaultView!.getComputedStyle(element)
const clamp = (value: number, low: number, high: number) => Math.min(high, Math.max(low, value))

/** Pinch and double-tap zoom of a Browser page on the phone. The phone's own screens never zoom, so the page's layer is scaled inside
 * its surface, and the surface keeps its size: the kernel's page is not laid out again. The mirrored page is a document of
 * its own, nested frames too, so touches are read in each of them. Distances are read in screen px, which the zoom does not change. */
export function bindPageZoom(root: HTMLElement) {
  const owner = root.ownerDocument.defaultView!
  let scale = 1, x = 0, y = 0, frame = 0, glide = 0
  let pinch: { readonly heard: Window; readonly distance: number; readonly scale: number; readonly at: Point; readonly page: Point; readonly screen: Point } | null = null
  let finger: { readonly id: number; readonly start: Point; readonly target: Element | null; readonly at: number; readonly second: boolean; readonly pages: boolean; last: Point; time: number; speed: Point; moved: boolean } | null = null
  let tapped: { readonly at: number; readonly screen: Point } | null = null
  let press: { readonly id: number; readonly target: Element | null } | null = null, claimed = false
  const places = new Map<Window | HTMLElement, () => void>()

  /** Written on the layers themselves: a value they inherit would make the browser style everything in the surface again for each picture. */
  const paint = () => {
    frame = 0
    for (const layer of root.children) if (layer.matches(LAYERS)) (layer as HTMLElement).style.transform = scale === 1 ? "" : `translate3d(${x}px, ${y}px, 0) scale(${scale})`
  }
  // The agent's pointer can come while the page is zoomed.
  const layers = new owner.MutationObserver(paint); layers.observe(root, { childList: true })
  /** Shows the page at `next`, never past its edges. Returns what the edges kept back. */
  const show = (next: number, left: number, top: number): Point => {
    scale = clamp(next, 1, MAX)
    x = clamp(left, root.clientWidth * (1 - scale), 0); y = clamp(top, root.clientHeight * (1 - scale), 0)
    frame ||= owner.requestAnimationFrame(paint)
    return { x: left - x, y: top - y }
  }
  const settle = (next: number, left: number, top: number) => {
    root.dataset.pageZoomMoves = ""; owner.setTimeout(() => { delete root.dataset.pageZoomMoves }, 300)
    show(next, left, top); listen()
  }
  /** A point of a mirrored document, in the surface. */
  const inSurface = (view: Window, point: Point): Point => {
    let at = point
    for (let win = view; win !== owner && win.frameElement; win = win.parent) { const box = win.frameElement.getBoundingClientRect(); at = { x: box.left + at.x * box.width / win.innerWidth, y: box.top + at.y * box.height / win.innerHeight } }
    const box = root.getBoundingClientRect()
    return { x: at.x - box.left, y: at.y - box.top }
  }
  const screenOf = (touch: Touch): Point => ({ x: touch.screenX, y: touch.screenY })
  const pair = (touches: TouchList) => { const [a, b] = [touches[0]!, touches[1]!]; return { distance: Math.max(1, Math.hypot(a.screenX - b.screenX, a.screenY - b.screenY)), client: { x: (a.clientX + b.clientX) / 2, y: (a.clientY + b.clientY) / 2 }, screen: { x: (a.screenX + b.screenX) / 2, y: (a.screenY + b.screenY) / 2 } } }
  /** The gesture is the view's from here: the page's press ends without a click or a drag. */
  const claim = () => {
    if (claimed) return
    claimed = true
    const Cancel = press?.target?.ownerDocument.defaultView?.PointerEvent
    if (press && Cancel) press.target!.dispatchEvent(new Cancel("pointercancel", { pointerId: press.id, pointerType: "touch", bubbles: true, composed: true }))
  }
  /** Moves the zoomed view; at its edge the page itself scrolls on. */
  const pan = (dx: number, dy: number, target: Element | null) => {
    const rest = show(scale, x + dx, y + dy), left = -rest.x / scale, top = -rest.y / scale
    const scrollers = target ? lineage(target) : []
    for (const [axis, by] of [["x", left], ["y", top]] as const) {
      if (Math.abs(by) < .5) continue
      for (const element of scrollers) {
        const page = element === element.ownerDocument.scrollingElement, before = axis === "x" ? element.scrollLeft : element.scrollTop
        if (!page && !/auto|scroll/.test(styleOf(element)[axis === "x" ? "overflowX" : "overflowY"])) continue
        element.scrollBy({ [axis === "x" ? "left" : "top"]: by, behavior: "instant" })
        if ((axis === "x" ? element.scrollLeft : element.scrollTop) !== before) break
      }
    }
  }
  const stop = () => { if (glide) owner.cancelAnimationFrame(glide); glide = 0 }
  const fling = (speed: Point, target: Element | null) => {
    let last = owner.performance.now(), { x: vx, y: vy } = speed
    const step = (now: number) => {
      const ms = Math.min(50, now - last), slow = Math.exp(-ms / 325); last = now
      pan(vx * ms, vy * ms, target); vx *= slow; vy *= slow
      glide = scale > 1 && Math.hypot(vx, vy) > .03 ? owner.requestAnimationFrame(step) : 0
    }
    glide = owner.requestAnimationFrame(step)
  }
  /** Zooms to the text column under the finger, or back. A button keeps both its presses, and a page that turned double tap off keeps it off. */
  const doubleTap = (view: Window, touch: Touch, target: Element | null): boolean => {
    const line = lineage(target)
    // The video of a page has no elements to tell apart.
    if (view !== owner && line.some(element => element.matches(INTERACTIVE) || styleOf(element).touchAction !== "auto")) return false
    if (scale > 1) { settle(1, 0, 0); return true }
    if (!target) return false
    const block = line.find(element => !/^(inline|contents)/.test(styleOf(element).display)) ?? target, box = block.getBoundingClientRect()
    const from = inSurface(view, { x: box.left, y: box.top }), to = inSurface(view, { x: box.right, y: box.bottom }), at = inSurface(view, { x: touch.clientX, y: touch.clientY })
    const width = root.clientWidth, fits = width / (to.x - from.x + 2 * COLUMN_MARGIN), column = fits >= 1.2, next = column ? Math.min(fits, 3) : 2
    settle(next, width / 2 - (column ? (from.x + to.x) / 2 : at.x) * next, root.clientHeight / 2 - at.y * next)
    return true
  }

  const endPinch = () => { pinch = null; delete root.dataset.pageZoomHeld; if (scale < 1.02) show(1, 0, 0) }
  const startPinch = (event: TouchEvent) => {
    const two = pair(event.touches), at = inSurface(event.view as Window, two.client)
    pinch = { heard: event.view as Window, distance: two.distance, scale, at, page: { x: (at.x - x) / scale, y: (at.y - y) / scale }, screen: two.screen }
    finger = null; tapped = null; claim(); root.dataset.pageZoomHeld = ""
  }
  /** The browser tells a gesture to the document of its first finger. A second finger in another document gets no touchstart there: it first
   * shows in a move, and may be outside the page, on the address bar for one. */
  const joined = (event: TouchEvent) => {
    const view = event.view as Window
    return view !== owner && event.touches.length === 2 && owner.matchMedia(phoneMediaQuery).matches && Array.from(event.touches).every(touch => {
      const at = inSurface(view, { x: touch.clientX, y: touch.clientY })
      return at.x >= 0 && at.y >= 0 && at.x <= root.clientWidth && at.y <= root.clientHeight
    })
  }
  /** A map, a slider or a drawing in the page takes the finger itself. */
  const takesFinger = (element: Element) => element.matches("canvas,input[type=range],[draggable=true]") || styleOf(element).touchAction === "none"
  const start = (event: TouchEvent) => {
    if (!owner.matchMedia(phoneMediaQuery).matches) return
    stop()
    const view = event.view as Window
    // A second finger outside the page, on the address bar for one, makes no pinch of it.
    if (view === owner && Array.from(event.touches).some(touch => !root.contains(touch.target as Node))) finger = null
    else if (event.touches.length === 2) {
      startPinch(event)
      if (event.cancelable) event.preventDefault()
    } else if (event.touches.length === 1) {
      const touch = event.touches[0]!, screen = screenOf(touch), now = event.timeStamp, target = targetOf(event)
      finger = { id: touch.identifier, start: screen, last: screen, time: now, at: now, speed: { x: 0, y: 0 }, target, pages: view !== owner && scale > 1 && lineage(target).some(takesFinger), moved: false, second: tapped !== null && now - tapped.at < TAP_MS && Math.hypot(screen.x - tapped.screen.x, screen.y - tapped.screen.y) < TAP_PX }
    } else finger = null
    listen(true)
  }
  const move = (event: TouchEvent) => {
    if (!pinch && joined(event)) startPinch(event)
    if (pinch && event.touches.length >= 2) {
      const held = event.cancelable
      if (held) event.preventDefault()
      const two = pair(event.touches), next = clamp(pinch.scale * two.distance / pinch.distance, 1, MAX)
      // A page that is already scrolling under these fingers follows them itself.
      const at = held ? { x: pinch.at.x + two.screen.x - pinch.screen.x, y: pinch.at.y + two.screen.y - pinch.screen.y } : pinch.at
      show(next, at.x - pinch.page.x * next, at.y - pinch.page.y * next)
      return
    }
    const touch = finger && Array.from(event.touches).find(entry => entry.identifier === finger!.id)
    if (!finger || !touch) return
    const screen = screenOf(touch), dx = screen.x - finger.last.x, dy = screen.y - finger.last.y, ms = Math.max(1, event.timeStamp - finger.time)
    const ours = scale > 1 && event.cancelable && !finger.pages
    // From the very first move on: after one that nobody refused the browser scrolls the page itself, which knows no sideways, and no later move can be refused.
    if (ours) event.preventDefault()
    if (!finger.moved && Math.hypot(screen.x - finger.start.x, screen.y - finger.start.y) < SLOP) return
    finger.moved = true
    if (!ours) { finger = null; return }
    event.stopPropagation(); claim()
    finger.speed = { x: finger.speed.x * .6 + dx / ms * .4, y: finger.speed.y * .6 + dy / ms * .4 }; finger.last = screen; finger.time = event.timeStamp
    pan(dx, dy, finger.target)
  }
  const end = (event: TouchEvent) => {
    const held = finger, now = event.timeStamp, touch = event.changedTouches[0]
    if (pinch && event.touches.length < 2) endPinch()
    if (event.touches.length > 0) return
    finger = null; tapped = null
    if (event.type === "touchend" && held && touch) {
      if (held.moved) { if (scale > 1 && now - held.time < 100 && Math.hypot(held.speed.x, held.speed.y) > .1) fling(held.speed, held.target) }
      else if (now - held.at < TAP_MS) {
        if (!held.second) tapped = { at: now, screen: held.start }
        else if (doubleTap(event.view as Window, touch, held.target) && event.cancelable) event.preventDefault()
      }
    }
    listen()
    // The pointer events of this gesture come before its touchend, so the next press is the page's again.
    claimed = false; press = null
  }
  const pointer = (event: PointerEvent) => {
    if (event.pointerType !== "touch") return
    if (event.type === "pointerdown") {
      // A new gesture. The one before ends unheard when its last finger was in another document than its first.
      if (event.isPrimary) { press = { id: event.pointerId, target: targetOf(event) }; claimed = false }
      if (!claimed) return
    }
    if (claimed) { event.stopImmediatePropagation(); if (event.type !== "pointermove") event.preventDefault() }
  }

  let blocking = false
  /** Scrolling waits for a listener that may refuse it, so there is one only while it can be needed: fingers down, or a zoomed page. */
  const listen = (touching = false) => {
    const next = touching || scale > 1
    if (next === blocking) return
    blocking = next
    for (const place of places.keys()) wire(place)
  }
  const wire = (place: Window | HTMLElement) => {
    places.get(place)?.()
    const options = { capture: true, passive: !blocking }
    const heard = [["touchstart", start, options], ["touchmove", move, options], ["touchend", end, { capture: true, passive: false }], ["touchcancel", end, options], ["pointerdown", pointer, options], ["pointermove", pointer, options], ["pointerup", pointer, options]] as [string, EventListener, AddEventListenerOptions][]
    for (const [type, listener, how] of heard) place.addEventListener(type, listener, how)
    places.set(place, () => { for (const [type, listener] of heard) place.removeEventListener(type, listener, true) })
  }
  /** Reads touches in the surface and in every document mirrored in it. Called again when a press or a new page may have brought one. */
  const attach = () => {
    const seen = new Set<Window | HTMLElement>([root])
    const add = (within: ParentNode) => {
      for (const inner of within.querySelectorAll("iframe")) try { const win = inner.contentWindow; if (win?.document) { seen.add(win); add(win.document) } } catch { /* a frame of another origin keeps its touches */ }
    }
    add(root)
    for (const place of seen) if (!places.has(place)) wire(place)
    for (const [place, release] of places) if (!seen.has(place)) { release(); places.delete(place) }
    // The page was replaced under the fingers: nothing hears them lift.
    if (pinch && pinch.heard !== owner && !seen.has(pinch.heard)) { endPinch(); listen() }
  }
  const reset = () => { stop(); pinch = null; delete root.dataset.pageZoomHeld; finger = null; if (scale !== 1) { show(1, 0, 0); listen() } }
  const sized = new ResizeObserver(() => { if (scale > 1) show(scale, x, y) }); sized.observe(root)
  return { attach, reset, dispose() { reset(); if (frame) owner.cancelAnimationFrame(frame); paint(); sized.disconnect(); layers.disconnect(); for (const release of places.values()) release(); places.clear() } }
}
