// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// a region whose kernel pixels already hold their compositing (a transform beyond a translation, a
// filter, opacity or blending on it or an ancestor, a quarter turn changing its box). The mirrored DOM carries the
// same style stack, so the viewer decides from its own copy and shows the video as a patch at the on-screen rect
// instead of inside the element, where the same transform and opacity would apply a second time.
const DEPTH = 64
const translation = (transform: string): boolean => {
  if (transform === 'none') return true
  const m = new DOMMatrixReadOnly(transform)
  return m.is2D && m.a === 1 && m.b === 0 && m.c === 0 && m.d === 1
}
const hasMask = (value: string | undefined): boolean => Boolean(value && !/^(?:none(?:\s*,\s*none)*)$/i.test(value.trim()))
const compositing = (style: CSSStyleDeclaration): boolean =>
  style.filter !== 'none' || !translation(style.transform) || style.rotate !== 'none' || style.scale !== 'none' || Number(style.opacity) < 1 || style.mixBlendMode !== 'normal' || hasMask(style.maskImage) || hasMask((style as CSSStyleDeclaration & { webkitMaskImage?: string }).webkitMaskImage)

// A mirrored <video> renders its stream into its content box, while the kernel captures its border box.
// Border, padding, or object-fit:none/scale-down would shrink or apply twice on the <video>, so promote it to a root patch.
const videoBoxInset = (style: CSSStyleDeclaration): boolean =>
  style.objectFit === 'none' ||
  style.objectFit === 'scale-down' ||
  parseFloat(style.borderTopWidth) > 0 ||
  parseFloat(style.borderRightWidth) > 0 ||
  parseFloat(style.borderBottomWidth) > 0 ||
  parseFloat(style.borderLeftWidth) > 0 ||
  parseFloat(style.paddingTop) > 0 ||
  parseFloat(style.paddingRight) > 0 ||
  parseFloat(style.paddingBottom) > 0 ||
  parseFloat(style.paddingLeft) > 0

/** The mirror's root document and the element's bounding rect in its coordinates (frame owners mapped by origin: the kernel admits no region under a rotated or scaled owner). */
export function rootRect(element: Element, owner: Document): { doc: Document; x: number; y: number; width: number; height: number } {
  const r = element.getBoundingClientRect()
  const { width, height } = r
  let x = r.x, y = r.y, doc = element.ownerDocument
  for (let view = doc.defaultView, hop = 0; view?.frameElement && view.frameElement.ownerDocument !== owner && hop < DEPTH; view = view.parent as Window & typeof globalThis, hop++) {
    const frame = view.frameElement as HTMLElement, b = frame.getBoundingClientRect(), style = frame.ownerDocument.defaultView?.getComputedStyle(frame)
    // The child viewport starts after the frame's border and padding, as the kernel crop does.
    x = b.x + frame.clientLeft + (parseFloat(style?.paddingLeft ?? '') || 0) + x; y = b.y + frame.clientTop + (parseFloat(style?.paddingTop ?? '') || 0) + y; doc = frame.ownerDocument
  }
  return { doc, x, y, width, height }
}

export interface RegionClipBounds {
  left: number
  top: number
  right: number
  bottom: number
}

const OVERFLOW_CLIPS = (value: string | undefined): boolean =>
  value === 'hidden' || value === 'clip' || value === 'scroll' || value === 'auto'

const topLayer = (el: Element): boolean => {
  try { return el.matches(':modal, :popover-open') } catch { return false }
}

const createsFixedContainingBlock = (style: CSSStyleDeclaration): boolean =>
  (style.transform !== undefined && style.transform !== 'none')
  || (style.translate !== undefined && style.translate !== '' && style.translate !== 'none')
  || (style.rotate !== undefined && style.rotate !== '' && style.rotate !== 'none')
  || (style.scale !== undefined && style.scale !== '' && style.scale !== 'none')
  || (style.filter !== undefined && style.filter !== 'none')
  || (style.perspective !== undefined && style.perspective !== 'none')
  || (style.backdropFilter !== undefined && style.backdropFilter !== '' && style.backdropFilter !== 'none')
  || /\b(?:paint|layout|strict|content)\b/.test(style.contain ?? '')
  || style.contentVisibility === 'auto' || style.contentVisibility === 'hidden'
  || /(?:^|[\s,])(?:transform|translate|rotate|scale|filter|perspective|backdrop-filter|contain)(?=$|[\s,])/.test(style.willChange ?? '')

/**
 * Visible clip rectangle (in root mirror viewport coordinates) imposed on `element` by enclosing
 * overflow-clipping ancestors and child iframes, or `undefined` when nothing clips it.
 */
export function ancestorClipRect(element: Element, owner: Document): RegionClipBounds | undefined {
  // Collect document origins in root mirror viewport coordinates and clip by any crossed child iframes.
  const docs: Array<{ doc: Document; frame?: HTMLElement; rect?: DOMRect; style?: CSSStyleDeclaration; padLeft?: number; padTop?: number; dx: number; dy: number }> = []
  let curDoc: Document | null = element.ownerDocument
  for (let hop = 0; curDoc && hop < DEPTH; hop++) {
    const view: (Window & typeof globalThis) | null = curDoc.defaultView
    const frame = view?.frameElement as HTMLElement | null | undefined
    if (!frame || frame.ownerDocument === owner) {
      docs.push({ doc: curDoc, dx: 0, dy: 0 })
      break
    }
    const b = frame.getBoundingClientRect()
    const style = frame.ownerDocument.defaultView?.getComputedStyle?.(frame)
    const padLeft = parseFloat(style?.paddingLeft ?? '') || 0
    const padTop = parseFloat(style?.paddingTop ?? '') || 0
    docs.push({ doc: curDoc, frame, rect: b, style, padLeft, padTop, dx: b.x + (frame.clientLeft || 0) + padLeft, dy: b.y + (frame.clientTop || 0) + padTop })
    curDoc = frame.ownerDocument
  }
  const origins = new Map<Document, { x: number; y: number }>()
  let ox = 0, oy = 0
  for (let i = docs.length - 1; i >= 0; i--) {
    const entry = docs[i]!
    ox += entry.dx; oy += entry.dy
    origins.set(entry.doc, { x: ox, y: oy })
  }

  let left = -Infinity, top = -Infinity, right = Infinity, bottom = Infinity
  let hasClip = false
  for (const entry of docs) {
    if (!entry.frame || !entry.rect) continue
    const frame = entry.frame
    const parentOrigin = origins.get(frame.ownerDocument) ?? { x: 0, y: 0 }
    const b = entry.rect
    const style = entry.style
    const padLeft = entry.padLeft ?? 0
    const padTop = entry.padTop ?? 0
    const padRight = parseFloat(style?.paddingRight ?? '') || 0
    const padBottom = parseFloat(style?.paddingBottom ?? '') || 0
    const fSx = frame.offsetWidth > 0 ? b.width / frame.offsetWidth : 1
    const fSy = frame.offsetHeight > 0 ? b.height / frame.offsetHeight : 1
    const fLeft = parentOrigin.x + b.x + ((frame.clientLeft || 0) + padLeft) * fSx
    const fTop = parentOrigin.y + b.y + ((frame.clientTop || 0) + padTop) * fSy
    const fW = frame.clientWidth > 0 ? Math.max(0, frame.clientWidth - padLeft - padRight) * fSx : Math.max(0, b.width - (padLeft + padRight) * fSx)
    const fH = frame.clientHeight > 0 ? Math.max(0, frame.clientHeight - padTop - padBottom) * fSy : Math.max(0, b.height - (padTop + padBottom) * fSy)
    left = Math.max(left, fLeft); top = Math.max(top, fTop)
    right = Math.min(right, fLeft + fW); bottom = Math.min(bottom, fTop + fH)
    hasClip = true
  }

  const startStyle = element.ownerDocument?.defaultView?.getComputedStyle?.(element)
  let pos = startStyle?.position ?? 'static'
  let at: Element | null = element
  let escapeDoc = topLayer(element)
  for (let depth = 0; at && depth < DEPTH; depth++) {
    const nodeDoc: Document | null = at.ownerDocument
    const root = at.getRootNode?.() as (Node & { host?: Element }) | undefined
    const frame: Element | null | undefined = nodeDoc?.defaultView?.frameElement
    const enclosingFrame: Element | null = frame && frame.ownerDocument !== owner ? frame : null
    const next: Element | null = escapeDoc
      ? enclosingFrame
      : at.assignedSlot ?? at.parentElement ?? (root?.nodeType === 11 ? root.host ?? null : null) ?? enclosingFrame
    escapeDoc = false
    if (!next) break
    const crossedFrame = next === enclosingFrame
    at = next
    const aDoc: Document | null = at.ownerDocument
    const aView = aDoc?.defaultView
    if (!aView || typeof aView.getComputedStyle !== 'function') continue
    const aStyle = aView.getComputedStyle(at)
    if (crossedFrame) {
      pos = aStyle.position || 'static'
      escapeDoc = topLayer(at)
      continue
    }
    if (at === aDoc?.documentElement) {
      if (!aView.frameElement || aView.frameElement.ownerDocument === owner) break
      continue
    }
    if (aStyle.display === 'contents') continue
    const isTopLayer = topLayer(at)
    const isFixedCB = createsFixedContainingBlock(aStyle)
    if (pos === 'fixed') {
      if (!isFixedCB) {
        if (isTopLayer) escapeDoc = true
        continue
      }
      pos = aStyle.position || 'static'
    } else if (pos === 'absolute') {
      if ((aStyle.position || 'static') === 'static' && !isFixedCB) {
        if (isTopLayer) escapeDoc = true
        continue
      }
      pos = aStyle.position || 'static'
    } else {
      pos = aStyle.position || 'static'
    }
    const oxVal = aStyle.overflowX || aStyle.overflow
    const oyVal = aStyle.overflowY || aStyle.overflow
    const clipX = OVERFLOW_CLIPS(oxVal), clipY = OVERFLOW_CLIPS(oyVal)
    if (clipX || clipY) {
      const aOrigin = origins.get(aDoc!) ?? { x: 0, y: 0 }
      const r = at.getBoundingClientRect()
      const aEl = at as HTMLElement
      const sx = aEl.offsetWidth > 0 ? r.width / aEl.offsetWidth : 1
      const sy = aEl.offsetHeight > 0 ? r.height / aEl.offsetHeight : 1
      const cLeft = aOrigin.x + r.x + (aEl.clientLeft || 0) * sx
      const cTop = aOrigin.y + r.y + (aEl.clientTop || 0) * sy
      const cRight = aEl.clientWidth > 0 ? cLeft + aEl.clientWidth * sx : aOrigin.x + r.x + r.width
      const cBottom = aEl.clientHeight > 0 ? cTop + aEl.clientHeight * sy : aOrigin.y + r.y + r.height
      if (clipX) { left = Math.max(left, cLeft); right = Math.min(right, cRight); hasClip = true }
      if (clipY) { top = Math.max(top, cTop); bottom = Math.min(bottom, cBottom); hasClip = true }
    }
    if (isTopLayer) escapeDoc = true
  }
  return hasClip ? { left, top, right, bottom } : undefined
}

const colorAlpha = (value: string | undefined): number => {
  if (!value) return 0
  const s = value.trim().toLowerCase()
  if (!s || s === 'transparent' || s === 'none' || s === 'initial') return 0
  const slash = s.match(/\/\s*([\d.]+%?)\s*\)$/)
  if (slash) {
    const raw = slash[1]!
    const n = parseFloat(raw)
    if (!Number.isFinite(n)) return 0
    return Math.max(0, Math.min(1, raw.endsWith('%') ? n / 100 : n))
  }
  const comma = s.match(/^(?:rgba|hsla)\([^,]+,[^,]+,[^,]+,\s*([\d.]+%?)\s*\)$/)
  if (comma) {
    const raw = comma[1]!
    const n = parseFloat(raw)
    if (!Number.isFinite(n)) return 0
    return Math.max(0, Math.min(1, raw.endsWith('%') ? n / 100 : n))
  }
  return 1
}

const hasTranslucentBackgroundImage = (value: string | undefined): boolean =>
  Boolean(value && value !== 'none' && /(?:rgba|hsla)\([^)]*\)|\/\s*0?\.\d+|\/\s*[1-9]?\d%/i.test(value))

const isOwnOverlayNode = (el: Element): boolean =>
  el.hasAttribute?.('data-chariox-region-video') || el.hasAttribute?.('data-chariox-region-held')

/**
 * Row 1724: an overlying element painted above `element` (for example a cookie-notice dark backdrop)
 * already composites over the kernel's captured pixels. Showing the captured video inside `element`
 * would lay the mirrored copy's semi-transparent cover over it a second time, darkening it twice.
 */
function coveredByTranslucentOverlay(element: HTMLElement, owner: Document): boolean {
  const root = rootRect(element, owner)
  const doc = root.doc
  const view = doc.defaultView
  if (!view || typeof doc.elementsFromPoint !== 'function' || !(root.width > 2 && root.height > 2)) return false
  const bounds = ancestorClipRect(element, owner)
  const left = Math.max(root.x, bounds?.left ?? 0, 0)
  const top = Math.max(root.y, bounds?.top ?? 0, 0)
  const right = Math.min(root.x + root.width, bounds?.right ?? Infinity, view.innerWidth > 0 ? view.innerWidth : Infinity)
  const bottom = Math.min(root.y + root.height, bounds?.bottom ?? Infinity, view.innerHeight > 0 ? view.innerHeight : Infinity)
  const visW = right - left, visH = bottom - top
  if (!(visW > 2 && visH > 2)) return false

  // Walk composed ancestors up to `root.doc` so we know both `element`'s target in `root.doc`
  // and which shared ancestors to exclude when computing an overlay's own effective opacity.
  const ownChain = new Set<Element>()
  let targetInRoot: Element | null = null
  for (let at: Element | null = element, depth = 0; at && depth < DEPTH; depth++) {
    ownChain.add(at)
    if (!targetInRoot && at.ownerDocument === doc) targetInRoot = at
    const nodeRoot = at.getRootNode?.() as (Node & { host?: Element }) | undefined
    const frame: Element | null | undefined = at.ownerDocument?.defaultView?.frameElement
    at = at.assignedSlot ?? at.parentElement ?? (nodeRoot?.nodeType === 11 ? nodeRoot.host ?? null : null) ?? (frame && frame.ownerDocument !== owner ? frame : null)
  }
  const target = targetInRoot ?? element

  const samples: ReadonlyArray<readonly [number, number]> = [
    [left + visW * 0.5, top + visH * 0.5],
    [left + visW * 0.25, top + visH * 0.25],
    [left + visW * 0.75, top + visH * 0.25],
    [left + visW * 0.25, top + visH * 0.75],
    [left + visW * 0.75, top + visH * 0.75],
  ]

  for (const [x, y] of samples) {
    const stack = doc.elementsFromPoint(x, y)
    const targetIdx = stack.indexOf(target)
    const limit = targetIdx >= 0 ? targetIdx : stack.length
    for (let i = 0; i < limit; i++) {
      const above = stack[i]!
      if (above === target || ownChain.has(above) || target.contains(above) || isOwnOverlayNode(above)) continue
      if (above === doc.documentElement || above === doc.body) continue
      const st = view.getComputedStyle(above)
      if (st.visibility && st.visibility !== 'visible') continue
      let op = 1
      for (let a: Element | null = above, d = 0; a && d < DEPTH && !ownChain.has(a); d++) {
        const aView = a.ownerDocument?.defaultView
        if (aView) {
          const raw = aView.getComputedStyle(a).opacity
          if (raw !== '' && raw !== undefined) {
            const n = Number(raw)
            if (Number.isFinite(n)) op *= Math.max(0, Math.min(1, n))
          }
        }
        const aRoot = a.getRootNode?.() as (Node & { host?: Element }) | undefined
        a = a.assignedSlot ?? a.parentElement ?? (aRoot?.nodeType === 11 ? aRoot.host ?? null : null)
      }
      if (op <= 0) continue
      const bgAlpha = colorAlpha(st.backgroundColor)
      const hasBgImage = Boolean(st.backgroundImage && st.backgroundImage !== 'none')
      const hasBackdropFilter = Boolean(st.backdropFilter && st.backdropFilter !== 'none')
      const hasBlend = Boolean(st.mixBlendMode && st.mixBlendMode !== 'normal')
      if (hasBackdropFilter || hasBlend) return true
      if (bgAlpha > 0 && bgAlpha < 1) return true
      if ((bgAlpha > 0 || hasBgImage) && op < 1) return true
      if (hasTranslucentBackgroundImage(st.backgroundImage)) return true
      // A solid opaque layer above this sample point hides any translucent backdrop behind it here.
      if (bgAlpha >= 1 && op >= 1) break
    }
  }
  return false
}

/** The element's on-screen size when it is composited, else undefined. */
export function compositedSize(element: HTMLElement, layout: readonly [number, number], owner: Document): [number, number] | undefined {
  const r = element.getBoundingClientRect()
  // SVG opaque boxes cannot host an HTML shadow surface; their trusted video is a root patch.
  // Canvas fallback children can decode video without painting it in the script-disabled mirror.
  // Match the kernel's canvas region policy and show its already-composited pixels as a root patch.
  let composited = element.localName === 'canvas' || element.namespaceURI === 'http://www.w3.org/2000/svg' || Math.abs(r.width - layout[0]) > 1 || Math.abs(r.height - layout[1]) > 1
  for (let at: Element | null = element, depth = 0; at && !composited && depth < DEPTH; depth++) {
    const view: Window | null = at.ownerDocument.defaultView
    if (view) {
      const style = view.getComputedStyle(at)
      if ((at === element || style.display !== 'contents') && (compositing(style) || (at === element && element.localName === 'video' && videoBoxInset(style)))) composited = true
    }
    const root = at.getRootNode?.() as (Node & { host?: Element }) | undefined
    const frame: Element | null | undefined = view?.frameElement
    at = at.assignedSlot ?? at.parentElement ?? (root?.nodeType === 11 ? root.host ?? null : null) ?? (frame && frame.ownerDocument !== owner ? frame : null)
  }
  if (!composited && coveredByTranslucentOverlay(element, owner)) composited = true
  return composited ? [Math.ceil(r.width), Math.ceil(r.height)] : undefined
}
