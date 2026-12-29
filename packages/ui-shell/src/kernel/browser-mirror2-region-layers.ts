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
  // Same rule as layersOver in kernel-browser-mirror2-observer.mjs: a solid cover above a translucent backdrop must never
  // be brightened by the backdrop's alpha.
  const opaqueHits = over.map(hits => hits.find(opaqueCover) ?? null)
  const opaqueCount = opaqueHits.filter(Boolean).length
  if (opaqueCount === over.length) return []
  const coversArea = (at: Element | null): boolean => {
    if (!at) return false
    const box = at.getBoundingClientRect()
    const ow = Math.max(0, Math.min(right, box.right) - Math.max(left, box.left))
    const oh = Math.max(0, Math.min(bottom, box.bottom) - Math.max(top, box.top))
    return ow * oh >= (right - left) * (bottom - top) * 0.1
  }
  if (opaqueCount >= 3 || opaqueHits.some(coversArea)) return []
  for (const hit of [...over[0]!].reverse()) if (!found.includes(hit) && over.every(hits => hits.includes(hit))) found.push(hit)
  return found.map(layer).filter(one => one !== null)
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
