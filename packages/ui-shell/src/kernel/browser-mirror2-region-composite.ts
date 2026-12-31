// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// a region whose kernel pixels already hold their compositing (a transform beyond a translation, a
// filter, opacity or blending on it or an ancestor, a quarter turn changing its box). The mirrored DOM carries the
// same style stack, so the viewer decides from its own copy and shows the video as a patch at the on-screen rect
// instead of inside the element, where the same transform and opacity would apply a second time.
const DEPTH = 64
export const translation = (transform: string): boolean => {
  if (transform === 'none') return true
  const m = new DOMMatrixReadOnly(transform)
  return m.is2D && m.a === 1 && m.b === 0 && m.c === 0 && m.d === 1
}
type MaskStyleDeclaration = CSSStyleDeclaration & {
  webkitMaskImage?: string
  webkitMaskComposite?: string
  webkitMaskSize?: string
  webkitMaskRepeat?: string
  webkitMaskPosition?: string
  webkitMaskClip?: string
  webkitMaskOrigin?: string
}

// Keep identical to `hasEffectiveMask` in apps/kernel/slice-linux-docker/docker/kernel-browser-mirror2-observer.mjs;
// packages/ui-shell/src/kernel/browser-mirror2-region-mask.test.ts enforces parity across one shared case table.
export function hasEffectiveMask(style: MaskStyleDeclaration): boolean {
  const img = style.maskImage, wImg = style.webkitMaskImage
  if ((!img || img === 'none') && (!wImg || wImg === 'none')) return false
  const isNone = (v: string | undefined): boolean => !v || /^(?:none(?:\s*,\s*none)*)$/i.test(v.trim())
  if (isNone(img) && isNone(wImg)) return false
  const all = (v: string | undefined, re: RegExp): boolean => !v || v.split(',').every(p => re.test(p.trim()))
  if (!all(style.maskMode, /^(?:alpha|match-source)$/i)
    || !all(style.maskComposite, /^add$/i) || !all(style.webkitMaskComposite, /^(?:add|source-over)$/i)
    || !all(style.maskSize, /^auto$/i) || !all(style.webkitMaskSize, /^auto$/i)
    || !all(style.maskRepeat, /^repeat$/i) || !all(style.webkitMaskRepeat, /^repeat$/i)
    || !all(style.maskPosition, /^0% 0%$/) || !all(style.webkitMaskPosition, /^0% 0%$/)
    || !all(style.maskClip, /^border-box$/i) || !all(style.webkitMaskClip, /^border-box$/i)
    || !all(style.maskOrigin, /^border-box$/i) || !all(style.webkitMaskOrigin, /^border-box$/i)) return true
  const splitTop = (s: string): string[] | null => {
    const out: string[] = []; let d = 0, p = 0
    for (let i = 0; i < s.length; i++) {
      if (s[i] === '(') d++; else if (s[i] === ')' && --d < 0) return null
      else if (s[i] === ',' && d === 0) { out.push(s.slice(p, i).trim()); p = i + 1 }
    }
    return d === 0 ? (out.push(s.slice(p).trim()), out) : null
  }
  const RGB = /^rgb\(\s*\d+\s*,\s*\d+\s*,\s*\d+\s*\)(?:\s+(?:0|-?(?:\d+\.?\d*|\.\d+)(?:%|px|deg|rad|grad|turn))){0,2}$/
  const PRE = /^(?:to|top|bottom|left|right|center|at|from|circle|ellipse|closest-side|farthest-side|closest-corner|farthest-corner|contain|cover|0|-?(?:\d+\.?\d*|\.\d+)(?:%|px|deg|rad|grad|turn))$/i
  const opaqueGrad = (raw: string): boolean => {
    const layers = splitTop(raw.trim())
    return Boolean(layers?.length) && layers!.every(s => {
      const m = /^(?:(?:-webkit-)?(?:repeating-)?(?:linear|radial)|(?:repeating-)?conic)-gradient\((.+)\)$/i.exec(s)
      const args = m && splitTop(m[1]); let stops = 0
      return Boolean(args) && args!.every((a, i) => RGB.test(a) ? ++stops : i === 0 && a.split(/\s+/).every(t => PRE.test(t))) && stops >= 2
    })
  }
  return (!isNone(img) && !opaqueGrad(img!)) || (!isNone(wImg) && !opaqueGrad(wImg!))
}

const compositing = (style: CSSStyleDeclaration, filter: string): boolean =>
  filter !== 'none' || !translation(style.transform) || style.rotate !== 'none' || style.scale !== 'none' || Number(style.opacity) < 1 || style.mixBlendMode !== 'normal' || hasEffectiveMask(style as MaskStyleDeclaration)

// The filter a live surface puts on a `<video>` in the page to take the page's layers out of its picture
// (browser-mirror2-region-layers.ts), and who put it there. It is a standing animation, not an inline style: the page's own
// inline styles, classes and transitions stay as they are, and a page that rewrites the element's style does not take it away.
type LayersFilter = { css: string; owner: object; animation: Animation }
const layersFilters = new WeakMap<Element, LayersFilter>()
export function putLayersFilter(video: HTMLVideoElement, owner: object, css: string): void {
  const old = layersFilters.get(video)
  if (old?.css === css) { old.owner = owner; return }
  const animation = video.animate([{ filter: css }, { filter: css }], { duration: 1, fill: 'both' })
  animation.pause()
  old?.animation.cancel()
  layersFilters.set(video, { css, owner, animation })
}
/** With `owner`, only a filter that owner put there: a surface that opened since keeps its own. */
export function dropLayersFilter(video: HTMLVideoElement, owner?: object): void {
  const old = layersFilters.get(video)
  if (!old || owner && old.owner !== owner) return
  layersFilters.delete(video); old.animation.cancel()
}
/** The filter the page gives the element: the one a surface added is no compositing of the page. */
const pageFilter = (element: Element, style: CSSStyleDeclaration): string => {
  const own = layersFilters.get(element)?.animation, effect = own?.effect
  if (!own || !effect) return style.filter
  own.effect = null
  const filter = style.filter
  own.effect = effect
  return filter
}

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
  try { return el.matches(':modal, :popover-open, [chariox-fullscreen]') } catch { return false }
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

// CSS Overflow 3: while <html> shows its overflow, the window takes over the overflow of <body>, which then cuts nothing off itself.
const windowTakesOverflow = (body: Element, style: CSSStyleDeclaration): boolean => {
  const html = body.ownerDocument.documentElement
  if (body !== body.ownerDocument.body || body.parentElement !== html) return false
  const outer = body.ownerDocument.defaultView!.getComputedStyle(html), shows = (value: string): boolean => !value || value === 'visible'
  const contained = (one: CSSStyleDeclaration): boolean => Boolean(one.contain && one.contain !== 'none') || Boolean(one.containerType && one.containerType !== 'normal')
  return shows(outer.overflowX) && shows(outer.overflowY) && !contained(outer) && !contained(style)
}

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
    if ((clipX || clipY) && !windowTakesOverflow(at, aStyle)) {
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
      if ((at === element || style.display !== 'contents') && (compositing(style, pageFilter(at, style)) || (at === element && element.localName === 'video' && videoBoxInset(style)))) composited = true
    }
    const root = at.getRootNode?.() as (Node & { host?: Element }) | undefined
    const frame: Element | null | undefined = view?.frameElement
    at = at.assignedSlot ?? at.parentElement ?? (root?.nodeType === 11 ? root.host ?? null : null) ?? (frame && frame.ownerDocument !== owner ? frame : null)
  }
  return composited ? [Math.ceil(r.width), Math.ceil(r.height)] : undefined
}
