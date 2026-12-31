// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { hiddenViewportScrollbars } from "../kernel/browser-mirror2-scrollbar.js"
// The mirrored page takes no room for scrollbars (the kernel's Chrome uses overlay scrollbars, so a page sized to 100vw fits).
// Its scroll position is shown by one thumb per axis, drawn here over the page area like a Mac's overlay bar: it appears while the
// page scrolls or the pointer is over it, and fades after FADE_MS.
export const SCROLL_THUMB_FADE_MS = 750
const MIN_THUMB = 28, EDGE = 2, REACH = 100_000

export type ScrollMetrics = { position: number; viewport: number; content: number; negative?: boolean; track?: number }
type Measured = ScrollMetrics & { readonly el: Element }
/** The thumb's offset and length along its track, or null when the axis has nothing to scroll. */
export function scrollThumbGeometry({ position, viewport, content, negative = false, track: span }: ScrollMetrics): { offset: number; length: number } | null {
  if (!(viewport > 0) || content <= viewport + 1) return null
  // The thumb runs along the placed pane box (the page may be drawn scaled), not the page's own viewport.
  const rail = span !== undefined && Number.isFinite(span) && span > 0 ? span : viewport
  const track = Math.max(0, rail - 2 * EDGE), length = Math.min(track, Math.max(MIN_THUMB, track * viewport / content))
  const reach = content - viewport, min = negative ? -reach : 0, share = Math.min(1, Math.max(0, (position - min) / reach))
  return { offset: EDGE + share * (track - length), length }
}

function stopsBodyPropagation(style: CSSStyleDeclaration): boolean {
  const contain = style.contain
  if (contain && contain !== "none") return true
  const containerType = (style as CSSStyleDeclaration & { containerType?: string }).containerType
  if (containerType && /\b(?:inline-)?size\b/.test(containerType)) return true
  const contentVisibility = (style as CSSStyleDeclaration & { contentVisibility?: string }).contentVisibility
  return contentVisibility === "auto" || contentVisibility === "hidden"
}

const isVisible = (v: string): boolean => !v || v === "visible"
// CSS Overflow 3 / Containment 2: <body> overflow reaches the viewport only when both html axes are `visible`, the body has a box,
// and neither element is contained, a size query container, or content-visibility skipped.
const bodyPropagates = (htmlStyle: CSSStyleDeclaration, bodyStyle: CSSStyleDeclaration): boolean =>
  isVisible(htmlStyle.overflowX) && isVisible(htmlStyle.overflowY) && bodyStyle.display !== "contents" && bodyStyle.display !== "none" && !stopsBodyPropagation(htmlStyle) && !stopsBodyPropagation(bodyStyle)
function axisScrolls(htmlOverflow: string, bodyOverflow: string | null): boolean {
  const overflow = !isVisible(htmlOverflow) || bodyOverflow === null ? htmlOverflow : bodyOverflow
  return overflow !== "hidden" && overflow !== "clip"
}

// Whether the viewport's overflow allows scrolling on `axis` (independent of scrollbar visibility).
function viewportAllowsScroll(doc: Document, axis: "x" | "y"): boolean {
  const view = doc.defaultView, html = doc.documentElement, body = doc.body
  if (!view || !html) return false
  const htmlStyle = view.getComputedStyle(html)
  const htmlOverflow = axis === "x" ? htmlStyle.overflowX : htmlStyle.overflowY
  // CSS Overflow 3: <body> overflow propagates to the viewport only when both html overflow axes are `visible`.
  const bodyStyle = body ? view.getComputedStyle(body) : null
  if (!bodyStyle || !bodyPropagates(htmlStyle, bodyStyle)) return htmlOverflow !== "hidden" && htmlOverflow !== "clip"
  const bodyOverflow = axis === "x" ? bodyStyle.overflowX : bodyStyle.overflowY
  return bodyOverflow !== "hidden" && bodyOverflow !== "clip"
}

// A document whose viewport overflow is hidden/clipped or whose scrollbar is hidden by CSS has no bar in Chrome.
function viewportScrolls(doc: Document, axis: "x" | "y"): boolean {
  const view = doc.defaultView, html = doc.documentElement
  if (!view || !html) return false
  if (hiddenViewportScrollbars(doc)[axis]) return false
  if (!doc.head?.querySelector("style[data-chariox-native-scrollbar]")) {
    const rootStyle = view.getComputedStyle(html)
    if ((rootStyle.scrollbarWidth || rootStyle.getPropertyValue?.("scrollbar-width")) === "none") return false
  }
  return viewportAllowsScroll(doc, axis)
}

// RTL and vertical-rl viewports scroll across [-reach, 0] (0 at the start edge, -reach at the end).
function negativeRange(style: CSSStyleDeclaration, axis: "x" | "y"): boolean {
  const rtl = style.direction === "rtl", mode = style.writingMode || "horizontal-tb"
  if (axis === "x") return mode === "vertical-rl" || mode === "sideways-rl" || mode === "horizontal-tb" && rtl
  return mode === "sideways-lr" ? !rtl : (mode === "vertical-rl" || mode === "vertical-lr" || mode === "sideways-rl") && rtl
}

const isScrollableOverflow = (overflow: string): boolean => overflow === "auto" || overflow === "scroll" || overflow === "overlay"
const hasOverflow = (m: ScrollMetrics): boolean => m.viewport > 0 && m.content > m.viewport + 1
// A body that scrolls on its own (overflow did not propagate to the viewport) carries the page's bar.
function bodyScroller(doc: Document, axis: "x" | "y"): Element | null {
  const view = doc.defaultView, html = doc.documentElement, body = doc.body
  if (!view || !html || !body || body === doc.scrollingElement) return null
  const htmlStyle = view.getComputedStyle(html), style = view.getComputedStyle(body)
  if (style.display === "none" || style.display === "contents" || bodyPropagates(htmlStyle, style)) return null
  return isScrollableOverflow(axis === "x" ? style.overflowX : style.overflowY) ? body : null
}

function scrollerFor(doc: Document, axis: "x" | "y", requireVisibleBar = true): { el: Element; useWindow: boolean } | null {
  const root = doc.scrollingElement
  const viewportCanScroll = Boolean(root && (requireVisibleBar ? viewportScrolls(doc, axis) : viewportAllowsScroll(doc, axis)))
  if (viewportCanScroll && hasOverflow(metricsOf(root!, axis))) return { el: root!, useWindow: true }
  const body = bodyScroller(doc, axis)
  if (body && (!viewportCanScroll || hasOverflow(metricsOf(body, axis)))) return { el: body, useWindow: false }
  return viewportCanScroll ? { el: root!, useWindow: true } : null
}

const metricsOf = (el: Element, axis: "x" | "y", negative = false): Measured =>
  axis === "x" ? { el, position: el.scrollLeft, viewport: el.clientWidth, content: el.scrollWidth, negative } : { el, position: el.scrollTop, viewport: el.clientHeight, content: el.scrollHeight, negative }

function metrics(doc: Document, axis: "x" | "y"): Measured | null {
  const target = scrollerFor(doc, axis), view = doc.defaultView
  return target && view ? metricsOf(target.el, axis, negativeRange(view.getComputedStyle(target.el), axis)) : null
}

function bothMetrics(doc: Document): { x: Measured | null; y: Measured | null } {
  const root = doc.scrollingElement, view = doc.defaultView, html = doc.documentElement
  if (!root || !view || !html) return { x: null, y: null }
  const htmlStyle = view.getComputedStyle(html)
  const htmlX = htmlStyle.overflowX, htmlY = htmlStyle.overflowY
  const bodyOwn = doc.body ? view.getComputedStyle(doc.body) : null
  const bodyStyle = bodyOwn && bodyPropagates(htmlStyle, bodyOwn) ? bodyOwn : null
  const rootStyle = root === html ? htmlStyle : view.getComputedStyle(root)
  const hidden = hiddenViewportScrollbars(doc)
  const widthNone = !doc.head?.querySelector("style[data-chariox-native-scrollbar]") && (htmlStyle.scrollbarWidth || htmlStyle.getPropertyValue?.("scrollbar-width")) === "none"
  const vx = !hidden.x && !widthNone && axisScrolls(htmlX, bodyStyle ? bodyStyle.overflowX : null) ? metricsOf(root, "x", negativeRange(rootStyle, "x")) : null
  const vy = !hidden.y && !widthNone && axisScrolls(htmlY, bodyStyle ? bodyStyle.overflowY : null) ? metricsOf(root, "y", negativeRange(rootStyle, "y")) : null
  // When <body> propagated its overflow to the viewport it is not an independent scroll container.
  const independentBody = doc.body && doc.body !== root && !bodyStyle && bodyOwn && bodyOwn.display !== "none" && bodyOwn.display !== "contents" ? bodyOwn : null
  const bodyX = (!vx || !hasOverflow(vx)) && independentBody && isScrollableOverflow(independentBody.overflowX)
    ? metricsOf(doc.body!, "x", negativeRange(independentBody, "x"))
    : null
  const bodyY = (!vy || !hasOverflow(vy)) && independentBody && isScrollableOverflow(independentBody.overflowY)
    ? metricsOf(doc.body!, "y", negativeRange(independentBody, "y"))
    : null
  return {
    x: vx && hasOverflow(vx) ? vx : (bodyX && (!vx || hasOverflow(bodyX)) ? bodyX : vx),
    y: vy && hasOverflow(vy) ? vy : (bodyY && (!vy || hasOverflow(bodyY)) ? bodyY : vy),
  }
}

export type MirrorScrollThumbs = {
  /** The page's frame; its document's scroll and size changes move the thumbs. Call again when the frame is replaced. */
  attach(frame: HTMLIFrameElement | undefined): void
  /** The page area's box in the surface, in px. */
  place(box: { left: number; top: number; width: number; height: number }): void
  dispose(): void
}

export function createMirrorScrollThumbs(parent: HTMLElement): MirrorScrollThumbs {
  const doc = parent.ownerDocument
  const layer = doc.createElement("div")
  layer.className = "kernel-browser-scroll-thumbs"
  const thumbs = (["x", "y"] as const).map(axis => { const thumb = doc.createElement("div"); thumb.className = "kernel-browser-scroll-thumb"; thumb.dataset.axis = axis; if (axis === "y") thumb.style.top = "0px"; else thumb.style.left = "0px"; thumb.hidden = true; return thumb })
  const thumbOf = (axis: "x" | "y") => thumbs[axis === "x" ? 0 : 1]!
  layer.append(...thumbs)
  parent.append(layer)
  let frame: HTMLIFrameElement | undefined, boundPage: Document | null | undefined, frameCleanup = () => {}, documentCleanup = () => {}
  const fades: Record<"x" | "y", ReturnType<typeof setTimeout> | undefined> = { x: undefined, y: undefined }
  const lastPos: Record<"x" | "y", number | null> = { x: null, y: null }
  let dragging: "x" | "y" | null = null
  let stopDrag = () => {}
  // Y5: every presented packet attaches the same frame again. Its measure (scroll position and size) forces the page's layout,
  // so it waits for the next animation frame, where layout runs anyway, and packets within one frame share it.
  let measure: number | undefined
  // Moved by the time of a standing animation, one ms per px: written into the style, each picture of a scroll would match every rule of
  // the interface against the thumb again. (The made-up documents of the tests have no animations.)
  const slides = thumbs.map(thumb => {
    const slide = thumb.animate?.({ transform: ["translate3d(0, 0, 0)", thumb.dataset.axis === "x" ? `translate3d(${REACH}px, 0, 0)` : `translate3d(0, ${REACH}px, 0)`] }, { duration: REACH, fill: "both" })
    slide?.pause()
    return slide
  })
  const slide = (axis: "x" | "y", offset: number) => { const at = slides[axis === "x" ? 0 : 1]; if (at && at.currentTime !== offset) at.currentTime = offset }
  let scrollers: { x: Measured | null; y: Measured | null } = { x: null, y: null }
  const later = () => { measure ??= doc.defaultView?.requestAnimationFrame(() => { measure = undefined; update() }) }

  const hold = (axis: "x" | "y") => { const thumb = thumbOf(axis); if (!thumb.hidden && thumb.dataset.shown === undefined) thumb.dataset.shown = "" }
  const release = (axis?: "x" | "y") => {
    if (axis) { const thumb = thumbOf(axis); if (thumb.dataset.shown !== undefined) delete thumb.dataset.shown; return }
    for (const thumb of thumbs) if (thumb.dataset.shown !== undefined) delete thumb.dataset.shown
  }
  const clearFades = () => { clearTimeout(fades.x); clearTimeout(fades.y); fades.x = fades.y = undefined }
  const show = (axis: "x" | "y") => {
    if (thumbOf(axis).hidden) return
    hold(axis); clearTimeout(fades[axis])
    fades[axis] = setTimeout(() => { fades[axis] = undefined; if (dragging !== axis) release(axis) }, SCROLL_THUMB_FADE_MS)
  }
  let lastBox: { left: number; top: number; width: number; height: number } | undefined
  const trackFor = (axis: "x" | "y"): number | undefined => lastBox ? (axis === "x" ? lastBox.width : lastBox.height) : undefined
  /** `known`: only the positions and sizes of the scrollers found before, no styles. */
  const update = (known = false): { movedX: boolean; movedY: boolean } => {
    const page = frame?.contentDocument
    const again = (axis: "x" | "y") => { const at = scrollers[axis]; return at && metricsOf(at.el, axis, at.negative) }
    const measured = scrollers = !page ? { x: null, y: null } : known ? { x: again("x"), y: again("y") } : bothMetrics(page)
    const xGeometry = measured.x ? scrollThumbGeometry({ ...measured.x, track: trackFor("x") }) : null
    const yGeometry = measured.y ? scrollThumbGeometry({ ...measured.y, track: trackFor("y") }) : null
    const thumbX = thumbs[0]!, thumbY = thumbs[1]!
    let movedX = false, movedY = false
    for (const [axis, m, g] of [["x", measured.x, xGeometry], ["y", measured.y, yGeometry]] as const) {
      if (!g || !m) { lastPos[axis] = null; release(axis); continue }
      if (lastPos[axis] !== null && Math.abs(m.position - lastPos[axis]!) >= 0.5) { if (axis === "x") movedX = true; else movedY = true }
      lastPos[axis] = m.position
    }
    if (thumbX.hidden !== !xGeometry) thumbX.hidden = !xGeometry
    if (xGeometry) {
      const width = `${xGeometry.length}px`
      slide("x", xGeometry.offset)
      if (thumbX.style.width !== width) thumbX.style.width = width
    }
    if (thumbY.hidden !== !yGeometry) thumbY.hidden = !yGeometry
    if (yGeometry) {
      const height = `${yGeometry.length}px`
      slide("y", yGeometry.offset)
      if (thumbY.style.height !== height) thumbY.style.height = height
    }
    return { movedX, movedY }
  }
  // Only the page's own scroller (viewport or a scrolling body) shows its thumbs, and only on the axis that moved.
  const scrolled = (event: Event) => {
    const page = frame?.contentDocument
    if (!page || event.target !== page && event.target !== page.documentElement && event.target !== page.body) return
    // While the page goes on scrolling its styles are the ones read at the start; the first scroll after the thumbs have faded reads them again.
    const { movedX, movedY } = update(fades.x !== undefined || fades.y !== undefined)
    if (movedX || movedY) { if (movedX) show("x"); if (movedY) show("y") }
    else { show("x"); show("y") }
  }
  // Row 487: a resized page keeps its thumbs where they were (re-measured, not shown), as Chrome's overlay scrollbars do.
  const resized = () => { update() }

  for (const thumb of thumbs) {
    const axis = thumb.dataset.axis as "x" | "y"
    thumb.addEventListener("pointerenter", () => { hold(axis); clearTimeout(fades[axis]); fades[axis] = undefined })
    thumb.addEventListener("pointerleave", () => { if (dragging !== axis) show(axis) })
    thumb.addEventListener("pointerdown", event => {
      const page = frame?.contentDocument, view = page?.defaultView
      const target = page ? scrollerFor(page, axis) : null
      const track = trackFor(axis), measured = page ? metrics(page, axis) : null, geometry = measured ? scrollThumbGeometry({ ...measured, track }) : null
      if (!target || !view || !measured || !geometry || event.button !== 0) return
      event.preventDefault(); stopDrag()
      try { thumb.setPointerCapture(event.pointerId) } catch { /* synthetic/non-active pointer */ }
      dragging = axis
      const start = axis === "x" ? event.clientX : event.clientY, from = measured.position
      const rail = track !== undefined && Number.isFinite(track) && track > 0 ? track : measured.viewport
      const reach = measured.content - measured.viewport, travel = Math.max(1, rail - 2 * EDGE - geometry.length)
      const min = measured.negative ? -reach : 0, max = measured.negative ? 0 : reach
      const move = (next: PointerEvent) => {
        const to = Math.min(max, Math.max(min, from + ((axis === "x" ? next.clientX : next.clientY) - start) * reach / travel))
        const options: ScrollToOptions = axis === "x" ? { left: to, behavior: "instant" } : { top: to, behavior: "instant" }
        if (target.useWindow) view.scrollTo(options)
        else if (typeof target.el.scrollTo === "function") target.el.scrollTo(options)
        else if (axis === "x") target.el.scrollLeft = to
        else target.el.scrollTop = to
      }
      const cleanup = () => {
        dragging = null
        try { if (thumb.hasPointerCapture?.(event.pointerId)) thumb.releasePointerCapture(event.pointerId) } catch { /* pointer already released */ }
        thumb.removeEventListener("pointermove", move)
        thumb.removeEventListener("pointerup", end)
        thumb.removeEventListener("pointercancel", end)
        if (stopDrag === cleanup) stopDrag = () => {}
      }
      const end = () => { cleanup(); show(axis) }
      stopDrag = cleanup
      thumb.addEventListener("pointermove", move, { passive: true }); thumb.addEventListener("pointerup", end, { passive: true }); thumb.addEventListener("pointercancel", end, { passive: true })
    })
    // Visible overlay thumbs sit in the host document above the mirror iframe with pointer-events: auto.
    // Forward wheel events landing on them into the mirrored document so hovering the bar never freezes scrolling.
    thumb.addEventListener("wheel", event => {
      const page = frame?.contentDocument, view = page?.defaultView
      if (!frame || !page || !view || event.ctrlKey) return
      const scrollerX = scrollerFor(page, "x", false), scrollerY = scrollerFor(page, "y", false)
      const target = (axis === "x" ? scrollerX ?? scrollerY : scrollerY ?? scrollerX)?.el ?? page.scrollingElement ?? page.documentElement
      if (!target) return
      event.preventDefault()
      if (dragging) return
      const rect = frame.getBoundingClientRect()
      const scaleX = rect.width > 0 && view.innerWidth > 0 ? rect.width / view.innerWidth : 1
      const scaleY = rect.height > 0 && view.innerHeight > 0 ? rect.height / view.innerHeight : 1
      const forwarded = new view.WheelEvent("wheel", {
        bubbles: true, cancelable: true, composed: true,
        clientX: (event.clientX - rect.left) / scaleX,
        clientY: (event.clientY - rect.top) / scaleY,
        deltaX: event.deltaX, deltaY: event.deltaY, deltaZ: event.deltaZ, deltaMode: event.deltaMode,
        ctrlKey: event.ctrlKey, shiftKey: event.shiftKey, altKey: event.altKey, metaKey: event.metaKey,
      })
      target.dispatchEvent(forwarded)
      if (!forwarded.defaultPrevented) {
        const unitX = event.deltaMode === 1 ? 40 : event.deltaMode === 2 ? (scrollerX?.el ?? target).clientWidth : 1
        const unitY = event.deltaMode === 1 ? 40 : event.deltaMode === 2 ? (scrollerY?.el ?? target).clientHeight : 1
        const dx = event.shiftKey && !event.deltaX ? event.deltaY * unitY : event.deltaX * unitX
        const dy = event.shiftKey && !event.deltaX ? 0 : event.deltaY * unitY
        const scrollAxis = (scroller: { el: Element; useWindow: boolean } | null, delta: number, dir: "x" | "y") => {
          if (!scroller || !delta) return
          const opts: ScrollToOptions = dir === "x" ? { left: delta, behavior: "instant" } : { top: delta, behavior: "instant" }
          if (scroller.useWindow) view.scrollBy(opts)
          else if (typeof scroller.el.scrollBy === "function") scroller.el.scrollBy(opts)
          else if (dir === "x") scroller.el.scrollLeft += delta
          else scroller.el.scrollTop += delta
        }
        if (dx && dy && scrollerX && scrollerY && scrollerX.useWindow === scrollerY.useWindow && scrollerX.el === scrollerY.el) {
          if (scrollerX.useWindow) view.scrollBy({ left: dx, top: dy, behavior: "instant" })
          else if (typeof scrollerX.el.scrollBy === "function") scrollerX.el.scrollBy({ left: dx, top: dy, behavior: "instant" })
          else { scrollerX.el.scrollLeft += dx; scrollerX.el.scrollTop += dy }
        } else {
          scrollAxis(scrollerX, dx, "x")
          scrollAxis(scrollerY, dy, "y")
        }
      }
    }, { passive: false })
  }

  return {
    attach(next) {
      if (next && next === frame && next.contentDocument === boundPage) { later(); return }
      stopDrag(); frameCleanup(); documentCleanup(); clearFades(); lastPos.x = lastPos.y = null; frame = next; boundPage = undefined; release(); update()
      if (!next) return
      const bind = () => {
        documentCleanup()
        const bound = boundPage = next.contentDocument, view = bound?.defaultView
        if (!bound || !view) return
        bound.addEventListener("scroll", scrolled, { passive: true, capture: true }); view.addEventListener("resize", resized, { passive: true })
        documentCleanup = () => { bound.removeEventListener("scroll", scrolled, true); view.removeEventListener("resize", resized); boundPage = undefined; documentCleanup = () => {} }
        update()
      }
      next.addEventListener("load", bind); frameCleanup = () => next.removeEventListener("load", bind)
      bind()
    },
    // A presented packet places the thumbs right after attaching the frame: both share the next frame's one measure.
    place(box) {
      if (!lastBox || lastBox.left !== box.left || lastBox.top !== box.top || lastBox.width !== box.width || lastBox.height !== box.height) {
        lastBox = { left: box.left, top: box.top, width: box.width, height: box.height }
        layer.style.left = `${box.left}px`; layer.style.top = `${box.top}px`; layer.style.width = `${box.width}px`; layer.style.height = `${box.height}px`
      }
      later()
    },
    dispose() { stopDrag(); frameCleanup(); documentCleanup(); clearFades(); if (measure !== undefined) doc.defaultView?.cancelAnimationFrame(measure); measure = undefined; layer.remove() },
  }
}
