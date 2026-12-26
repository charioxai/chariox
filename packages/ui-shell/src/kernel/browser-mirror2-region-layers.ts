// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A live region the kernel cuts out of the screen already holds the see-through layer the page lays over the video (a dark one
// under a title, the one behind a cookie window), and the mirrored page draws that layer again above the video. The layer's
// share is taken out of the live picture by a filter on the video element, so that the picture is right once.
// The same layers count as for the kernel's stills (layersOver in kernel-browser-mirror2-observer.mjs).
import { ancestorClipRect, translation } from './browser-mirror2-region-composite.js'

type Layer = { value: number; alpha: number }

const DEPTH = 64
const styleOf = (at: Element): CSSStyleDeclaration => (at.ownerDocument.defaultView ?? window).getComputedStyle(at)
const level = (style: CSSStyleDeclaration): number => style.position === 'static' ? 0 : Number(style.zIndex) || 0
const COLOUR = /^rgba?\(([\d.]+), ([\d.]+), ([\d.]+)(?:, ([\d.]+))?\)$/
const WIDE = /^color\(srgb ([\d.]+) ([\d.]+) ([\d.]+)(?: \/ ([\d.]+))?\)$/

const flatAncestor = (el: Element): Element | null => {
  if (el.assignedSlot) return el.assignedSlot
  if (el.parentElement) return el.parentElement
  const root = el.getRootNode()
  return root.nodeType === 11 ? (root as ShadowRoot).host : null
}

const inSubtree = (ancestor: Element, target: Element): boolean => {
  for (let at: Element | null = target, d = 0; at && d < DEPTH; d++, at = flatAncestor(at)) {
    if (at === ancestor) return true
  }
  return false
}

const makesContext = (el: Element): boolean => {
  const st = styleOf(el)
  const parent = flatAncestor(el)
  const pDisp = parent ? styleOf(parent).display : ''
  return st.position === 'fixed' || st.position === 'sticky'
    || st.zIndex !== 'auto' && (st.position !== 'static' || /flex|grid/.test(pDisp))
    || st.opacity !== '1' || st.transform !== 'none' || st.filter !== 'none'
    || (st as CSSStyleDeclaration & { backdropFilter?: string }).backdropFilter !== undefined && (st as CSSStyleDeclaration & { backdropFilter?: string }).backdropFilter !== 'none'
    || st.mixBlendMode !== 'normal' || st.isolation === 'isolate'
    || st.clipPath !== 'none' || st.maskImage !== 'none' || st.perspective !== 'none'
    || /paint|layout|strict|content/.test(st.contain ?? '')
    || /transform|opacity|filter|z-index|position/.test(st.willChange ?? '')
}

// CSS 2.1 Appendix E painting-order comparison between two same-document elements (used when
// `below` has pointer-events:none and is omitted from elementsFromPoint).
const paintsBehind = (below: Element, above: Element): boolean => {
  if (below === above || below.ownerDocument !== above.ownerDocument) return false
  if (inSubtree(below, above) || inSubtree(above, below)) return false
  const root = below.ownerDocument.documentElement
  const chain = (el: Element): Element[] => {
    const list: Element[] = []
    for (let at: Element | null = el, d = 0; at && d < DEPTH; d++, at = flatAncestor(at)) {
      list.push(at)
      if (at === root) break
    }
    return list
  }
  const cb = chain(below), ca = chain(above), caSet = new Set(ca)
  let shared: Element = root
  for (const el of cb) {
    if (caSet.has(el) && makesContext(el)) { shared = el; break }
  }
  const participant = (el: Element, ch: Element[]) => {
    let topCtx: Element | null = null, topPos: Element | null = null
    for (const a of ch) {
      if (a === shared) break
      if (makesContext(a)) topCtx = a
      if (styleOf(a).position !== 'static') topPos = a
    }
    const p = topCtx ?? topPos ?? el
    const st = styleOf(p), parent = flatAncestor(p), pDisp = parent ? styleOf(parent).display : ''
    const hasZ = st.zIndex !== 'auto' && (st.position !== 'static' || /flex|grid/.test(pDisp))
    const z = hasZ ? parseInt(st.zIndex, 10) : 0
    const tier = z < 0 ? -1 : z > 0 ? 2 : (st.position !== 'static' || makesContext(p)) ? 1 : 0
    return { p, tier, z }
  }
  const pb = participant(below, cb), pa = participant(above, ca)
  if (pb.tier !== pa.tier) return pb.tier < pa.tier
  if (pb.z !== pa.z) return pb.z < pa.z
  if (pb.p === pa.p) return false
  const cbP = cb.slice(cb.indexOf(pb.p)), caP = ca.slice(ca.indexOf(pa.p))
  let ib = cbP.length - 1, ia = caP.length - 1
  if (cbP[ib] !== caP[ia]) return false
  while (ib >= 0 && ia >= 0 && cbP[ib] === caP[ia]) { ib--; ia-- }
  if (ib < 0 || ia < 0) return false
  const bNode = cbP[ib]!, aNode = caP[ia]!
  if (bNode.getRootNode() !== aNode.getRootNode()) return false
  return Boolean(bNode.compareDocumentPosition(aNode) & 4)
}

/** The even grey see-through layers over all of `video` that shows, lowest first. */
function layersOver(video: Element, owner?: Document): Layer[] {
  const view = video.ownerDocument.defaultView, own = video.getBoundingClientRect()
  if (!view) return []
  // What its frame in the page cuts off does not show, and a layer in that frame does not reach there.
  const localClip = ancestorClipRect(video, view.frameElement?.ownerDocument ?? video.ownerDocument)
  let left = Math.max(0, own.left, localClip?.left ?? 0), top = Math.max(0, own.top, localClip?.top ?? 0)
  let right = Math.min(view.innerWidth, own.right, localClip?.right ?? Infinity), bottom = Math.min(view.innerHeight, own.bottom, localClip?.bottom ?? Infinity)
  if (!(right - left > 2 && bottom - top > 2)) return []
  const layer = (at: Element, cur: Element, l: number, t: number, r: number, b: number): Layer | null => {
    const style = styleOf(at), box = at.getBoundingClientRect()
    if (style.visibility !== 'visible' || style.backgroundImage !== 'none' || box.left > l + 0.5 || box.top > t + 0.5 || box.right < r - 0.5 || box.bottom < b - 0.5 ||
      parseFloat(style.borderTopLeftRadius) || parseFloat(style.borderBottomRightRadius)) return null
    const plain = COLOUR.exec(style.backgroundColor), wide = plain ? null : WIDE.exec(style.backgroundColor)
    const parts = plain?.slice(1, 4).map(v => Number(v) / 255) ?? wide?.slice(1, 4).map(Number)
    // A filter keeps the three colours apart only as a grey; a tinted layer stays as it was.
    if (!parts || Math.max(...parts) - Math.min(...parts) > 0.02) return null
    let alpha = Number((plain ?? wide)?.[4] ?? 1)
    for (let up: Element | null = at; up && !inSubtree(up, cur); up = up.parentElement) {
      const outer = styleOf(up)
      if (outer.filter !== 'none' || outer.mixBlendMode !== 'normal' || outer.clipPath !== 'none' || outer.maskImage && outer.maskImage !== 'none' || !translation(outer.transform)) return null
      alpha *= Number(outer.opacity)
    }
    return alpha > 0.004 && alpha < 0.9 ? { value: (parts[0]! + parts[1]! + parts[2]!) / 3, alpha } : null
  }
  const seen = new Set<Element>(), out: Layer[] = []
  const add = (at: Element, cur: Element, l: number, t: number, r: number, b: number) => {
    if (seen.has(at)) return
    seen.add(at)
    const parsed = layer(at, cur, l, t, r, b)
    if (parsed) out.push(parsed)
  }
  let base = 0
  for (let cur: Element | null = video, rootDepth = 0; cur && rootDepth < 8; rootDepth += 1) {
    // Layers that take no pointer are not in a hit test: a positioned box that comes after the video (or its shadow host / frame owner) and is not below it.
    let at: Element | null = cur
    for (let depth = 0; at && depth < DEPTH; depth += 1, at = at.parentElement) {
      const ownStyle = styleOf(at)
      if (at === video || ownStyle.position !== 'static' && ownStyle.zIndex !== 'auto' || ownStyle.position === 'fixed' || ownStyle.position === 'sticky' || Number(ownStyle.opacity) < 1 || ownStyle.transform !== 'none' || ownStyle.isolation === 'isolate') base = level(ownStyle)
      for (let next = at.nextElementSibling, n = 0; next && n < 32; n += 1, next = next.nextElementSibling) {
        const style = styleOf(next)
        if (style.position !== 'static' && style.pointerEvents === 'none' && level(style) >= base) add(next, cur, left, top, right, bottom)
      }
    }
    // The others stand above the video (or its shadow host / frame owner) in the hit tests at its middle and near its corners.
    const target = cur
    const root = target.getRootNode() as Document | ShadowRoot
    if (typeof root.elementsFromPoint === 'function') {
      const noPointer = styleOf(target).pointerEvents === 'none'
      const paintTarget = target.ownerDocument === video.ownerDocument ? video : target
      let anyHit = noPointer
      const over = [[0.5, 0.5], [0.05, 0.05], [0.95, 0.05], [0.05, 0.95], [0.95, 0.95]].map(([x, y]) => {
        const hits = root.elementsFromPoint(left + (right - left) * x!, top + (bottom - top) * y!), index = hits.indexOf(target)
        if (index >= 0) { anyHit = true; return hits.slice(0, index) }
        return hits.filter(e => e !== target && !inSubtree(target, e) && !inSubtree(e, target) && paintsBehind(paintTarget, e))
      })
      if (anyHit) for (const hit of [...over[0]!].reverse()) if (over.every(hits => hits.includes(hit))) add(hit, target, left, top, right, bottom)
    }
    if (root.nodeType === 11) {
      cur = (root as ShadowRoot).host
    } else {
      const frame = cur.ownerDocument.defaultView?.frameElement as HTMLElement | null | undefined
      if (!frame || frame.ownerDocument === cur.ownerDocument || (owner && frame.ownerDocument === owner)) break
      const parentView = frame.ownerDocument.defaultView
      if (!parentView) break
      const fb = frame.getBoundingClientRect(), fs = styleOf(frame)
      if (!translation(fs.transform)) break
      const ox = fb.left + frame.clientLeft + (parseFloat(fs.paddingLeft) || 0)
      const oy = fb.top + frame.clientTop + (parseFloat(fs.paddingTop) || 0)
      const fClip = ancestorClipRect(frame, parentView.frameElement?.ownerDocument ?? frame.ownerDocument)
      left = Math.max(0, left + ox, fClip?.left ?? 0)
      top = Math.max(0, top + oy, fClip?.top ?? 0)
      right = Math.min(parentView.innerWidth, right + ox, fClip?.right ?? Infinity)
      bottom = Math.min(parentView.innerHeight, bottom + oy, fClip?.bottom ?? Infinity)
      if (!(right - left > 2 && bottom - top > 2)) break
      cur = frame
      base = 0
    }
  }
  return out
}

/** The filter that takes the layers out again: shown = keep x video + added, so video = (shown - added) / keep. Null without layers. */
export function withoutLayersFilter(video: Element, owner?: Document): string | null {
  let keep = 1, added = 0
  for (const { value, alpha } of layersOver(video, owner)) { keep *= 1 - alpha; added = added * (1 - alpha) + value * alpha }
  if (keep > 0.996) return null
  // contrast(k) is k x colour + (1 - k) / 2; together with brightness(s) that is the line above, for every grey.
  const contrast = 1 + 2 * added / keep
  return `brightness(${(1 / (keep * contrast)).toFixed(5)}) contrast(${contrast.toFixed(5)})`
}
