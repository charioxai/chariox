// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// viewer wheel scrolling presents every frame. A precise wheel step (a
// trackpad or CDP pixel delta) scrolls natively in one jump; spaced steps (one
// per 50 ms) would then present one change per step. Here a step eases over
// the frames until the next is due, the way a browser animates a wheel tick;
// steps at frame rate or faster stay immediate. A mouse wheel's notches ease
// over about the browser's own tick animation (~160 ms) but continuously:
// a reversal or a sub-pixel tail does not stall the content for frames (the
// browser's per-tick curve presented ~55 of 60 frames at DPR1). The scroller is
// the one native chaining picks; zoom, page/line steps and snap or contained
// scrollers keep the native wheel. Positions end exactly where the native steps would.
// A wheel nothing here can scroll (a map or canvas page whose document does not scroll) belongs to
// the page's own handlers on the kernel's Tab: `take` reports it as 'page' so the caller forwards it.
const MAX_EASE_MS = 40
const NOTCH_DURATION_MS = 160
// A notch: 120 per tick (X11, Chrome), 100 (Windows) or another line-sized step; the kernel's input classifies alike.
const notch = (delta: number): boolean => delta !== 0 && (delta % 120 === 0 || Math.abs(delta) >= 50)

type Axis = 'x' | 'y'
// `at`: where the scroller stood after the glide's last write, as Chrome rounded it.
type Glide = { el: Element; at: [number, number]; x: number; y: number; rx: number; ry: number; tau: number; last: number; end?: number; start?: number; grown: number; shrunk: number }

const isVisibleOverflow = (v: string): boolean => !v || v === 'visible'
// CSS Overflow 3 / Containment 2: <body> overflow propagates to the viewport only when both
// <html> overflow axes are `visible`, <body> generates a box, and neither applies containment.
export const bodyPropagatesToViewport = (doc: Document): boolean => {
  const htmlEl = doc.documentElement, bodyEl = doc.body, win = doc.defaultView
  if (!htmlEl || !bodyEl || !win) return false
  const html = win.getComputedStyle(htmlEl), body = win.getComputedStyle(bodyEl)
  return isVisibleOverflow(html.overflowX)
    && isVisibleOverflow(html.overflowY)
    && body.display !== 'contents'
    && body.display !== 'none'
    && !stopsBodyPropagation(html)
    && !stopsBodyPropagation(body)
}
// CSS Overflow 3 / Containment 2: <body> scrolls on its own (separate from the viewport) when it
// is not `scrollingElement`, its overflow does not propagate to the viewport, and it is a visible
// scroll container.
export const isIndependentBodyScroller = (el: Element): boolean => {
  const doc = el.ownerDocument
  if (!doc || el !== doc.body || el === doc.scrollingElement) return false
  const win = doc.defaultView
  if (!win) return false
  const body = win.getComputedStyle(el)
  if (hiddenVisibility(body) || body.display === 'none' || body.display === 'contents') return false
  if (!scrollable(body.overflowX) && !scrollable(body.overflowY)) return false
  return !bodyPropagatesToViewport(doc)
}
const root = (el: Element): boolean =>
  el === el.ownerDocument.scrollingElement
  || el === el.ownerDocument.documentElement
  || (el === el.ownerDocument.body && !isIndependentBodyScroller(el))
const view = (el: Element): Window => el.ownerDocument.defaultView!
const position = (el: Element): [number, number] => root(el) ? [view(el).scrollX, view(el).scrollY] : [el.scrollLeft, el.scrollTop]
const limit = (el: Element): [number, number] => { const s = root(el) ? el.ownerDocument.scrollingElement ?? el : el; return [s.scrollWidth - s.clientWidth, s.scrollHeight - s.clientHeight] }
const scrollable = (overflow: string): boolean => overflow === 'auto' || overflow === 'scroll' || overflow === 'overlay'
const containsDoc = (ancestor: Document, doc: Document): boolean => {
  let cur: Document | null = doc
  for (let i = 0; cur && i < 64; i++) {
    if (cur === ancestor) return true
    const frame = cur.defaultView?.frameElement as Element | null
    cur = frame?.ownerDocument && frame.ownerDocument !== cur ? frame.ownerDocument : null
  }
  return false
}
// Caller already hands non-horizontal-tb writing modes to native scrolling, so inline maps to x and block maps to y.
const snapsAxis = (style: CSSStyleDeclaration, dx: number, dy: number): boolean => {
  const axis = (style.scrollSnapType || 'none').trim().toLowerCase().split(/\s+/)[0]
  if (!axis || axis === 'none') return false
  if (axis === 'x' || axis === 'inline') return dx !== 0
  if (axis === 'y' || axis === 'block') return dy !== 0
  return true
}
const blocksChain = (style: CSSStyleDeclaration, dx: number, dy: number): boolean => {
  const parts = (style.overscrollBehavior || '').trim().toLowerCase().split(/\s+/).filter(Boolean)
  const sx = parts[0] || 'auto', sy = parts[1] || sx
  const lx = (style.overscrollBehaviorX || '').trim().toLowerCase()
  const ly = (style.overscrollBehaviorY || '').trim().toLowerCase()
  const bx = lx && lx !== 'auto' ? lx : sx
  const by = ly && ly !== 'auto' ? ly : sy
  return (dx !== 0 && bx !== 'auto') || (dy !== 0 && by !== 'auto')
}
const scrollContainer = (overflow: string): boolean => scrollable(overflow) || overflow === 'hidden'
const matchesPseudo = (el: Element, selector: string): boolean => {
  try { return el.matches(selector) } catch { return false }
}
const isTopLayer = (el: Element): boolean => matchesPseudo(el, ':modal') || matchesPseudo(el, ':popover-open') || matchesPseudo(el, ':fullscreen') || el.hasAttribute('chariox-fullscreen')
const TEXT_INPUT_TYPES = new Set(['text', 'search', 'url', 'email', 'tel', 'password', 'number'])
const textInput = (el: Element): boolean => el.localName === 'input' && (el.namespaceURI === null || el.namespaceURI === 'http://www.w3.org/1999/xhtml') && TEXT_INPUT_TYPES.has(((el as HTMLInputElement).type || 'text').toLowerCase())
const hiddenVisibility = (style: CSSStyleDeclaration): boolean => style.visibility === 'hidden' || style.visibility === 'collapse'
const flatParent = (el: Element): Element | null => el.assignedSlot ?? el.parentElement ?? ((el.getRootNode() as ShadowRoot).host ?? null)
const parentOf = flatParent
const establishesFixedBlock = (style: CSSStyleDeclaration): boolean =>
  Boolean(style.transform && style.transform !== 'none')
  || Boolean(style.translate && style.translate !== 'none')
  || Boolean(style.rotate && style.rotate !== 'none')
  || Boolean(style.scale && style.scale !== 'none')
  || Boolean(style.filter && style.filter !== 'none')
  || Boolean(style.backdropFilter && style.backdropFilter !== 'none')
  || Boolean(style.perspective && style.perspective !== 'none')
  || /\b(?:paint|layout|strict|content)\b/.test(style.contain ?? '')
  || style.contentVisibility === 'auto' || style.contentVisibility === 'hidden'
  || /(?:^|[\s,])(?:transform|translate|rotate|scale|filter|backdrop-filter|perspective|contain)(?=$|[\s,])/.test(style.willChange ?? '')
// Scroll chaining follows CSS containing blocks: fixed/absolute boxes skip non-containing overflow ancestors.
const nextScrollAncestor = (el: Element, style: CSSStyleDeclaration): Element | null => {
  const pos = style.position
  if (pos !== 'fixed' && pos !== 'absolute') return parentOf(el)
  for (let up = parentOf(el); up; up = parentOf(up)) {
    if (root(up)) return null
    const upStyle = view(up).getComputedStyle(up)
    if (upStyle.display === 'contents') continue
    if (establishesFixedBlock(upStyle) || (pos === 'absolute' && Boolean(upStyle.position && upStyle.position !== 'static'))) return up
    if (isTopLayer(up)) return null
  }
  return null
}
const parseZoom = (raw: string | undefined): number => {
  if (!raw || raw === 'normal') return 1
  const v = raw.endsWith('%') ? parseFloat(raw) / 100 : parseFloat(raw)
  return Number.isFinite(v) && v > 0 ? v : 1
}
// Non-root scroll containers advance in their own CSS-zoomed coordinate space (`delta / effectiveZoom`);
// document viewports keep 1x of the WheelEvent's already viewport-scaled delta.
const scrollZoom = (el: Element): number => {
  if (root(el)) return 1
  const native = (el as Element & { currentCSSZoom?: number }).currentCSSZoom
  if (typeof native === 'number' && Number.isFinite(native) && native > 0) return native
  let z = 1
  const win = view(el)
  for (let node: Element | null = el, depth = 0; node && depth < 512; node = node.assignedSlot ?? node.parentElement ?? ((node.getRootNode() as ShadowRoot).host ?? null), depth++) {
    z *= parseZoom(win.getComputedStyle(node).zoom)
  }
  return Number.isFinite(z) && z > 0 ? z : 1
}
// CSS Containment 2 / Overflow 3: containment, size container queries, content-visibility, or a boxless <body>
// stop <body> overflow from propagating to the viewport (container-type: scroll-state does not apply containment).
const stopsBodyPropagation = (style: CSSStyleDeclaration): boolean => {
  const contain = style.contain
  if (contain && contain !== 'none') return true
  const containerType = (style as CSSStyleDeclaration & { containerType?: string }).containerType
  if (containerType && /\b(?:inline-)?size\b/.test(containerType)) return true
  const contentVisibility = (style as CSSStyleDeclaration & { contentVisibility?: string }).contentVisibility
  return contentVisibility === 'auto' || contentVisibility === 'hidden'
}
const focusedNumberInput = (target: Element): boolean => {
  if (target.localName !== 'input') return false
  const input = target as HTMLInputElement
  if ((input.type || '').toLowerCase() !== 'number' || input.disabled || input.readOnly) return false
  let cur: Element | null = input
  for (let depth = 0; cur && depth < 64; depth++) {
    const root = cur.getRootNode?.() as (Document | ShadowRoot) | undefined
    if (!root || root.activeElement !== cur) return false
    if (root.nodeType === 11) { cur = (root as ShadowRoot).host; continue }
    let frame: Element | null = null
    try { frame = (root as Document).defaultView?.frameElement ?? null } catch { frame = null }
    if (frame) { cur = frame; continue }
    return true
  }
  return false
}

const hiddenOverflow = (overflow: string): boolean => overflow === 'hidden' || overflow === 'clip'

export class Mirror2Wheel {
  private glides = new Map<Element, Glide>()
  private steps = new WeakMap<Element, number>() // the previous step's time per scroller
  private movedEl: Element | null = null
  private frame = 0
  private readonly onTick: FrameRequestCallback = () => this.tick()
  // `anchored`: Chrome itself keeps the place of this document's own scroller when its content changes (scroll anchoring).
  // `onWrite`: notifies the renderer synchronously whenever a wheel glide moves a scroller, closing the gap before the async scroll event.
  constructor(private request: (fn: FrameRequestCallback) => number, private cancelFrame: (handle: number) => void, private anchored: (doc: Document) => boolean = () => false, private onWrite?: (el: Element) => void) {}
  lastMoved(): Element | null { return this.movedEl }
  private write(glide: Glide, notify = true): void {
    const { el } = glide, [px, py] = position(el), options = { left: glide.x, top: glide.y, behavior: 'instant' as ScrollBehavior }
    if (root(el)) view(el).scrollTo(options); else el.scrollTo(options)
    glide.at = position(el)
    const moved = glide.at[0] !== px || glide.at[1] !== py
    if (notify && moved) {
      this.movedEl = el
      this.onWrite?.(el)
    }
  }
  // False when a native keyboard, scrollbar or layout move owns the position now. A page Chrome held in place under the glide
  // goes on from there with its remaining travel.
  private follows(glide: Glide): boolean {
    const [x, y] = position(glide.el)
    if (!root(glide.el) || !this.anchored(glide.el.ownerDocument)) return Math.abs(x - glide.x) < 1 && Math.abs(y - glide.y) < 1
    if (x !== glide.at[0] || y !== glide.at[1]) this.displace(glide, x - glide.at[0], y - glide.at[1])
    return true
  }
  private displace(glide: Glide, dx: number, dy: number): void {
    if (dy > 0) glide.grown += dy; else glide.shrunk -= dy
    const [mx, my] = limit(glide.el)
    glide.x = Math.min(mx, Math.max(0, glide.x + dx))
    glide.y = Math.min(my, Math.max(0, glide.y + dy))
    glide.rx = Math.min(mx, Math.max(0, glide.x + glide.rx)) - glide.x
    glide.ry = Math.min(my, Math.max(0, glide.y + glide.ry)) - glide.y
    glide.at = position(glide.el)
  }
  // Chrome keeps the place in whole pixels, so something above that grows and shrinks again can leave one over: the glide ends without it.
  private dropRemainder(glide: Glide): void {
    const over = glide.grown - glide.shrunk
    if (glide.grown && glide.shrunk && Math.abs(over) <= 1) glide.y = Math.min(limit(glide.el)[1], Math.max(0, glide.y - over))
  }
  // 'scrolled': taken here (the caller prevents its default); 'native': the viewer's own wheel default
  // applies; 'page': nothing scrolls, so only the kernel's page can react (the caller forwards it).
  take(event: WheelEvent, target: Element | null, now = performance.now(), topDoc?: Document): 'scrolled' | 'native' | 'page' {
    this.movedEl = null
    if (!target || event.ctrlKey) return 'native'
    const rawDx = event.deltaX, rawDy = event.deltaY
    if (!rawDx && !rawDy) return 'native'
    // A focused, editable <input type="number"> consumes vertical wheel events to step its value instead of scrolling the page.
    if (rawDy !== 0 && !event.shiftKey && focusedNumberInput(target)) { this.cancel(); return 'page' }
    if (event.deltaMode !== 0 || event.shiftKey && !rawDx) {
      const effDx = event.shiftKey && !rawDx ? rawDy : rawDx
      const effDy = event.shiftKey && !rawDx ? 0 : rawDy
      if (this.scroller(target, effDx, effDy, topDoc) === 'page') return 'page'
      this.settle()
      return 'native'
    }
    const picked = this.scroller(target, rawDx, rawDy, topDoc)
    if (picked === 'native') { this.settle(); return 'native' }
    if (picked === 'page') return 'page'
    const { el } = picked
    const zoom = scrollZoom(el)
    const dx = picked.dx / zoom, dy = picked.dy / zoom
    let glide = this.glides.get(el)
    if (glide && !this.follows(glide)) { this.glides.delete(el); glide = undefined }
    const fresh = !glide
    if (!glide) { const [x, y] = position(el); glide = { el, at: [x, y], x, y, rx: 0, ry: 0, tau: 0, last: now - 16, grown: 0, shrunk: 0 }; this.glides.set(el, glide) }
    // Spacing distinguishes a notch from a large frame-rate trackpad delta (classify raw delta before CSS zoom scaling).
    const interval = now - (this.steps.get(el) ?? -Infinity)
    const isNotch = interval > 32 && (notch(rawDx) || notch(rawDy))
    const tau = interval <= 32 ? 0 : Math.min(MAX_EASE_MS, interval - 16)
    this.steps.set(el, now)
    const [mx, my] = limit(el)
    if (!tau && (glide.rx || glide.ry)) {
      // Follow same-direction precise input immediately; on reversal, cancel the opposing tail first
      // so the viewport never jumps past the target and bounces back along the old glide curve.
      const applyAxis = (d: number, r: number): [number, number] => {
        if (!d || !r || Math.sign(d) === Math.sign(r)) return [d, r]
        const net = r + d
        return Math.sign(net) === Math.sign(r) ? [0, net] : [net, 0]
      }
      const [ix, rx] = applyAxis(dx, glide.rx), [iy, ry] = applyAxis(dy, glide.ry)
      glide.x = Math.min(mx, Math.max(0, glide.x + ix)); glide.y = Math.min(my, Math.max(0, glide.y + iy))
      if (ix || iy) this.write(glide)
      const [x, y] = position(el); glide.x = x; glide.y = y
      glide.rx = Math.min(mx, Math.max(0, x + rx)) - x; glide.ry = Math.min(my, Math.max(0, y + ry)) - y
      if (glide.rx || glide.ry) this.frame ||= this.request(this.onTick)
      else this.glides.delete(el)
    } else {
      glide.tau = tau
      glide.end = isNotch ? now + NOTCH_DURATION_MS : undefined
      // An ordinary viewport starts at rest. A retargeted glide already has velocity.
      glide.start = fresh && isNotch && (el === topDoc?.scrollingElement || (el === topDoc?.body && isIndependentBodyScroller(el))) ? glide.last : undefined
      glide.rx = Math.min(mx, Math.max(0, glide.x + glide.rx + dx)) - glide.x
      glide.ry = Math.min(my, Math.max(0, glide.y + glide.ry + dy)) - glide.y
      if (!glide.tau) this.step(glide, now)
      else {
        // Apply the first easing slice immediately on a fresh wheel tick so the current
        // compositor frame paints scrolled pixels instead of waiting a full rAF cycle.
        if (fresh) this.step(glide, now)
        if (glide.rx || glide.ry) this.frame ||= this.request(this.onTick)
      }
    }
    return 'scrolled'
  }
  // Preserve only the top document's remaining wheel intent across its reset.
  rootTarget(doc: Document): [number, number] | null {
    for (const glide of this.glides.values()) if (glide.el.ownerDocument === doc && root(glide.el)) return [glide.x + glide.rx, glide.y + glide.ry]
    return null
  }
  // Remaining wheel target for a specific non-root scroll container (including an independent <body> scroller).
  targetOf(el: Element): [number, number] | null {
    const glide = this.glides.get(el)
    return glide ? [glide.x + glide.rx, glide.y + glide.ry] : null
  }
  // True while a wheel glide for `target` (document or overflow element) still has remaining travel.
  active(target: Node): boolean {
    for (const glide of this.glides.values()) {
      if (!glide.el.isConnected) continue
      const owner: Node = root(glide.el) ? glide.el.ownerDocument : glide.el
      if (owner === target) return true
    }
    return false
  }
  /** True while any wheel glide still has remaining travel. */
  hasActive(): boolean {
    for (const glide of this.glides.values()) if (glide.el.isConnected) return true
    return false
  }
  // Ends every glide at its target and names the scrollers it moved: a wheel step the kernel's page takes must find them where
  // the steps before it would have left them.
  settle(): Element[] {
    const moved: Element[] = []
    for (const glide of this.glides.values()) {
      const { el } = glide
      if (!el.isConnected) continue
      if (!this.follows(glide)) continue // moved by something else: not ours to finish
      glide.x += glide.rx; glide.y += glide.ry
      this.dropRemainder(glide)
      this.write(glide, false)
      moved.push(el)
    }
    this.glides.clear()
    return moved
  }
  // A position the kernel set (or a reset) ends that scroller's glide.
  cancel(el?: Element): void { if (el) this.glides.delete(el); else this.glides.clear() }
  // Shift active root glides along with a scroll-anchor adjustment without cancelling or altering remaining travel.
  shift(doc: Document, dx: number, dy: number): void {
    if (!dx && !dy) return
    for (const glide of this.glides.values()) {
      if (glide.el.ownerDocument !== doc || !root(glide.el)) continue
      this.displace(glide, dx, dy)
    }
  }
  // Stops active glides in place without jumping to their unelapsed target; returns the stopped scrollers.
  stop(): Element[] { const els = [...this.glides.keys()]; this.glides.clear(); if (this.frame) { this.cancelFrame(this.frame); this.frame = 0 } return els }
  close(): void { this.glides.clear(); if (this.frame) this.cancelFrame(this.frame); this.frame = 0 }
  private tick(now = performance.now()): void {
    this.frame = 0
    for (const glide of this.glides.values()) this.step(glide, now)
    if (this.glides.size) this.frame = this.request(this.onTick)
  }
  private step(glide: Glide, now: number): void {
    const { el } = glide
    if (!el.isConnected) { this.glides.delete(el); return }
    if (!this.follows(glide)) { this.glides.delete(el); return }
    // Retarget the remaining distance, keeping it available to settle() if the next
    // step belongs to the page. A quadratic ease-out finishes at a fixed deadline
    // instead of extending the tail until exponential decay reaches half a pixel.
    const dt = Math.max(0, now - glide.last)
    let k: number
    if (glide.end !== undefined) {
      // The untravelled fraction of a smoothstep is r²(3 − 2r), with r the
      // fraction of time remaining. Apply its ratio to the outstanding distance.
      const left = glide.end - glide.last
      const next = Math.max(0, left - dt)
      const duration = glide.start === undefined ? 0 : glide.end - glide.start
      const ramp = duration ? (3 * duration - 2 * next) / (3 * duration - 2 * left) : 1
      k = 1 - (next / left) ** 2 * ramp
    } else k = glide.tau ? 1 - Math.exp(-dt / glide.tau) : 1
    glide.last = now
    const mx = Math.abs(glide.rx * (1 - k)) < 0.5 ? glide.rx : glide.rx * k, my = Math.abs(glide.ry * (1 - k)) < 0.5 ? glide.ry : glide.ry * k
    glide.x += mx; glide.y += my; glide.rx -= mx; glide.ry -= my
    if (!glide.rx && !glide.ry) this.dropRemainder(glide)
    this.write(glide)
    // Something else moved it (a boundary, layout, the page): continue from where it is.
    const [x, y] = glide.at
    if (Math.abs(x - glide.x) >= 1) { glide.x = x; glide.rx = 0 }
    if (Math.abs(y - glide.y) >= 1) { glide.y = y; glide.ry = 0 }
    if (!glide.rx && !glide.ry) this.glides.delete(el)
  }
  // Native chaining: the innermost scroll container that can still move this way; the document's viewport,
  // then ancestor mirror documents up to `topDoc` (never leaving the mirror into the host shell).
  private scroller(startTarget: Element, dx: number, dy: number, topDoc?: Document): { el: Element; dx: number; dy: number } | 'native' | 'page' {
    const can = (el: Element, axis: Axis, d: number): boolean => {
      const glide = this.glides.get(el), [px, py] = position(el), [mx, my] = limit(el)
      const at = axis === 'x' ? (glide ? glide.x + glide.rx : px) : (glide ? glide.y + glide.ry : py), max = axis === 'x' ? mx : my
      return d > 0 ? at < max - 0.5 : d < 0 ? at > 0.5 : false
    }
    // CSSOM scrollHeight/clientHeight round independently to integers, so a <=1px remaining range
    // may correspond to zero native scroll room (or a fractional DPR2 top offset). Let native wheel
    // decide whether to scroll 1px or chain straight to the outer scroller.
    const subpixelEdge = (el: Element, axis: Axis, d: number): boolean => {
      if (this.glides.has(el)) return false
      const [px, py] = position(el), [mx, my] = limit(el)
      const at = axis === 'x' ? px : py, max = axis === 'x' ? mx : my
      return d > 0 ? max > 0 && at < max && max - at <= 1 : d < 0 ? at > 0 && at <= 1 : false
    }
    const chainable = Boolean(topDoc && containsDoc(topDoc, startTarget.ownerDocument))
    let boundaryScroller: { el: Element; dx: number; dy: number } | null = null
    for (let target: Element | null = startTarget, depth = 0; target && depth < 64; depth++) {
      for (let el: Element | null = target; el;) {
        if (root(el)) { el = flatParent(el); continue }
        const style = view(el).getComputedStyle(el)
        // Blink ignores non-root scroll containers hidden from hit-testing (`visibility: hidden|collapse`),
        // even when a visible descendant receives the pointer event.
        if (hiddenVisibility(style)) { el = nextScrollAncestor(el, style); continue }
        // Single-line text inputs scroll horizontally in Chromium despite UA `overflow: clip`.
        if (textInput(el) && el.scrollWidth > el.clientWidth) {
          if (style.direction === 'rtl' || style.writingMode !== 'horizontal-tb' || dx !== 0 && can(el, 'x', dx)) { this.cancel(el); return 'native' }
          el = nextScrollAncestor(el, style); continue
        }
        const sx = scrollable(style.overflowX) && el.scrollWidth > el.clientWidth, sy = scrollable(style.overflowY) && el.scrollHeight > el.clientHeight
        // Non-overflowing CSS scroll containers (auto, scroll, overlay, hidden) still enforce overscroll-behavior on the wheel's axis.
        if (!sx && !sy && (scrollContainer(style.overflowX) || scrollContainer(style.overflowY)) && blocksChain(style, dx, dy)) return 'native'
        if (sx || sy) {
          const elDoc = el.ownerDocument
          const independentBody = el === elDoc.body && isIndependentBodyScroller(el)
          if (independentBody) {
            const htmlTop = elDoc.scrollingElement
            const htmlStyle = elDoc.documentElement ? view(el).getComputedStyle(elDoc.documentElement) : null
            const [hmx, hmy] = htmlTop ? limit(htmlTop) : [0, 0]
            const htmlCanX = Boolean(htmlStyle && !hiddenOverflow(htmlStyle.overflowX) && hmx > 0.5)
            const htmlCanY = Boolean(htmlStyle && !hiddenOverflow(htmlStyle.overflowY) && hmy > 0.5)
            // When <html> itself can also scroll (e.g. CSS Containment 2 with visible overflowing html),
            // leave the dual-scroller chaining to native wheel; otherwise follow <body> directly.
            if (dx !== 0 && htmlCanX || dy !== 0 && htmlCanY) { this.cancel(el); return 'native' }
          }
          // Native scrolling owns signed or reversed ranges (RTL, vertical writing, reversed flex).
          if (style.direction === 'rtl' || style.writingMode !== 'horizontal-tb' || style.flexDirection.endsWith('reverse')) { this.cancel(el); return 'native' }
          // Native scrolling owns flex-wrap: wrap-reverse signed negative scroll ranges too.
          if ((style.display === 'flex' || style.display === 'inline-flex') && style.flexWrap === 'wrap-reverse') { this.cancel(el); return 'native' }
          if (snapsAxis(style, dx, dy) || blocksChain(style, dx, dy)) return 'native'
          if (sx && subpixelEdge(el, 'x', dx) || sy && subpixelEdge(el, 'y', dy)) return 'native'
          if (sx && can(el, 'x', dx) || sy && can(el, 'y', dy)) {
            if (independentBody) {
              return (style.scrollSnapType || 'none').trim().toLowerCase() !== 'none' ? 'native' : { el, dx: sx ? dx : 0, dy: sy ? dy : 0 }
            }
            return dx && !sx || dy && !sy || (style.scrollSnapType || 'none').trim().toLowerCase() !== 'none' ? 'native' : { el, dx, dy }
          }
          const [emx, emy] = limit(el)
          if ((!boundaryScroller || !this.glides.has(boundaryScroller.el) && this.glides.has(el)) && (dx !== 0 && sx && emx > 0.5 || dy !== 0 && sy && emy > 0.5)) {
            boundaryScroller = { el, dx: sx && emx > 0.5 ? dx : 0, dy: sy && emy > 0.5 ? dy : 0 }
          }
        }
        // Top-layer elements (:modal, :popover-open) use the viewport as their containing block, skipping DOM ancestors.
        if (isTopLayer(el)) break
        // Chaining follows containing blocks: a fixed or absolute box skips overflow ancestors that do not contain it.
        el = nextScrollAncestor(el, style)
      }
      const doc = target.ownerDocument, top = doc.scrollingElement
      const nextHost = (): Element | null => {
        if (!chainable || !topDoc || doc === topDoc) return null
        const frame = doc.defaultView?.frameElement as Element | null
        return frame && frame.ownerDocument !== doc ? flatParent(frame) : null
      }
      if (!top) {
        const parent = nextHost()
        if (parent) { target = parent; continue }
        return 'native'
      }
      // A child iframe with scrolling="no" / "noscroll" / "off" cannot be user-scrolled: the wheel chains to its parent document.
      const frameScrolling = doc.defaultView?.frameElement?.getAttribute?.('scrolling')?.trim() ?? ''
      if (/^(?:no|noscroll|off)$/i.test(frameScrolling)) {
        const parent = nextHost()
        if (parent) { target = parent; continue }
        return 'native'
      }
      const html = view(top).getComputedStyle(doc.documentElement), body = doc.body ? view(top).getComputedStyle(doc.body) : null
      // CSS Writing Modes §8: direction and writing-mode on <body> also propagate to the viewport's scroll origin.
      if (html.direction === 'rtl' || html.writingMode !== 'horizontal-tb' || body?.direction === 'rtl' || Boolean(body?.writingMode && body.writingMode !== 'horizontal-tb')) { this.cancel(top); return 'native' }
      // CSS Overflow 3: <body> overflow propagates to the viewport only when both html overflow axes are `visible`.
      const propagate = bodyPropagatesToViewport(doc)
      const overflow = (axis: 'overflowX' | 'overflowY'): string => propagate ? body![axis] : html[axis]
      if (html.scrollSnapType !== 'none') return 'native'
      const hiddenX = hiddenOverflow(overflow('overflowX'))
      const hiddenY = hiddenOverflow(overflow('overflowY'))
      const canX = !hiddenX && can(top, 'x', dx)
      const canY = !hiddenY && can(top, 'y', dy)
      if (canX || canY) return { el: top, dx: hiddenX ? 0 : dx, dy: hiddenY ? 0 : dy }
      if (!blocksChain(html, dx, dy) && !(body && blocksChain(body, dx, dy))) {
        const parent = nextHost()
        if (parent) { target = parent; continue }
      }
      // A document that can scroll on the requested axis hit its boundary (top/bottom/edge): keep an
      // active glide easing smoothly to the edge, or stay local ('native') once settled, instead of
      // flooding the kernel with non-coalescable wheel barriers. Only an unscrollable document forwards to 'page'.
      const [mx, my] = limit(top)
      if (dx !== 0 && !hiddenX && mx > 0.5 || dy !== 0 && !hiddenY && my > 0.5) return this.glides.has(top) ? { el: top, dx: hiddenX ? 0 : dx, dy: hiddenY ? 0 : dy } : 'native'
      if (boundaryScroller) return this.glides.has(boundaryScroller.el) ? boundaryScroller : 'native'
      return 'page'
    }
    return 'page'
  }
}
