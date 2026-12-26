// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A live region the kernel cuts out of the screen already holds the see-through layer the page lays over the video (a dark one
// under a title, the one behind a cookie window), and the mirrored page draws that layer again above the video. The layer's
// share is taken out of the live picture by a filter on the video element, so that the picture is right once.
// The same layers count as for the kernel's stills (layersOver in kernel-browser-mirror2-observer.mjs).
import { ancestorClipRect, pageOpacity, translation } from './browser-mirror2-region-composite.js'

type Layer = { value: number; alpha: number }
export type LayersPlan = { filter: string | null; muted: Element[] }

const styleOf = (at: Element, pseudo?: string): CSSStyleDeclaration => (at.ownerDocument.defaultView ?? window).getComputedStyle(at, pseudo)
const level = (style: CSSStyleDeclaration): number => style.position === 'static' ? 0 : Number(style.zIndex) || 0
const COLOUR = /^rgba?\(([\d.]+), ([\d.]+), ([\d.]+)(?:, ([\d.]+))?\)$/
const WIDE = /^color\(srgb ([\d.]+) ([\d.]+) ([\d.]+)(?: \/ ([\d.]+))?\)$/

const hasPseudoContent = (at: Element, pseudo: '::before' | '::after'): boolean => {
  const content = styleOf(at, pseudo)?.content
  return Boolean(content && content !== 'none' && content !== 'normal')
}

const zeroPx = (value: string | undefined): boolean => !value || parseFloat(value) === 0
const noneOrEmpty = (value: string | undefined): boolean => !value || value === 'none'

const visibleRect = (el: Element, view: Window & typeof globalThis): [number, number, number, number] => {
  const own = el.getBoundingClientRect()
  const clip = ancestorClipRect(el, view.frameElement?.ownerDocument ?? el.ownerDocument)
  return [
    Math.max(0, own.left, clip?.left ?? 0),
    Math.max(0, own.top, clip?.top ?? 0),
    Math.min(view.innerWidth, own.right, clip?.right ?? Infinity),
    Math.min(view.innerHeight, own.bottom, clip?.bottom ?? Infinity),
  ]
}

/** Plan for removing see-through layers over a live layered `<video>`:
 *  - Pure decorative translucent scrims (including `linear-gradient(...)` and tinted colours) whose visible painted area
 *    lies entirely within `video`'s visible clipped rect are muted via a standing `opacity: 0` animation so they are not
 *    double-composited.
 *  - Other even-grey solid overlays (such as wider page backdrops or elements with text/children) use a CSS brightness/contrast filter. */
export function withoutLayersPlan(video: Element): LayersPlan {
  const view = video.ownerDocument.defaultView, root = video.getRootNode() as Document | ShadowRoot
  if (!view || typeof root.elementsFromPoint !== 'function') return { filter: null, muted: [] }
  const [left, top, right, bottom] = visibleRect(video, view)
  if (!(right - left > 2 && bottom - top > 2)) return { filter: null, muted: [] }

  // Layers that take no pointer are not in a hit test: a positioned box that comes after the video and is not below it.
  const found: Element[] = []
  let at: Element | null = video
  for (let depth = 0, base = 0; at && depth < 8; depth += 1, at = at.parentElement) {
    // The video stands at its own level until a box above it orders its content by itself.
    const own = styleOf(at)
    if (at === video || own.position !== 'static' && own.zIndex !== 'auto' || own.position === 'fixed' || own.position === 'sticky' || pageOpacity(at, own) < 1 || own.transform !== 'none' || own.isolation === 'isolate') base = level(own)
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
  for (const hit of [...over[0]!].reverse()) if (!found.includes(hit) && over.every(hits => hits.includes(hit))) found.push(hit)

  const filterLayers: Layer[] = []
  const muted: Element[] = []
  for (const candidate of found) {
    const style = styleOf(candidate), box = candidate.getBoundingClientRect()
    if (style.visibility !== 'visible' || box.left > left + 0.5 || box.top > top + 0.5 || box.right < right - 0.5 || box.bottom < bottom - 0.5 ||
      !zeroPx(style.borderTopLeftRadius) || !zeroPx(style.borderBottomRightRadius)) continue
    let outerAlpha = 1, badAncestor = false
    for (let up: Element | null = candidate; up && !up.contains(video); up = up.parentElement) {
      const outer = styleOf(up)
      if (outer.filter !== 'none' || outer.mixBlendMode !== 'normal' || outer.clipPath !== 'none' || outer.maskImage && outer.maskImage !== 'none' || !translation(outer.transform)) {
        badAncestor = true; break
      }
      outerAlpha *= pageOpacity(up, outer)
    }
    if (badAncestor || outerAlpha <= 0.004) continue

    const plain = COLOUR.exec(style.backgroundColor), wide = plain ? null : WIDE.exec(style.backgroundColor)
    const parts = plain?.slice(1, 4).map(v => Number(v) / 255) ?? wide?.slice(1, 4).map(Number)
    const bgAlpha = parts ? Number((plain ?? wide)?.[4] ?? 1) * outerAlpha : 0

    // Pure decorative empty scrim whose entire visible painted box coincides with the video's visible clipped rect:
    // muting it removes the double-composite exactly for linear-gradients and tinted colours that CSS filters cannot invert.
    const [cLeft, cTop, cRight, cBottom] = visibleRect(candidate, view)
    const exactMatch = Math.abs(cLeft - left) <= 0.5 && Math.abs(cTop - top) <= 0.5 && Math.abs(cRight - right) <= 0.5 && Math.abs(cBottom - bottom) <= 0.5
    const pureDecorative = exactMatch && candidate.childNodes.length === 0 &&
      !hasPseudoContent(candidate, '::before') && !hasPseudoContent(candidate, '::after') &&
      zeroPx(style.borderTopWidth) && zeroPx(style.borderRightWidth) && zeroPx(style.borderBottomWidth) && zeroPx(style.borderLeftWidth) &&
      zeroPx(style.borderTopRightRadius) && zeroPx(style.borderBottomLeftRadius) &&
      noneOrEmpty(style.boxShadow) && noneOrEmpty(style.outlineStyle) &&
      noneOrEmpty(style.backdropFilter) && noneOrEmpty((style as CSSStyleDeclaration & { webkitBackdropFilter?: string }).webkitBackdropFilter)
    const isLinearGradient = typeof style.backgroundImage === 'string' && style.backgroundImage.startsWith('linear-gradient(')
    const clipOk = !style.backgroundClip || style.backgroundClip === 'border-box' || style.backgroundClip === 'padding-box'
    const tintedSolid = style.backgroundImage === 'none' && bgAlpha > 0.004 && Boolean(parts) && Math.max(...parts!) - Math.min(...parts!) > 0.02
    if (pureDecorative && bgAlpha < 0.9 && ((isLinearGradient && clipOk) || tintedSolid)) {
      muted.push(candidate)
      continue
    }

    if (style.backgroundImage !== 'none') continue
    // A filter keeps the three colours apart only as a grey; a tinted layer stays as it was.
    if (!parts || Math.max(...parts) - Math.min(...parts) > 0.02) continue
    if (bgAlpha > 0.004 && bgAlpha < 0.9) filterLayers.push({ value: (parts[0]! + parts[1]! + parts[2]!) / 3, alpha: bgAlpha })
  }

  let keep = 1, added = 0
  for (const { value, alpha } of filterLayers) { keep *= 1 - alpha; added = added * (1 - alpha) + value * alpha }
  let filter: string | null = null
  if (keep <= 0.996) {
    // contrast(k) is k x colour + (1 - k) / 2; together with brightness(s) that is the line above, for every grey.
    const contrast = 1 + 2 * added / keep
    filter = `brightness(${(1 / (keep * contrast)).toFixed(5)}) contrast(${contrast.toFixed(5)})`
  }
  return { filter, muted }
}

/** The filter that takes the layers out again: shown = keep x video + added, so video = (shown - added) / keep. Null without layers. */
export function withoutLayersFilter(video: Element): string | null {
  return withoutLayersPlan(video).filter
}
