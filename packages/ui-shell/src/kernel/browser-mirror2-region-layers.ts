// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A live region the kernel cuts out of the screen already holds the see-through layer the page lays over the video (a dark one
// under a title, the one behind a cookie window), and the mirrored page draws that layer again above the video. The layer's
// share is taken out of the live picture by a filter on the video element, so that the picture is right once.
// The same layers count as for the kernel's stills (layersOver in kernel-browser-mirror2-observer.mjs).
import { ancestorClipRect, translation } from './browser-mirror2-region-composite.js'

type Layer = { value: number; alpha: number }

const styleOf = (at: Element): CSSStyleDeclaration => (at.ownerDocument.defaultView ?? window).getComputedStyle(at)
const level = (style: CSSStyleDeclaration): number => style.position === 'static' ? 0 : Number(style.zIndex) || 0
const COLOUR = /^rgba?\(([\d.]+), ([\d.]+), ([\d.]+)(?:, ([\d.]+))?\)$/
const WIDE = /^color\(srgb ([\d.]+) ([\d.]+) ([\d.]+)(?: \/ ([\d.]+))?\)$/

/** The even grey see-through layers over all of `video` that shows, lowest first. */
function layersOver(video: Element): Layer[] {
  const view = video.ownerDocument.defaultView, own = video.getBoundingClientRect(), root = video.getRootNode() as Document | ShadowRoot
  if (!view || typeof root.elementsFromPoint !== 'function') return []
  // What its frame in the page cuts off does not show, and a layer in that frame does not reach there.
  const clip = ancestorClipRect(video, view.frameElement?.ownerDocument ?? video.ownerDocument)
  const left = Math.max(0, own.left, clip?.left ?? 0), top = Math.max(0, own.top, clip?.top ?? 0)
  const right = Math.min(view.innerWidth, own.right, clip?.right ?? Infinity), bottom = Math.min(view.innerHeight, own.bottom, clip?.bottom ?? Infinity)
  if (!(right - left > 2 && bottom - top > 2)) return []
  const opaqueCover = (at: Element): boolean => {
    const style = styleOf(at)
    if (style.visibility !== 'visible') return false
    let opacity = 1
    for (let up: Element | null = at; up && !up.contains(video); up = up.parentElement) {
      const raw = styleOf(up).opacity
      opacity *= raw === '' || raw === undefined ? 1 : Number(raw)
    }
    if (opacity < 0.9) return false
    if (at.localName === 'img' || at.localName === 'video' || at.localName === 'canvas' || at.localName === 'iframe') return true
    const plain = COLOUR.exec(style.backgroundColor), wide = plain ? null : WIDE.exec(style.backgroundColor)
    return Boolean(plain || wide) && Number((plain ?? wide)![4] ?? 1) * opacity >= 0.9
  }
  const layer = (at: Element): Layer | null => {
    const style = styleOf(at), box = at.getBoundingClientRect()
    if (style.visibility !== 'visible' || style.backgroundImage !== 'none' || box.left > left + 0.5 || box.top > top + 0.5 || box.right < right - 0.5 || box.bottom < bottom - 0.5 ||
      parseFloat(style.borderTopLeftRadius) || parseFloat(style.borderBottomRightRadius)) return null
    const plain = COLOUR.exec(style.backgroundColor), wide = plain ? null : WIDE.exec(style.backgroundColor)
    const parts = plain?.slice(1, 4).map(v => Number(v) / 255) ?? wide?.slice(1, 4).map(Number)
    // A filter keeps the three colours apart only as a grey; a tinted layer stays as it was.
    if (!parts || Math.max(...parts) - Math.min(...parts) > 0.02) return null
    let alpha = Number((plain ?? wide)?.[4] ?? 1)
    for (let up: Element | null = at; up && !up.contains(video); up = up.parentElement) {
      const outer = styleOf(up)
      if (outer.filter !== 'none' || outer.mixBlendMode !== 'normal' || outer.clipPath !== 'none' || outer.maskImage && outer.maskImage !== 'none' || !translation(outer.transform)) return null
      alpha *= Number(outer.opacity)
    }
    return alpha > 0.004 && alpha < 0.9 ? { value: (parts[0]! + parts[1]! + parts[2]!) / 3, alpha } : null
  }
  // Layers that take no pointer are not in a hit test: a positioned box that comes after the video and is not below it.
  const found: Element[] = []
  let at: Element | null = video
  for (let depth = 0, base = 0; at && depth < 8; depth += 1, at = at.parentElement) {
    // The video stands at its own level until a box above it orders its content by itself.
    const own = styleOf(at)
    if (at === video || own.position !== 'static' && own.zIndex !== 'auto' || own.position === 'fixed' || own.position === 'sticky' || Number(own.opacity) < 1 || own.transform !== 'none' || own.isolation === 'isolate') base = level(own)
    for (let next = at.nextElementSibling, n = 0; next && n < 32; n += 1, next = next.nextElementSibling) {
      const style = styleOf(next)
      if (style.position !== 'static' && style.pointerEvents === 'none' && level(style) >= base) found.push(next)
    }
  }
  // The others stand above the video in the hit tests at its middle and near its corners.
  const over = [[0.5, 0.5], [0.05, 0.05], [0.95, 0.05], [0.05, 0.95], [0.95, 0.95]].map(([x, y]) => {
    const hits = root.elementsFromPoint(left + (right - left) * x!, top + (bottom - top) * y!), index = hits.indexOf(video)
    return index < 0 ? [] : hits.slice(0, index)
  })
  // Full 5-point occlusion by a solid cover (cookie dialog, consent iframe): no video pixels show outside the cover,
  // so skip scrim inversion completely. When a solid cover hides only part of the video, keep the translucent backdrop
  // layer so exposed video strips still count the backdrop once (the mirrored solid cover hides the pixels behind it,
  // and syncRegionLayers drops the filter synchronously the moment the backdrop leaves the DOM).
  const opaqueCount = over.filter(hits => hits.some(opaqueCover)).length
  if (opaqueCount === over.length) return []
  for (const hit of [...over[0]!].reverse()) if (!found.includes(hit) && over.every(hits => hits.includes(hit))) found.push(hit)
  return found.map(layer).filter(one => one !== null)
}

/** True when an opaque or visible fixed/sticky overlay (cookie notice, header, modal, shadow host) covers any sampled point over `video`. */
export function hasOverlayOver(video: Element): boolean {
  const view = video.ownerDocument.defaultView, own = video.getBoundingClientRect(), root = video.getRootNode() as Document | ShadowRoot
  if (!view || typeof root.elementsFromPoint !== 'function') return false
  const clip = ancestorClipRect(video, view.frameElement?.ownerDocument ?? video.ownerDocument)
  const left = Math.max(0, own.left, clip?.left ?? 0), top = Math.max(0, own.top, clip?.top ?? 0)
  const right = Math.min(view.innerWidth, own.right, clip?.right ?? Infinity), bottom = Math.min(view.innerHeight, own.bottom, clip?.bottom ?? Infinity)
  if (!(right - left > 2 && bottom - top > 2)) return false
  const isOwnPatch = (at: Element): boolean =>
    at.hasAttribute?.('data-chariox-region-video') || at.hasAttribute?.('data-chariox-region-held') || at.hasAttribute?.('data-chariox-region-backdrop')
  const fixedOrSticky = (at: Element): boolean => {
    for (let up: Element | null = at; up && !up.contains(video); up = up.parentElement) {
      const pos = styleOf(up).position
      if (pos === 'fixed' || pos === 'sticky') return true
    }
    return false
  }
  const hasDirectText = (container: { childNodes?: ArrayLike<Node> | Iterable<Node> } | null | undefined): boolean => {
    const list = container?.childNodes
    if (!list) return false
    for (const child of Array.from(list)) if (child?.nodeType === 3 && /\S/.test(child.nodeValue ?? child.textContent ?? '')) return true
    return false
  }
  const hasPaintedText = (at: Element, style: CSSStyleDeclaration, opacity: number): boolean => {
    if (!hasDirectText(at)) return false
    if (style.fontSize && parseFloat(style.fontSize) === 0) return false
    const raw = style.color
    if (!raw) return opacity > 0.01
    const plain = COLOUR.exec(raw), wide = plain ? null : WIDE.exec(raw)
    return (plain || wide ? Number((plain ?? wide)![4] ?? 1) : 1) * opacity > 0.01
  }
  const effectiveOpacity = (at: Element): number => {
    const style = styleOf(at)
    if (style.visibility !== 'visible') return 0
    let opacity = 1
    for (let up: Element | null = at; up && !up.contains(video); up = up.assignedSlot ?? up.parentElement ?? (up.getRootNode() as ShadowRoot).host) {
      const raw = styleOf(up).opacity
      opacity *= raw === '' || raw === undefined ? 1 : Number(raw)
    }
    return opacity
  }
  const coverKind = (at: Element, shadow: boolean): boolean => {
    if (at === video || isOwnPatch(at) || at.contains(video) || video.contains(at)) return false
    const opacity = effectiveOpacity(at)
    if (opacity <= 0.01) return false
    const style = styleOf(at)
    const isMedia = at.localName === 'img' || at.localName === 'video' || at.localName === 'canvas' || at.localName === 'iframe' || at.localName === 'svg'
    const hasBgImage = Boolean(style.backgroundImage && style.backgroundImage !== 'none')
    const plain = COLOUR.exec(style.backgroundColor), wide = plain ? null : WIDE.exec(style.backgroundColor)
    const alpha = plain || wide ? Number((plain ?? wide)![4] ?? 1) * opacity : 0
    if (opacity >= 0.9 && (isMedia || hasBgImage || alpha >= 0.9)) return true
    if ((shadow || fixedOrSticky(at)) && (isMedia || hasBgImage || alpha > 0.01 || Boolean(style.backdropFilter && style.backdropFilter !== 'none') || (shadow && hasPaintedText(at, style, opacity)))) return true
    return false
  }
  const NON_PAINT_TAGS = new Set(['style', 'script', 'template', 'link', 'meta', 'title', 'desc', 'defs', 'metadata'])
  const points: ReadonlyArray<readonly [number, number]> = [[0.5, 0.5], [0.05, 0.05], [0.95, 0.05], [0.05, 0.95], [0.95, 0.95], [0.5, 0.05], [0.5, 0.95], [0.05, 0.5], [0.95, 0.5]]
  const overlapsVideo = (el: Element): boolean => {
    const r = el.getBoundingClientRect()
    return r.width > 0 && r.height > 0 && r.left < right && r.right > left && r.top < bottom && r.bottom > top
  }
  const checked = new Set<Element>()
  const covers = (at: Element): boolean => {
    if (checked.has(at)) return false
    checked.add(at)
    if (at === video || isOwnPatch(at) || at.contains(video) || video.contains(at)) return false
    if (coverKind(at, Boolean(at.shadowRoot))) return true
    if (!at.shadowRoot) return false
    // A shadow host can be just a transparent click target. Match the kernel's
    // bounded inspection of the painted controls over the visible video.
    let count = 0
    const seenRoots = new Set<ShadowRoot>()
    const roots: ShadowRoot[] = [at.shadowRoot]
    for (const shadow of roots) {
      if (seenRoots.has(shadow)) continue
      seenRoots.add(shadow)
      const host = shadow.host ?? at
      const hostOp = effectiveOpacity(host)
      if (hostOp > 0.01 && hasDirectText(shadow) && hasPaintedText({ childNodes: shadow.childNodes } as unknown as Element, styleOf(host), hostOp)) return true
      if (typeof shadow.elementsFromPoint === 'function') {
        for (const [fx, fy] of points) {
          const hits = shadow.elementsFromPoint(left + (right - left) * fx, top + (bottom - top) * fy)
          const idx = hits.indexOf(video)
          const above = idx >= 0 ? hits.slice(0, idx) : hits.filter(e => e && e.getRootNode?.() === shadow)
          for (const hit of above) {
            if (!hit || hit === host || hit.contains(video) || video.contains(hit)) continue
            if (hit.shadowRoot && !seenRoots.has(hit.shadowRoot)) roots.push(hit.shadowRoot)
            if (coverKind(hit, true) && overlapsVideo(hit)) return true
          }
        }
      }
      if (count >= 512) continue
      const walkChildren = Boolean(shadow.children?.length)
      const stack: Element[] = walkChildren ? [...shadow.children] : [...shadow.querySelectorAll('*')]
      while (stack.length && count < 512) {
        const inner = stack.pop()!
        if (!inner || inner.nodeType !== 1) continue
        const tag = inner.localName
        if (NON_PAINT_TAGS.has(tag)) continue
        count++
        if (inner.shadowRoot && !seenRoots.has(inner.shadowRoot)) roots.push(inner.shadowRoot)
        if (coverKind(inner, true) && overlapsVideo(inner)) return true
        if (walkChildren && tag !== 'svg' && inner.children?.length) {
          for (let i = inner.children.length - 1; i >= 0; i--) stack.push(inner.children[i]!)
        }
      }
    }
    return false
  }
  for (const [fx, fy] of points) {
    const hits = root.elementsFromPoint(left + (right - left) * fx, top + (bottom - top) * fy), idx = hits.indexOf(video)
    if (idx < 0) continue
    if (hits.slice(0, idx).some(covers)) return true
  }
  return false
}

/** The filter that takes the layers out again: shown = keep x video + added, so video = (shown - added) / keep. Null without layers. */
export function withoutLayersFilter(video: Element): string | null {
  let keep = 1, added = 0
  for (const { value, alpha } of layersOver(video)) { keep *= 1 - alpha; added = added * (1 - alpha) + value * alpha }
  if (keep > 0.996) return null
  // contrast(k) is k x colour + (1 - k) / 2; together with brightness(s) that is the line above, for every grey.
  const contrast = 1 + 2 * added / keep
  return `brightness(${(1 / (keep * contrast)).toFixed(5)}) contrast(${contrast.toFixed(5)})`
}
