// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A live region the kernel cuts out of the screen already holds the see-through layer the page lays over the video (a dark one
// under a title, the one behind a cookie window), and the mirrored page draws that layer again above the video.
// Clearing the cover's background over the video rect avoids double-applying the cover with zero CSS filter or animation on
// the playing <video> (row 2226); when a cover cannot be cleared cleanly (for example it transitions background-color or has an
// inline !important background), a minimal filter on the video takes its share out instead.
// The same layers count as for the kernel's stills (layersOver in kernel-browser-mirror2-observer.mjs).
import { ancestorClipRect, dropLayersFilter, putLayersFilter, translation } from './browser-mirror2-region-composite.js'

interface MatchedLayer {
  readonly element: Element
  readonly style: CSSStyleDeclaration
  readonly box: DOMRect
  readonly bg: string
  readonly value: number
  readonly alpha: number
  readonly left: number
  readonly top: number
  readonly right: number
  readonly bottom: number
  readonly exactBox: boolean
  readonly hasBgTransition: boolean
}

interface HoleEntry {
  readonly owner: object
  readonly element: HTMLElement
  readonly root: Document | ShadowRoot
  readonly id: number
  readonly css: string
}

const LAYER_STYLE_ATTR = 'data-chariox-region-layers'
const LAYER_HOLE_ATTR = 'data-chariox-layer-hole'
const COLOUR = /^rgba?\(([\d.]+), ([\d.]+), ([\d.]+)(?:, ([\d.]+))?\)$/
const WIDE = /^color\(srgb ([\d.]+) ([\d.]+) ([\d.]+)(?: \/ ([\d.]+))?\)$/

let nextHoleId = 1
const rootHoles = new WeakMap<Document | ShadowRoot, Map<number, HoleEntry>>()
const ownerHoles = new WeakMap<object, HoleEntry[]>()
const elementOwner = new WeakMap<Element, object>()

const styleOf = (at: Element): CSSStyleDeclaration => (at.ownerDocument.defaultView ?? window).getComputedStyle(at)
const level = (style: CSSStyleDeclaration): number => style.position === 'static' ? 0 : Number(style.zIndex) || 0

const hasBgTransition = (style: CSSStyleDeclaration): boolean => {
  const rawDurations = style.transitionDuration ?? ''
  if (rawDurations) {
    const durations = rawDurations.split(',').map(part => parseFloat(part.trim()) || 0)
    if (!durations.some(duration => duration > 0)) return false
    const props = (style.transitionProperty || 'all').split(',').map(part => part.trim().toLowerCase())
    return props.some((prop, index) => {
      const duration = durations[index % durations.length] ?? 0
      return duration > 0 && (prop === 'all' || prop === 'background' || prop === 'background-color')
    })
  }
  const shorthand = (style.transition ?? '').toLowerCase()
  if (!shorthand || shorthand === 'none') return false
  return shorthand.split(',').some(part => {
    const tokens = part.trim().split(/\s+/)
    const hasNonZeroTime = tokens.some(token => /^\d*\.?\d+m?s$/.test(token) && parseFloat(token) > 0)
    if (!hasNonZeroTime) return false
    const prop = tokens.find(token => !/^\d*\.?\d+m?s$/.test(token) && !/^(?:ease|ease-in|ease-out|ease-in-out|linear|step-start|step-end|cubic-bezier|steps)/.test(token)) ?? 'all'
    return prop === 'all' || prop === 'background' || prop === 'background-color'
  })
}

const cssZoom = (element: Element): number => {
  const direct = (element as HTMLElement & { currentCSSZoom?: number }).currentCSSZoom
  if (typeof direct === 'number' && Number.isFinite(direct) && direct > 0) return direct
  const raw = parseFloat(styleOf(element).zoom ?? '')
  return Number.isFinite(raw) && raw > 0 ? raw : 1
}

const isTransparentBg = (value: string): boolean => {
  const trimmed = value.trim().toLowerCase()
  if (trimmed === 'transparent' || trimmed === '') return true
  const plain = COLOUR.exec(trimmed)
  if (plain) return Number(plain[4] ?? 1) <= 0.001
  const wide = WIDE.exec(trimmed)
  if (wide) return Number(wide[4] ?? 1) <= 0.001
  return false
}

/** The even grey see-through layers over all of `video` that shows, lowest first. */
function layersOver(video: Element): MatchedLayer[] {
  const view = video.ownerDocument.defaultView, own = video.getBoundingClientRect(), root = video.getRootNode() as Document | ShadowRoot
  if (!view || typeof root.elementsFromPoint !== 'function') return []
  // What its frame in the page cuts off does not show, and a layer in that frame does not reach there.
  const clip = ancestorClipRect(video, view.frameElement?.ownerDocument ?? video.ownerDocument)
  const left = Math.max(0, own.left, clip?.left ?? 0), top = Math.max(0, own.top, clip?.top ?? 0)
  const right = Math.min(view.innerWidth, own.right, clip?.right ?? Infinity), bottom = Math.min(view.innerHeight, own.bottom, clip?.bottom ?? Infinity)
  if (!(right - left > 2 && bottom - top > 2)) return []
  const layer = (at: Element): MatchedLayer | null => {
    const style = styleOf(at), box = at.getBoundingClientRect()
    if (style.visibility !== 'visible' || (style.backgroundImage && style.backgroundImage !== 'none') || box.left > left + 0.5 || box.top > top + 0.5 || box.right < right - 0.5 || box.bottom < bottom - 0.5 ||
      parseFloat(style.borderTopLeftRadius) || parseFloat(style.borderTopRightRadius) || parseFloat(style.borderBottomLeftRadius) || parseFloat(style.borderBottomRightRadius)) return null
    const bg = style.backgroundColor
    const plain = COLOUR.exec(bg), wide = plain ? null : WIDE.exec(bg)
    const parts = plain?.slice(1, 4).map(v => Number(v) / 255) ?? wide?.slice(1, 4).map(Number)
    // A filter keeps the three colours apart only as a grey; a tinted layer stays as it was.
    if (!parts || Math.max(...parts) - Math.min(...parts) > 0.02) return null
    let alpha = Number((plain ?? wide)?.[4] ?? 1)
    for (let up: Element | null = at; up && !up.contains(video); up = up.parentElement) {
      const outer = styleOf(up)
      if ((outer.filter && outer.filter !== 'none') || (outer.mixBlendMode && outer.mixBlendMode !== 'normal') || (outer.clipPath && outer.clipPath !== 'none') || (outer.maskImage && outer.maskImage !== 'none') || (outer.transform && !translation(outer.transform))) return null
      alpha *= Number(outer.opacity || '1')
    }
    if (!(alpha > 0.004 && alpha < 0.9)) return null
    const exactBox = Math.abs(box.left - left) <= 1 && Math.abs(box.top - top) <= 1 && Math.abs(box.right - right) <= 1 && Math.abs(box.bottom - bottom) <= 1
    return {
      element: at,
      style,
      box,
      bg,
      value: (parts[0]! + parts[1]! + parts[2]!) / 3,
      alpha,
      left,
      top,
      right,
      bottom,
      exactBox,
      hasBgTransition: hasBgTransition(style),
    }
  }
  // Layers that take no pointer are not in a hit test: a positioned box that comes after the video and is not below it.
  const found: Element[] = []
  let at: Element | null = video
  for (let depth = 0, base = 0; at && depth < 8; depth += 1, at = at.parentElement) {
    // The video stands at its own level until a box above it orders its content by itself.
    const own = styleOf(at)
    if (at === video || own.position !== 'static' && own.zIndex !== 'auto' || own.position === 'fixed' || own.position === 'sticky' || Number(own.opacity || '1') < 1 || (own.transform && own.transform !== 'none') || own.isolation === 'isolate') base = level(own)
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
  return found.map(layer).filter(one => one !== null)
}

function filterFromLayers(layers: readonly Pick<MatchedLayer, 'value' | 'alpha'>[]): string | null {
  let keep = 1, added = 0
  for (const { value, alpha } of layers) { keep *= 1 - alpha; added = added * (1 - alpha) + value * alpha }
  if (keep > 0.996) return null
  // contrast(k) is k x colour + (1 - k) / 2; together with brightness(s) that is the line above, for every grey.
  const contrast = 1 + 2 * added / keep
  const brightness = 1 / (keep * contrast)
  const parts: string[] = []
  if (Math.abs(brightness - 1) >= 1e-4) parts.push(`brightness(${brightness.toFixed(5)})`)
  if (Math.abs(contrast - 1) >= 1e-4) parts.push(`contrast(${contrast.toFixed(5)})`)
  return parts.length > 0 ? parts.join(' ') : null
}

function inspectTrueLayersOver(video: Element): MatchedLayer[] {
  const root = video.getRootNode() as Document | ShadowRoot
  const active = rootHoles.get(root)
  const hidden: HoleEntry[] = []
  if (active) {
    for (const entry of active.values()) {
      if (entry.element.hasAttribute(LAYER_HOLE_ATTR)) {
        entry.element.removeAttribute(LAYER_HOLE_ATTR)
        hidden.push(entry)
      }
    }
  }
  try {
    return layersOver(video)
  } finally {
    for (const entry of hidden) entry.element.setAttribute(LAYER_HOLE_ATTR, String(entry.id))
  }
}

/** The filter that takes the layers out again: shown = keep x video + added, so video = (shown - added) / keep. Null without layers. */
export function withoutLayersFilter(video: Element): string | null {
  return filterFromLayers(inspectTrueLayersOver(video))
}

function hostForRoot(root: Document | ShadowRoot): Element | ShadowRoot | null {
  return root.nodeType === 9 ? (root as Document).documentElement : root as ShadowRoot
}

function writeRootStyle(root: Document | ShadowRoot): void {
  const map = rootHoles.get(root)
  if (map) {
    for (const [id, entry] of map) {
      if (!entry.element.isConnected) {
        map.delete(id)
        if (elementOwner.get(entry.element) === entry.owner) elementOwner.delete(entry.element)
      }
    }
  }
  const host = hostForRoot(root)
  if (!host || typeof host.querySelector !== 'function') return
  const existing = host.querySelector<HTMLStyleElement>(`:scope > style[${LAYER_STYLE_ATTR}]`)
  if (!map || map.size === 0) {
    if (existing) existing.textContent = ''
    return
  }
  const css = [...map.values()].map(entry => entry.css).join('\n')
  if (existing) {
    if (existing.textContent !== css) existing.textContent = css
    return
  }
  const doc = root.nodeType === 9 ? root as Document : (root as ShadowRoot).ownerDocument
  const style = doc.createElement('style')
  style.setAttribute(LAYER_STYLE_ATTR, '')
  style.textContent = css
  host.append(style)
}

function holeCssRule(id: number, layer: MatchedLayer): string {
  const selector = `:is(#_#_#_,[${LAYER_HOLE_ATTR}="${id}"])`
  if (layer.exactBox) {
    return `${selector}{background-color:transparent!important}`
  }
  const bx = layer.box.left, by = layer.box.top, bw = layer.box.width, bh = layer.box.height
  const hx = Math.max(0, layer.left - bx), hy = Math.max(0, layer.top - by)
  const hx2 = Math.min(bw, layer.right - bx), hy2 = Math.min(bh, layer.bottom - by)
  const hh = Math.max(0, hy2 - hy)
  const strips: Array<{ pos: string; size: string }> = []
  if (hy > 0.5) strips.push({ pos: '0 0', size: `100% ${hy.toFixed(2)}px` })
  if (bh - hy2 > 0.5) strips.push({ pos: `0 ${hy2.toFixed(2)}px`, size: `100% ${(bh - hy2).toFixed(2)}px` })
  if (hx > 0.5 && hh > 0.5) strips.push({ pos: `0 ${hy.toFixed(2)}px`, size: `${hx.toFixed(2)}px ${hh.toFixed(2)}px` })
  if (bw - hx2 > 0.5 && hh > 0.5) strips.push({ pos: `${hx2.toFixed(2)}px ${hy.toFixed(2)}px`, size: `${(bw - hx2).toFixed(2)}px ${hh.toFixed(2)}px` })
  if (strips.length === 0) {
    return `${selector}{background-color:transparent!important}`
  }
  const bg = layer.bg
  const images = strips.map(() => `linear-gradient(${bg}, ${bg})`).join(',')
  const positions = strips.map(strip => strip.pos).join(',')
  const sizes = strips.map(strip => strip.size).join(',')
  return `${selector}{background-color:transparent!important;background-image:${images}!important;background-position:${positions}!important;background-size:${sizes}!important;background-repeat:no-repeat!important;background-origin:border-box!important;background-clip:border-box!important}`
}

function releaseOwnerHoles(owner: object): void {
  const previous = ownerHoles.get(owner)
  if (!previous || previous.length === 0) return
  ownerHoles.delete(owner)
  const dirtyRoots = new Set<Document | ShadowRoot>()
  for (const entry of previous) {
    if (elementOwner.get(entry.element) === owner) {
      elementOwner.delete(entry.element)
      entry.element.removeAttribute(LAYER_HOLE_ATTR)
    }
    const map = rootHoles.get(entry.root)
    if (map?.delete(entry.id)) dirtyRoots.add(entry.root)
  }
  for (const root of dirtyRoots) writeRootStyle(root)
}

/** Removes any cover holes and video filter owned by `owner`. */
export function clearLayersOver(video: HTMLVideoElement, owner: object): void {
  releaseOwnerHoles(owner)
  dropLayersFilter(video, owner)
}

/**
 * Ensures see-through cover layers over `video` are not applied twice when `layered` is true.
 * Returns whether any larger-box background cutout is active (needing immediate update on scroll).
 */
export function syncLayersOver(video: HTMLVideoElement, owner: object, layered: boolean | undefined): boolean {
  if (!layered) {
    clearLayersOver(video, owner)
    return false
  }
  // Temporarily hide active hole attributes in this root while reading the page's true cover styles.
  const previous = ownerHoles.get(owner) ?? []
  const layers = inspectTrueLayersOver(video)
  if (layers.length === 0) {
    clearLayersOver(video, owner)
    return false
  }
  const canHoleAll = layers.every(layer => {
    if (!(layer.element.namespaceURI === 'http://www.w3.org/1999/xhtml') || layer.element.contains(video)) return false
    if (layer.hasBgTransition) return false
    const claimed = elementOwner.get(layer.element)
    if (claimed && claimed !== owner) return false
    if (!layer.exactBox && Math.abs(cssZoom(layer.element) - 1) > 1e-4) return false
    return true
  })

  if (!canHoleAll) {
    releaseOwnerHoles(owner)
    const css = filterFromLayers(layers)
    if (css) putLayersFilter(video, owner, css)
    else dropLayersFilter(video, owner)
    return false
  }

  // Reuse existing hole IDs per element when possible so steady re-checks skip unnecessary style churn.
  const prevByElement = new Map<Element, HoleEntry>()
  for (const entry of previous) prevByElement.set(entry.element, entry)

  const nextEntries: HoleEntry[] = []
  const dirtyRoots = new Set<Document | ShadowRoot>()
  let hasCutout = false
  for (const layer of layers) {
    const el = layer.element as HTMLElement
    const root = el.getRootNode() as Document | ShadowRoot
    const old = prevByElement.get(el)
    const id = old && old.root === root ? old.id : nextHoleId++
    const css = holeCssRule(id, layer)
    if (!layer.exactBox) hasCutout = true
    nextEntries.push({ owner, element: el, root, id, css })
    prevByElement.delete(el)
    if (!old || old.css !== css || old.root !== root) dirtyRoots.add(root)
  }
  // Remove any previously holed elements that are no longer over the video.
  for (const stale of prevByElement.values()) {
    if (elementOwner.get(stale.element) === owner) {
      elementOwner.delete(stale.element)
      stale.element.removeAttribute(LAYER_HOLE_ATTR)
    }
    const map = rootHoles.get(stale.root)
    if (map?.delete(stale.id)) dirtyRoots.add(stale.root)
  }

  for (const entry of nextEntries) {
    elementOwner.set(entry.element, owner)
    entry.element.setAttribute(LAYER_HOLE_ATTR, String(entry.id))
    let map = rootHoles.get(entry.root)
    if (!map) { map = new Map(); rootHoles.set(entry.root, map) }
    map.set(entry.id, entry)
  }
  ownerHoles.set(owner, nextEntries)
  for (const root of dirtyRoots) writeRootStyle(root)

  // Verify the stylesheet override actually cleared each cover's background (inline !important would beat it).
  const applied = nextEntries.every(entry => isTransparentBg(styleOf(entry.element).backgroundColor))
  if (!applied) {
    releaseOwnerHoles(owner)
    const css = filterFromLayers(layers)
    if (css) putLayersFilter(video, owner, css)
    else dropLayersFilter(video, owner)
    return false
  }

  dropLayersFilter(video, owner)
  return hasCutout
}
