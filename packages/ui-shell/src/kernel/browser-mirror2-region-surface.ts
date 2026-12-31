// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { Mirror2RegionGeometry, Mirror2RegionSurface } from './browser-mirror2-regions.js'
import { FILM_BELOW_ATTRIBUTE, FILM_KEY_COLOUR, type FilmHole, type FilmSpot } from './browser-mirror2-film-below.js'
import {regionVideoWriter} from './browser-mirror2-region-video.js'
import {browserDisplayTiming} from '@chariox/kernel-transport/browser-room-display-timing'
import { withoutLayersFilter } from './browser-mirror2-region-layers.js'
import { ancestorClipRect, dropLayersFilter, putLayersFilter, rootRect, type RegionClipBounds } from './browser-mirror2-region-composite.js'
import { keepTileInkLayout, paddingOrigin, registerTileInkPositionGuard, tileInkSlot } from './browser-mirror2-tile-ink.js'

// A composited patch that just closed keeps its last frame for a moment: a retire and reopen (a fade, a scroll, a
// moved box) must not flash the bare placeholder.
const HOLD_MS = 1500
const MAX_INPLACE_VIDEO_HOLDS = 8
const INPLACE_BG_PROPS = ['background-image', 'background-repeat', 'background-origin', 'background-clip', 'background-position', 'background-size'] as const
type SavedBgProp = { value: string; priority: string }
type SavedBackground = Record<typeof INPLACE_BG_PROPS[number], SavedBgProp>
type InPlaceHold = { url: string; box: { x: number; y: number; width: number; height: number }; saved: SavedBackground }
const held = new WeakMap<Element, {node: HTMLElement; timer?: ReturnType<typeof setTimeout>; cleanup?: () => void}>()
const inPlaceHeld = new Map<HTMLElement, InPlaceHold>()
const patchMeta = new WeakMap<HTMLElement, { element: Element; owner: Document; place?: () => void }>()
const fullscreenSyncHooks = new WeakMap<Document, Set<() => void>>()
const registerFullscreenSync = (doc: Document, fn: () => void): (() => void) => {
  let set = fullscreenSyncHooks.get(doc)
  if (!set) { set = new Set(); fullscreenSyncHooks.set(doc, set) }
  set.add(fn)
  return () => {
    set!.delete(fn)
    if (set!.size === 0) fullscreenSyncHooks.delete(doc)
  }
}
const notifyFullscreenHooks = (doc: Document) => {
  const set = fullscreenSyncHooks.get(doc)
  if (!set || set.size === 0) return
  for (const fn of [...set]) fn()
}
const layersSyncHooks = new WeakMap<Document, Set<() => void>>()
const registerLayersSync = (doc: Document, fn: () => void): (() => void) => {
  let set = layersSyncHooks.get(doc)
  if (!set) { set = new Set(); layersSyncHooks.set(doc, set) }
  set.add(fn)
  return () => {
    set!.delete(fn)
    if (set!.size === 0) layersSyncHooks.delete(doc)
  }
}
export const syncRegionLayers = (doc: Document): void => {
  const set = layersSyncHooks.get(doc)
  if (!set || set.size === 0) return
  for (const fn of [...set]) fn()
}
const readSavedBackground = (style: CSSStyleDeclaration): SavedBackground => ({
  'background-image': { value: style.getPropertyValue('background-image'), priority: style.getPropertyPriority('background-image') },
  'background-repeat': { value: style.getPropertyValue('background-repeat'), priority: style.getPropertyPriority('background-repeat') },
  'background-origin': { value: style.getPropertyValue('background-origin'), priority: style.getPropertyPriority('background-origin') },
  'background-clip': { value: style.getPropertyValue('background-clip'), priority: style.getPropertyPriority('background-clip') },
  'background-position': { value: style.getPropertyValue('background-position'), priority: style.getPropertyPriority('background-position') },
  'background-size': { value: style.getPropertyValue('background-size'), priority: style.getPropertyPriority('background-size') },
})
const applyInPlaceHoldStyle = (element: HTMLElement, entry: InPlaceHold): void => {
  const style = element.style
  if (!style?.setProperty) return
  const [padLeft, padTop] = paddingOrigin(element)
  const bx = entry.box.x - padLeft, by = entry.box.y - padTop
  const savedBg = entry.saved['background-image'].value.trim()
  const hasUnder = Boolean(savedBg) && savedBg.toLowerCase() !== 'none'
  if (hasUnder) {
    style.setProperty('background-image', `url("${entry.url}"), ${savedBg}`, 'important')
    style.setProperty('background-repeat', `no-repeat, ${entry.saved['background-repeat'].value || 'no-repeat'}`, 'important')
    style.setProperty('background-origin', `padding-box, ${entry.saved['background-origin'].value || 'padding-box'}`, 'important')
    style.setProperty('background-clip', `border-box, ${entry.saved['background-clip'].value || 'border-box'}`, 'important')
    style.setProperty('background-position', `${bx}px ${by}px, ${entry.saved['background-position'].value || '0% 0%'}`, 'important')
    style.setProperty('background-size', `${entry.box.width}px ${entry.box.height}px, ${entry.saved['background-size'].value || 'auto'}`, 'important')
  } else {
    style.setProperty('background-image', `url("${entry.url}")`, 'important')
    style.setProperty('background-repeat', 'no-repeat', 'important')
    style.setProperty('background-origin', 'padding-box', 'important')
    style.setProperty('background-clip', 'border-box', 'important')
    style.setProperty('background-position', `${bx}px ${by}px`, 'important')
    style.setProperty('background-size', `${entry.box.width}px ${entry.box.height}px`, 'important')
  }
  element.dataset.charioxVideoHeld = '1'
}
const releaseInPlaceHold = (element: Element): void => {
  const target = element as HTMLElement
  const entry = inPlaceHeld.get(target)
  if (!entry) return
  inPlaceHeld.delete(target)
  const style = target.style
  if (style?.setProperty) {
    for (const prop of INPLACE_BG_PROPS) {
      const prev = entry.saved[prop]
      if (prev.value) style.setProperty(prop, prev.value, prev.priority)
      else style.removeProperty(prop)
    }
  }
  delete target.dataset.charioxVideoHeld
}
const setInPlaceHold = (element: HTMLElement, url: string, box: { x: number; y: number; width: number; height: number }): void => {
  for (const cand of [...inPlaceHeld.keys()]) {
    if (cand !== element && !cand.isConnected) releaseInPlaceHold(cand)
  }
  const existing = inPlaceHeld.get(element)
  const saved = existing ? existing.saved : readSavedBackground(element.style)
  const entry: InPlaceHold = { url, box, saved }
  inPlaceHeld.delete(element)
  inPlaceHeld.set(element, entry)
  while (inPlaceHeld.size > MAX_INPLACE_VIDEO_HOLDS) {
    let victim: HTMLElement | undefined
    for (const cand of inPlaceHeld.keys()) {
      if (cand !== element) { victim = cand; break }
    }
    if (!victim) break
    releaseInPlaceHold(victim)
  }
  applyInPlaceHoldStyle(element, entry)
}
const releaseOverlayPatch = (element: Element) => { const old = held.get(element); if (!old) return; held.delete(element); clearTimeout(old.timer); old.cleanup?.(); old.node.remove() }
export const releasePatch = (element: Element) => { releaseOverlayPatch(element); releaseInPlaceHold(element) }
const release = releasePatch

// Row 2842: paint a cropped region frame with integer-snapped seams and edge-clamp only narrow H.264
// even-dimension rounding margins (<= 2 CSS px) so padded opaque video frames never expose 1-2 px black bars
// while larger off-crop margins are never smeared into streaks.
function paintClampedCrop(
  context: CanvasRenderingContext2D,
  input: CanvasImageSource,
  srcW: number,
  srcH: number,
  dx: number,
  dy: number,
  dw: number,
  dh: number,
  w: number,
  h: number,
  scale: number,
  clampEdges: boolean,
): void {
  context.clearRect(0, 0, w, h)
  context.drawImage(input, dx, dy, dw, dh)
  if (!clampEdges || !(srcW > 0 && srcH > 0)) return
  const maxClamp = Math.ceil(2 * scale)
  const rightGap = w - (dx + dw)
  const bottomGap = h - (dy + dh)
  const topClamp = dy > 0 && dy <= maxClamp ? dy : 0
  const bottomClamp = bottomGap > 0 && bottomGap <= maxClamp ? bottomGap : 0
  const leftClamp = dx > 0 && dx <= maxClamp ? dx : 0
  const rightClamp = rightGap > 0 && rightGap <= maxClamp ? rightGap : 0
  if (topClamp > 0) context.drawImage(input, 0, 0, srcW, 1, dx, 0, dw, topClamp)
  if (bottomClamp > 0) context.drawImage(input, 0, srcH - 1, srcW, 1, dx, dy + dh, dw, bottomClamp)
  if (leftClamp > 0) context.drawImage(input, 0, 0, 1, srcH, 0, dy, leftClamp, dh)
  if (rightClamp > 0) context.drawImage(input, srcW - 1, 0, 1, srcH, dx + dw, dy, rightClamp, dh)
  if (leftClamp > 0 && topClamp > 0) context.drawImage(input, 0, 0, 1, 1, 0, 0, leftClamp, topClamp)
  if (rightClamp > 0 && topClamp > 0) context.drawImage(input, srcW - 1, 0, 1, 1, dx + dw, 0, rightClamp, topClamp)
  if (leftClamp > 0 && bottomClamp > 0) context.drawImage(input, 0, srcH - 1, 1, 1, 0, dy + dh, leftClamp, bottomClamp)
  if (rightClamp > 0 && bottomClamp > 0) context.drawImage(input, srcW - 1, srcH - 1, 1, 1, dx + dw, dy + dh, rightClamp, bottomClamp)
}

const isScrollPinnedBackdrop = (element: Element): boolean => {
  const view = element.ownerDocument?.defaultView
  if (!view?.getComputedStyle) return false
  for (let cur: Element | null = element, depth = 0; cur && depth < 16; depth++) {
    const pos = view.getComputedStyle(cur).position
    if (pos === 'fixed' || (pos === 'sticky' && element.localName !== 'video')) return true
    const root = cur.getRootNode?.() as (Node & { host?: Element }) | undefined
    cur = cur.parentElement ?? (root?.nodeType === 11 ? root.host ?? null : null)
  }
  return false
}

const isComposedInside = (ancestor: Element, node: Element): boolean => {
  for (let cur: Element | null = node, depth = 0; cur && depth < 64; depth++) {
    if (cur === ancestor) return true
    const root = cur.getRootNode?.() as (Node & { host?: Element }) | undefined
    cur = cur.parentElement ?? (root?.nodeType === 11 ? root.host ?? null : null)
  }
  return false
}

// Row 2423: true when an active mirrored [chariox-fullscreen] element in this document (or an enclosing
// shadow root / iframe document) covers `element` without containing it.
const coveredByFullscreen = (element: Element, owner: Document): boolean => {
  let cur: Element | null = element
  for (let hop = 0; cur && hop < 16; hop++) {
    const doc: Document | null = cur.ownerDocument
    if (!doc || doc === owner) break
    let atInDoc: Element = cur
    for (let depth = 0; depth < 16; depth++) {
      const root = atInDoc.getRootNode?.() as (Node & { host?: Element; querySelector?: (sel: string) => Element | null }) | undefined
      if (!root || root.nodeType !== 11 || !root.host) break
      const shadowFs = root.querySelector?.('[chariox-fullscreen]')
      if (shadowFs && !isComposedInside(shadowFs, atInDoc)) return true
      atInDoc = root.host
    }
    const docFs = doc.querySelector?.('[chariox-fullscreen]')
    if (docFs && docFs !== doc.documentElement && !isComposedInside(docFs, atInDoc)) return true
    const frame: Element | null | undefined = doc.defaultView?.frameElement
    cur = frame && frame.ownerDocument !== owner ? frame : null
  }
  return false
}

const overlayClipPath = (x: number, y: number, width: number, height: number, bounds: RegionClipBounds | undefined): { css: string; visible: boolean } => {
  if (!bounds) return { css: '', visible: true }
  const t = Math.max(0, bounds.top - y)
  const l = Math.max(0, bounds.left - x)
  const b = Math.max(0, (y + height) - bounds.bottom)
  const r = Math.max(0, (x + width) - bounds.right)
  if (t + b >= height - 0.5 || l + r >= width - 0.5) return { css: 'inset(100%)', visible: false }
  if (t <= 0.5 && r <= 0.5 && b <= 0.5 && l <= 0.5) return { css: '', visible: true }
  return { css: `inset(${t.toFixed(2)}px ${r.toFixed(2)}px ${b.toFixed(2)}px ${l.toFixed(2)}px)`, visible: true }
}

const watchOverlayMovement = (element: Element, rootDoc: Document, owner: Document, onMove: () => void, observeResize: boolean, immediate = false): () => void => {
  const cleanups: Array<() => void> = []
  let rafId: number | undefined
  const rootView = rootDoc.defaultView ?? owner.defaultView
  // Layout signals (a load, a transition or animation end, a font, an ancestor's style) settle on the next frame.
  const coalesced = () => {
    if (rafId !== undefined) return
    const raf = rootView?.requestAnimationFrame?.bind(rootView) ?? owner.defaultView?.requestAnimationFrame?.bind(owner.defaultView) ?? globalThis.requestAnimationFrame
    if (typeof raf !== 'function') { onMove(); return }
    let pending = true
    const handle = raf(() => {
      pending = false
      rafId = undefined
      onMove()
    })
    if (pending) rafId = handle
  }
  const schedule = () => {
    if (immediate) onMove()
    coalesced()
  }
  const scrollTargets = new Set<EventTarget>([rootDoc])
  const docTargets = new Set<Document>([rootDoc])
  const resizeViews = new Set<Window>()
  if (rootDoc.defaultView) resizeViews.add(rootDoc.defaultView)
  for (let at: Element | null = element, depth = 0; at && depth < 64; depth++) {
    const nodeDoc: Document | null = at.ownerDocument
    if (nodeDoc) {
      scrollTargets.add(nodeDoc)
      docTargets.add(nodeDoc)
      if (nodeDoc.defaultView) resizeViews.add(nodeDoc.defaultView)
    }
    const root = at.getRootNode?.() as (Node & { host?: Element }) | undefined
    if (root?.nodeType === 11) scrollTargets.add(root)
    const frame: Element | null | undefined = nodeDoc?.defaultView?.frameElement
    at = at.assignedSlot ?? at.parentElement ?? (root?.nodeType === 11 ? root.host ?? null : null) ?? (frame && frame.ownerDocument !== owner ? frame : null)
  }
  for (const target of scrollTargets) {
    target.addEventListener?.('scroll', schedule, { capture: true, passive: true })
    cleanups.push(() => target.removeEventListener?.('scroll', schedule, true))
  }
  for (const view of resizeViews) {
    view.addEventListener?.('resize', schedule, { passive: true })
    cleanups.push(() => view.removeEventListener?.('resize', schedule))
  }
  if (observeResize) {
    for (const d of docTargets) {
      for (const type of ['load', 'transitionend', 'animationend'] as const) {
        d.addEventListener?.(type, coalesced, { capture: true, passive: true })
        cleanups.push(() => d.removeEventListener?.(type, coalesced, true))
      }
      d.fonts?.addEventListener?.('loadingdone', coalesced)
      cleanups.push(() => d.fonts?.removeEventListener?.('loadingdone', coalesced))
    }
    const RO = owner.defaultView?.ResizeObserver ?? globalThis.ResizeObserver
    if (typeof RO === 'function') {
      try {
        const ro = new RO(schedule)
        const targets = new Set<Element>([element])
        if (element.parentElement) targets.add(element.parentElement)
        for (let slot = element.assignedSlot, depth = 0; slot && depth < 16; slot = slot.assignedSlot, depth++) {
          if (slot.parentElement) targets.add(slot.parentElement)
        }
        for (const d of docTargets) {
          if (d.body) targets.add(d.body)
          if (d.documentElement) targets.add(d.documentElement)
        }
        for (const t of targets) { try { ro.observe(t) } catch { /* fake target */ } }
        cleanups.push(() => ro.disconnect())
      } catch { /* test fake element */ }
    }
    const MO = owner.defaultView?.MutationObserver ?? globalThis.MutationObserver
    if (typeof MO === 'function') {
      try {
        const mo = new MO(coalesced)
        for (let at: Element | null = element, depth = 0; at && depth < 64; depth++) {
          try { mo.observe(at, { attributes: true, attributeFilter: ['style', 'class', 'hidden'] }) } catch { /* fake node */ }
          const root = at.getRootNode?.() as (Node & { host?: Element }) | undefined
          const frame: Element | null | undefined = at.ownerDocument?.defaultView?.frameElement
          at = at.assignedSlot ?? at.parentElement ?? (root?.nodeType === 11 ? root.host ?? null : null) ?? (frame && frame.ownerDocument !== owner ? frame : null)
        }
        cleanups.push(() => mo.disconnect())
      } catch { /* test fake element */ }
    }
  }
  return () => {
    if (rafId !== undefined) {
      const caf = rootView?.cancelAnimationFrame?.bind(rootView) ?? owner.defaultView?.cancelAnimationFrame?.bind(owner.defaultView) ?? globalThis.cancelAnimationFrame
      caf?.(rafId)
      rafId = undefined
    }
    for (const fn of cleanups) fn()
  }
}
// Elements whose child video needs a positioned containing block, and for those the author's `position` we
// overrode (to restore).
const active = new WeakSet<Element>()
type ClippedVideoEntry = { width: number; height: number; byViewport: boolean }
const clippedVideo = new WeakMap<Element, ClippedVideoEntry>()
const isViewportClipped = (element: Element, doc: Document): { rect: DOMRect | null; clipped: boolean } => {
  const rect = element.getBoundingClientRect?.() ?? null
  if (!rect) return { rect: null, clipped: false }
  const view = doc.defaultView
  const vw = view?.innerWidth, vh = view?.innerHeight
  const rx = rect.left ?? rect.x
  const ry = rect.top ?? rect.y
  const rr = rect.right ?? rx + rect.width
  const rb = rect.bottom ?? ry + rect.height
  const clipped = rx < 0 || ry < 0 || (Number.isFinite(vw) && rr > vw!) || (Number.isFinite(vh) && rb > vh!)
  return { rect, clipped }
}
const positioned = new WeakMap<Element, { value: string; priority: string }>()
const position = (element: HTMLElement) => {
  positioned.set(element, { value: element.style.getPropertyValue('position'), priority: element.style.getPropertyPriority('position') })
  element.style.setProperty('position', 'relative', 'important')
}
/** After the element's inline style was replaced or removed: the surface's positioning requirement stands (or is no longer needed). */
export const keepRegionSurfaceLayout = (element: HTMLElement) => {
  const heldInPlace = inPlaceHeld.get(element)
  if (heldInPlace) {
    if (!element.isConnected) {
      releaseInPlaceHold(element)
    } else {
      const curBg = element.style?.getPropertyValue?.('background-image') ?? ''
      if (!curBg.includes(heldInPlace.url)) {
        heldInPlace.saved = readSavedBackground(element.style)
        applyInPlaceHoldStyle(element, heldInPlace)
      }
    }
  }
  if (!active.has(element)) return
  if (element.ownerDocument.defaultView?.getComputedStyle(element).position !== 'static') positioned.delete(element)
  else position(element)
}
registerTileInkPositionGuard(keepRegionSurfaceLayout)
/**
 * The mirror runs no scripts, so Chromium gives every video, and every audio with `controls`, its own player, even with
 * controls=false. A mirrored media element shows the kernel's pixels, which already hold the page's controls: the viewer's
 * player would cover them and take input meant for the kernel. Every one the viewer shows (the page's, from its creation on,
 * and a surface's own video) hides it.
 */
export function hideViewerControls(media: Element): void {
  if (media.querySelector(':scope > style[data-chariox-region-controls]')) return
  const style = media.ownerDocument.createElement('style')
  style.setAttribute('data-chariox-region-controls', '')
  style.textContent = 'video::-webkit-media-controls,audio::-webkit-media-controls{display:none!important}'
  media.append(style)
}
/** The viewer's own nodes in a mirrored container (a composited patch, its held frame): not page children. */
export const isRegionOverlay = (node: Node) => (node as Element).hasAttribute?.('data-chariox-region-video') === true || (node as Element).hasAttribute?.('data-chariox-region-held') === true || (node as Element).hasAttribute?.('data-chariox-region-backdrop') === true
const PATCH_STYLE_ENTRIES: ReadonlyArray<readonly [string, string]> = [
  ['all', 'initial'],
  ['position', 'absolute'],
  ['z-index', '2147483647'],
  ['pointer-events', 'none'],
  ['max-width', 'none'],
  ['max-height', 'none'],
  ['contain', 'strict'],
  ['will-change', 'transform'],
]
// A root patch is a child of `documentElement`; when `<html>` has CSS `zoom`, Chromium multiplies
// the patch's CSS geometry by that zoom, so viewport-space coordinates/sizes divide by it first.
const patchZoom = (root: HTMLElement, view: Window): number => {
  const direct = (root as HTMLElement & { currentCSSZoom?: number }).currentCSSZoom
  if (typeof direct === 'number' && Number.isFinite(direct) && direct > 0) return direct
  const raw = parseFloat(view.getComputedStyle?.(root)?.zoom ?? '')
  return Number.isFinite(raw) && raw > 0 ? raw : 1
}
type PatchBox = { x: number; y: number; width: number; height: number; docX: number; docY: number; zoom: number; clipPath: string; shown: boolean; key: string }
/** Where a root patch of this viewport rectangle goes, cut to what `element`'s ancestors show; `shown` is false off-screen or fully clipped. */
const patchBox = (element: Element, owner: Document, root: HTMLElement, view: Window, x: number, y: number, width: number, height: number): PatchBox => {
  const zoom = patchZoom(root, view), bounds = ancestorClipRect(element, owner)
  // The clip is cut in the patch's own (html-zoomed) CSS space, like its box.
  const cut = overlayClipPath(x / zoom, y / zoom, width / zoom, height / zoom, bounds && { left: bounds.left / zoom, top: bounds.top / zoom, right: bounds.right / zoom, bottom: bounds.bottom / zoom })
  const offViewport = view.innerWidth > 0 && view.innerHeight > 0 && (x + width <= 0 || x >= view.innerWidth || y + height <= 0 || y >= view.innerHeight)
  const docX = x + view.scrollX, docY = y + view.scrollY
  // Keyed by document position: a patch scrolls with the page on the compositor, so a scroll alone writes no style and reads no layout.
  const key = `${Math.round(docX * 100)},${Math.round(docY * 100)},${width},${height},${zoom},${cut.css}`
  return { x, y, width, height, docX, docY, zoom, clipPath: cut.css, shown: cut.visible && !offViewport, key }
}
const MASK_PROPS = ['mask-image', '-webkit-mask-image', 'mask-size', '-webkit-mask-size', 'mask-position', '-webkit-mask-position', 'mask-repeat', '-webkit-mask-repeat', 'mask-origin', 'mask-clip', 'mask-composite', 'mask-mode'] as const
const syncOverlayMask = (video: HTMLVideoElement, element: Element, apply: boolean): void => {
  if (!apply) {
    for (const prop of MASK_PROPS) video.style.removeProperty(prop)
    return
  }
  const style = element.ownerDocument?.defaultView?.getComputedStyle?.(element)
  if (!style) return
  const mask = style.getPropertyValue('mask-image') || style.getPropertyValue('-webkit-mask-image')
  if (!mask || /^(?:none(?:\s*,\s*none)*)$/i.test(mask.trim())) {
    for (const prop of MASK_PROPS) video.style.removeProperty(prop)
    return
  }
  for (const prop of MASK_PROPS) {
    const val = style.getPropertyValue(prop)
    if (val) video.style.setProperty(prop, val, 'important')
    else video.style.removeProperty(prop)
  }
}
const writePatchBox = (patch: HTMLElement, { width, height, docX, docY, zoom, clipPath }: PatchBox): void => {
  patch.style.setProperty('width', `${width / zoom}px`, 'important'); patch.style.setProperty('height', `${height / zoom}px`, 'important')
  patch.style.setProperty('left', `${docX / zoom}px`, 'important'); patch.style.setProperty('top', `${docY / zoom}px`, 'important')
  if (clipPath) patch.style.setProperty('clip-path', clipPath, 'important')
  else patch.style.removeProperty('clip-path')
}
/** Moves a patch whose containing block is not the page's origin. In the top layer it always is, so nothing is measured there. */
const correctPatchBox = (patch: HTMLElement, { x, y, docX, docY, zoom }: PatchBox): void => {
  try { if (patch.matches?.(':popover-open')) return } catch { /* no top layer here */ }
  const at = patch.getBoundingClientRect()
  if (Math.abs(at.x - x) <= 0.5 && Math.abs(at.y - y) <= 0.5) return
  patch.style.setProperty('left', `${(docX + x - at.x) / zoom}px`, 'important'); patch.style.setProperty('top', `${(docY + y - at.y) / zoom}px`, 'important')
}
/**
 * Row 497: a root patch shows the kernel's composited pixels of its rect, so nothing of the mirrored page may paint over it.
 * A z-index lost to any page layer at the maximum (hCaptcha's challenge wrapper is 2147483647): the person saw the page's
 * once-a-second still under it instead of the video. The patch goes to the mirror document's top layer (a manual popover
 * the viewer opens: no script runs in the mirror); a later page popover or modal still stacks above it, as before. Its
 * backdrop is never shown and takes no input. Without the top layer, the maximum z-index stays.
 */
export const raisePatch = (node: HTMLElement) => {
  if (!node.isConnected || typeof node.showPopover !== 'function') return
  if (!node.hasAttribute('popover')) node.setAttribute('popover', 'manual')
  try { if (!node.matches(':popover-open')) node.showPopover() } catch { /* a document that refuses the top layer keeps the z-index */ }
}
/** Row 497: patches shown again after a page popover or modal entered the top layer, so they stay last in it.
 * Row 2423: patches whose target lies outside an active [chariox-fullscreen] element are hidden/released instead of raised over fullscreen. */
export const raisePatches = (doc: Document) => {
  notifyFullscreenHooks(doc)
  const nodes = doc.documentElement?.querySelectorAll<HTMLElement>(':scope > [data-chariox-region-video][popover], :scope > [data-chariox-region-held][popover]')
  if (!nodes) return
  for (let i = 0; i < nodes.length; i += 1) {
    const node = nodes[i]!
    const meta = patchMeta.get(node)
    if (meta && coveredByFullscreen(meta.element, meta.owner)) {
      if (node.hasAttribute('data-chariox-region-held')) {
        releasePatch(meta.element)
      } else if (meta.place) {
        meta.place()
      }
      continue
    }
    try { if (node.matches(':popover-open')) node.hidePopover() } catch { /* not in the top layer */ }
    raisePatch(node)
  }
}
/** Row 2423: reconcile root region overlays, film holes, and drop stale held snapshots when leaving fullscreen. */
export const syncFullscreenPatches = (doc: Document) => {
  notifyFullscreenHooks(doc)
  const nodes = doc.documentElement?.querySelectorAll<HTMLElement>(':scope > [data-chariox-region-video], :scope > [data-chariox-region-held]')
  if (!nodes) return
  for (let i = 0; i < nodes.length; i += 1) {
    const node = nodes[i]!
    const meta = patchMeta.get(node)
    if (!meta) continue
    if (node.hasAttribute('data-chariox-region-held')) {
      releasePatch(meta.element)
    } else if (meta.place) {
      meta.place()
    }
  }
}
const patchBackdrop = (doc: Document) => {
  const root = doc.documentElement
  if (typeof root?.querySelector !== 'function' || root.querySelector(':scope > style[data-chariox-region-backdrop]')) return
  const style = doc.createElement('style')
  style.setAttribute('data-chariox-region-backdrop', '')
  style.textContent = '[data-chariox-region-video]::backdrop,[data-chariox-region-held]::backdrop{display:none!important;pointer-events:none!important}'
  root.append(style)
}
// Match the kernel's inward-even crop rule (kernel-browser-screencast-region.mjs / kernel-browser-display-regions.mjs):
// an unclipped region at capture scale `s` (native `g.scale` or headless/Mac 1x motion) rounds its origin inward by
// < 1/s CSS px and rounds the remaining width/height down to an even pixel count. That codec rounding is not a clip.
const matchesInwardAxis = (offset: number, admitted: number, slotDim: number, captureScale: number): boolean => {
  if (!(offset >= 0 && offset < 1 / captureScale - 1e-9)) return false
  const expected = (2 * Math.floor(Math.floor((slotDim - offset) * captureScale + 1e-9) / 2)) / captureScale
  return expected >= 2 / captureScale && Math.abs(admitted - expected) < 1e-6
}
const fitsUnclippedVideo = (g: Mirror2RegionGeometry, slotWidth: number, slotHeight: number): boolean => {
  const scales = g.scale > 1 ? [g.scale, 1] : [1]
  return scales.some(s =>
    matchesInwardAxis(g.x, g.width, slotWidth, s) &&
    matchesInwardAxis(g.y, g.height, slotHeight, s),
  )
}
/** This device's browser keeps the screen on for every playing video, and here it would for a page's canvas or advert too,
 * which are painted through one (row 1524). It listens for these two events; the pictures go on. Whether the page plays a
 * real video comes from the kernel (`useScreenWake`). */
function letScreenSleep(this: HTMLVideoElement): void {
  this.dispatchEvent(new (this.ownerDocument.defaultView ?? globalThis).Event('pause'))
}

/** Row 1363: how a point of this mirror document lies in the whole page of the window, or undefined where nobody can tell. */
const inWindow = (doc: Document): { x: number; y: number; scale: number; top: Window; docs: Document[]; outermost?: Element } | undefined => {
  let x = 0, y = 0, scale = 1, view = doc.defaultView, outermost: Element | undefined
  const docs = [doc]
  for (let hop = 0; view && hop < 16; hop++) {
    let frame: HTMLElement | null
    try { frame = view.frameElement as HTMLElement | null } catch { return undefined }
    if (!frame) return view.parent === view ? { x, y, scale, top: view, docs, outermost } : undefined
    const outer = frame.ownerDocument.defaultView, box = frame.getBoundingClientRect(), style = outer?.getComputedStyle(frame)
    const by = frame.offsetWidth > 0 ? box.width / frame.offsetWidth : 0
    if (!outer || !style || by <= 0 || Math.abs(box.height - frame.offsetHeight * by) > 1) return undefined
    x = box.x + (frame.clientLeft + (parseFloat(style.paddingLeft) || 0) + x) * by
    y = box.y + (frame.clientTop + (parseFloat(style.paddingTop) || 0) + y) * by
    scale *= by; view = outer; outermost = frame
    docs.push(outer.document)
  }
  return undefined
}
/** Row 1363: whether something painted lies over this place of the window: a menu, a sheet, the shade behind a dialog. Where
 * that is see-through it mixes with the hole's colour, and the screen program then shows a dark patch in place of the film. */
const coveredAt = (frame: Element, [x, y, width, height]: readonly [number, number, number, number]): boolean => {
  const doc = frame.ownerDocument, view = doc.defaultView
  if (!view || !doc.elementFromPoint) return false
  const below = new Set<Element>(), seen = new Set<Element>()
  for (let at: Element | null = frame; at; at = at.parentElement ?? (at.getRootNode() as ShadowRoot).host ?? null) below.add(at)
  const across = 8, down = 5
  for (let column = 0; column <= across; column++) for (let row = 0; row <= down; row++) {
    const hit = doc.elementFromPoint(x + 1 + (width - 2) * column / across, y + 1 + (height - 2) * row / down)
    if (!hit || seen.has(hit)) continue
    seen.add(hit)
    let painted = false
    for (let at: Element | null = hit; at && !below.has(at); at = at.parentElement) {
      const style = view.getComputedStyle(at)
      if (style.opacity === '0') { painted = false; break }
      painted ||= style.backgroundImage !== 'none' || !/^transparent$|[,/] 0\)$/.test(style.backgroundColor) || (style.backdropFilter || 'none') !== 'none'
    }
    if (painted) return true
  }
  return false
}
/** A window that puts no frame together for this long is not looked at either: its film may go. */
const NO_FRAME_MS = 800
/** From the last counted frame until a busy phone's glass surely shows it. */
const ON_GLASS_MS = 200
/**
 * Row 1363: the hole over a video's pixels, in the one colour the screen program leaves out. It is a root patch above the
 * video, because the film below already shows whatever the page paints over its video; the video keeps its last picture.
 */
const filmHole = (element: HTMLElement, owner: Document, video: () => HTMLVideoElement, shown: () => Mirror2RegionGeometry | undefined): FilmHole => {
  let node: HTMLElement | undefined, root: Element | undefined
  const where = (): { spot: FilmSpot; box: PatchBox; doc: Document; root: Element } | undefined => {
    const g = shown()
    if (!g || !element.isConnected || coveredByFullscreen(element, owner)) return undefined
    const r = rootRect(element, owner), view = r.doc.defaultView, at = inWindow(r.doc)
    if (!view || !at || !(r.width > 0 && r.height > 0)) return undefined
    // A page someone zoomed with two fingers lies elsewhere than its layout says.
    for (const { defaultView } of at.docs) if (Math.abs((defaultView?.visualViewport?.scale ?? 1) - 1) > 0.001) return undefined
    const x = r.x + g.x, y = r.y + g.y
    // Whole points of the screen, inwards: a half covered edge would be a mixed colour that hides the film.
    const dot = at.scale * at.top.devicePixelRatio
    const inwards = (start: number, length: number, origin: number): [number, number] => {
      const from = Math.ceil((start * at.scale + origin) * at.top.devicePixelRatio - 0.01), to = Math.floor(((start + length) * at.scale + origin) * at.top.devicePixelRatio + 0.01)
      return [(from - origin * at.top.devicePixelRatio) / dot, Math.max(0, to - from) / dot]
    }
    const [left, width] = inwards(x, g.width, at.x), [top, height] = inwards(y, g.height, at.y)
    const box = patchBox(element, owner, r.doc.documentElement, view, left, top, width, height)
    if (!box.shown || width <= 0 || height <= 0) return undefined
    const place: FilmSpot['place'] = [at.x + x * at.scale, at.y + y * at.scale, g.width * at.scale, g.height * at.scale]
    if (at.outermost && coveredAt(at.outermost, place)) return undefined
    return { box, doc: r.doc, root: at.top.document.documentElement, spot: { place, view: [at.top.innerWidth, at.top.innerHeight] } }
  }
  let gone = Promise.resolve()
  const close = () => {
    if (!node) return gone
    node.remove(); node = undefined
    root?.removeAttribute(FILM_BELOW_ATTRIBUTE); root = undefined
    // The frame without it is put together at once, but on a busy phone it reaches the glass well after the frames that
    // are counted here. A film that goes sooner leaves the hole dark; one that stays lies unseen below the closed page.
    return gone = new Promise<void>(resolve => {
      let frames = 3
      const timer = setTimeout(resolve, owner.hidden ? 120 : NO_FRAME_MS)
      const next = () => { if (--frames) owner.defaultView?.requestAnimationFrame(next); else { clearTimeout(timer); setTimeout(resolve, ON_GLASS_MS) } }
      owner.defaultView?.requestAnimationFrame(next)
    })
  }
  return {
    spot: () => where()?.spot,
    open() {
      void close()
      if (coveredByFullscreen(element, owner)) return
      const at = where()
      if (!at) return
      node = at.doc.createElement('div')
      for (const [name, value] of PATCH_STYLE_ENTRIES) node.style.setProperty(name, value, 'important')
      node.style.setProperty('forced-color-adjust', 'none', 'important')
      node.style.setProperty('background-color', FILM_KEY_COLOUR, 'important')
      node.setAttribute('data-chariox-region-video', '')
      patchMeta.set(node, { element, owner })
      writePatchBox(node, at.box)
      patchBackdrop(at.doc); at.doc.documentElement.append(node); raisePatch(node)
      correctPatchBox(node, at.box)
      root = at.root; root.setAttribute(FILM_BELOW_ATTRIBUTE, '')
    },
    close,
    painted: () => new Promise(resolve => {
      const media = video(), view = owner.defaultView
      let callback: number | undefined
      // One more frame of the window: the callback comes while that picture is being put together.
      const done = () => { clearTimeout(timer); if (callback !== undefined) media.cancelVideoFrameCallback?.(callback); resolve() }
      const timer = setTimeout(done, 120)
      callback = media.requestVideoFrameCallback?.(() => { callback = undefined; if (view) view.requestAnimationFrame(done); else done() })
    }),
    watch(moved, scrolls) {
      const root = rootRect(element, owner).doc, docs = inWindow(root)?.docs ?? [root]
      const inner = new Set<Document>(docs)
      for (let doc: Document | undefined = element.ownerDocument; doc && !inner.has(doc); doc = doc.defaultView?.frameElement?.ownerDocument) inner.add(doc)
      const offs = [watchOverlayMovement(element, root, owner, moved, true), registerFullscreenSync(root, moved)]
      const on = (target: EventTarget | null | undefined, type: string, heard: (event: Event) => void) => {
        target?.addEventListener(type, heard, { capture: true, passive: true })
        offs.push(() => target?.removeEventListener(type, heard, true))
      }
      // Only a scroll that carries the video along; a list beside it may roll on.
      const carries = (target: EventTarget | null) => {
        const node = target as Node | null
        if (!node || node.nodeType === 9 || node.contains(element)) return true
        for (let view = element.ownerDocument.defaultView; view?.frameElement; view = view.frameElement.ownerDocument.defaultView) if (node.contains(view.frameElement)) return true
        return (element.getRootNode() as ShadowRoot).host !== undefined && node.contains((element.getRootNode() as ShadowRoot).host)
      }
      for (const doc of inner) {
        on(doc, 'scroll', event => { if (carries(event.target)) scrolls() })
        on(doc, 'touchmove', scrolls); on(doc, 'wheel', scrolls); on(doc, 'visibilitychange', scrolls)
        on(doc.defaultView, 'resize', moved)
        on(doc.defaultView?.visualViewport, 'resize', moved); on(doc.defaultView?.visualViewport, 'scroll', moved)
      }
      // A menu opens with a press or a key and is there one frame later.
      const outermost = docs.at(-1), opens = () => { outermost?.defaultView?.requestAnimationFrame(() => moved()) }
      on(outermost, 'click', opens); on(outermost, 'keydown', opens)
      return () => { for (const off of offs) off() }
    },
  }
}

// the mirror forbids scripts. Chromium does not paint
// video nested in a canvas. Canvas pixels use the existing root patch, with
// input still hitting the original canvas; other opaque tags host their video.
// No scripts, page URLs or HTML enter the mirror; all pixels use the shared decoder.
export async function openMirror2RegionSurface(element: HTMLElement, size: [number, number], owner: Document, bind: (doc: Document, target: HTMLElement) => () => void, signal?: AbortSignal, composited = false): Promise<Mirror2RegionSurface> {
  if (signal?.aborted || !element.isConnected) throw Error('region surface retired')
  const [width, height] = size
  const maxSide = composited ? 16_777_216 : 4096
  if (!Number.isFinite(width) || width <= 0 || width > maxSide || !Number.isFinite(height) || height <= 0 || height > maxSide || !composited && width * height > 4_194_304) throw Error('opaque surface exceeds paint bounds')
  const driver = owner.createElement('canvas'), paint = owner.createElement('canvas'), doc = element.ownerDocument
  const originalVideo = element.localName === 'video' ? element as HTMLVideoElement : undefined
  const { rect: videoRect, clipped: clippedAtOpen } = originalVideo && !composited ? isViewportClipped(element, doc) : { rect: null, clipped: false }
  // Clear sticky fallback state once the video is back inside the viewport or resized (e.g. scroll-back or fullscreen).
  if (originalVideo && videoRect && !clippedAtOpen) {
    const prevClipped = clippedVideo.get(element)
    if (prevClipped && (prevClipped.byViewport || prevClipped.width !== width || prevClipped.height !== height)) clippedVideo.delete(element)
  }
  // Every non-composited <video> (both layered X11 and raw DirectVideoCapture) stays on `originalVideo`
  // in DOM stacking order — using worker-side OffscreenCanvas padding (`sinkSlotSize`) when clipped — so
  // sticky headers, popups, controls, subtitles, and cookie banners stay above the video even mid-scroll.
  const overlay = composited || element.localName === 'canvas'
  const iframe = element.localName === 'iframe' ? element as HTMLIFrameElement : undefined
  let video: HTMLVideoElement, stream: MediaStream | undefined, off = () => {}, closed = false
  let writer: ReturnType<typeof regionVideoWriter>
  let workerTrack: (MediaStreamTrack & { writable: WritableStream<VideoFrame> }) | undefined
  let workerCallback: number | undefined
  let workerLastTimestamp = 0
  let rejectFailure!: (error:Error)=>void
  const failed=new Promise<never>((_,reject)=>{rejectFailure=reject});void failed.catch(()=>{})
  let shadow: ShadowRoot | undefined
  const previous = originalVideo && !overlay ? { muted: originalVideo.muted, autoplay: originalVideo.autoplay, controls: originalVideo.controls } : undefined
  const previousRendering = originalVideo && !overlay && originalVideo.style?.getPropertyValue ? { value: originalVideo.style.getPropertyValue('image-rendering'), priority: originalVideo.style.getPropertyPriority('image-rendering') } : undefined
  let crispRendering = false
  const restoreImageRendering = (target: HTMLElement) => {
    if (!target.style?.setProperty) return
    if (previousRendering?.value) target.style.setProperty('image-rendering', previousRendering.value, previousRendering.priority)
    else target.style.removeProperty?.('image-rendering')
  }
  // Row 1097: when a lower-density exact lossless frame (e.g. 1x Linux capture) is displayed on a higher integer-DPR
  // viewer (e.g. DPR 2), bilinear filtering blurs sharp 1-px edges across all four subpixels. Use crisp integer
  // nearest-neighbor upscaling for settled exact frames, and keep smooth scaling during lossy motion video.
  const syncImageRendering = (exactFrame: boolean, scale: 1 | 2) => {
    if (!video.style?.setProperty) return
    const viewerDpr = video.ownerDocument?.defaultView?.devicePixelRatio ?? owner.defaultView?.devicePixelRatio ?? 1
    const wantCrisp = exactFrame && Number.isFinite(viewerDpr) && viewerDpr > scale && Math.abs(viewerDpr / scale - Math.round(viewerDpr / scale)) < 1e-6
    if (wantCrisp === crispRendering) return
    crispRendering = wantCrisp
    if (wantCrisp) video.style.setProperty('image-rendering', 'pixelated', 'important')
    else restoreImageRendering(video)
  }
  // Inside the page the mirrored layers above the video are drawn over it again: a picture that already holds them loses their share.
  let layersAt = -Infinity, layersTimer: ReturnType<typeof setTimeout> | undefined
  let lastLayered = false, layersSyncDoc: Document | undefined, layersSyncOff = () => {}
  const takeLayersOut = (layered: boolean | undefined) => {
    if (closed || overlay || !originalVideo?.style?.getPropertyValue) return
    clearTimeout(layersTimer); layersTimer = undefined
    lastLayered = Boolean(layered)
    if (!lastLayered) {
      layersSyncOff(); layersSyncOff = () => {}; layersSyncDoc = undefined
      applyLayers(false)
      return
    }
    const doc = originalVideo.ownerDocument
    if (doc && layersSyncDoc !== doc) {
      layersSyncOff()
      layersSyncDoc = doc
      layersSyncOff = registerLayersSync(doc, () => {
        if (closed || !lastLayered) return
        clearTimeout(layersTimer)
        layersAt = -Infinity
        applyLayers(true)
        // Re-check once after a style/class-triggered CSS transition finishes over a static video.
        layersTimer = setTimeout(() => { layersAt = -Infinity; applyLayers(lastLayered) }, 250)
      })
    }
    // Always keep a trailing settled recheck after the final layered frame (covers readyState < 2,
    // throttled frames within 120 ms, and CSS opacity transitions that emit no further style packets).
    layersTimer = setTimeout(() => { layersAt = -Infinity; applyLayers(lastLayered) }, 250)
    if (video.readyState >= 2 && performance.now() - layersAt >= 120) applyLayers(true)
  }
  const applyLayers = (layered: boolean | undefined) => {
    if (closed) return
    if (!layered || video.readyState < 2) { dropLayersFilter(originalVideo!); return }
    layersAt = performance.now()
    const next = withoutLayersFilter(originalVideo!)
    if (next) putLayersFilter(originalVideo!, driver, next)
    else dropLayersFilter(originalVideo!)
  }
  if (overlay) {
    // The patch is a child of the mirror's root document at the element's on-screen rect, never of the transformed element.
    video = rootRect(element, owner).doc.createElement('video')
    off = bind(video.ownerDocument, video)
  } else if (originalVideo) video = originalVideo
  else if (iframe) {
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => abort(), 5000)
      const cleanup = () => { clearTimeout(timer); iframe.removeEventListener('load', ready); signal?.removeEventListener('abort', abort) }
      const ready = () => { cleanup(); resolve() }
      const abort = () => { cleanup(); iframe.setAttribute('sandbox', ''); iframe.removeAttribute('srcdoc'); reject(Error('region surface retired')) }
      if (signal?.aborted) { abort(); return }
      iframe.addEventListener('load', ready, { once: true }); signal?.addEventListener('abort', abort, { once: true })
      iframe.setAttribute('sandbox', 'allow-same-origin')
      iframe.srcdoc = '<!doctype html><meta http-equiv="Content-Security-Policy" content="default-src \'none\'; script-src \'none\'; style-src \'unsafe-inline\'"><style>html,body{margin:0;overflow:hidden;background:transparent}</style><video muted autoplay></video>'
    })
    if (!iframe.contentDocument) throw Error('opaque frame surface unavailable')
    video = iframe.contentDocument.querySelector('video')!
    off = bind(iframe.contentDocument, video)
  } else {
    video = doc.createElement('video')
    active.add(element)
    if (doc.defaultView?.getComputedStyle(element).position === 'static') position(element)
    shadow = element.shadowRoot ?? element.attachShadow({ mode: 'open' })
    const style = doc.createElement('style')
    style.textContent = 'video{all:initial!important;cursor:inherit!important;position:absolute!important;pointer-events:auto!important;max-width:none!important;max-height:none!important}'
    // The still outside the element's box stays painted around the video (and inside the box once the video closes).
    const still = held.get(element)?.node
    shadow.replaceChildren(style, tileInkSlot(doc), ...(still ? [still] : []), video)
    off = bind(doc, video)
  }
  if (overlay) {
    for (let i = 0; i < PATCH_STYLE_ENTRIES.length; i += 1) {
      const entry = PATCH_STYLE_ENTRIES[i]!
      video.style.setProperty(entry[0], entry[1], 'important')
    }
    video.style.setProperty('left', '0px', 'important')
    video.style.setProperty('top', '0px', 'important')
    video.style.setProperty('width', `${width}px`, 'important')
    video.style.setProperty('height', `${height}px`, 'important')
    video.style.setProperty('object-fit', 'fill', 'important')
  } else if (video !== element) {
    // The video covers the element's border box, where the kernel places its pixels; its containing block is the padding box.
    const [borderLeft, borderTop] = paddingOrigin(element)
    video.style.setProperty('all', 'initial', 'important')
    video.style.setProperty('cursor', 'inherit', 'important')
    video.style.setProperty('position', 'absolute', 'important')
    video.style.setProperty('left', `${-borderLeft}px`, 'important')
    video.style.setProperty('top', `${-borderTop}px`, 'important')
    video.style.setProperty('width', `${width}px`, 'important')
    video.style.setProperty('height', `${height}px`, 'important')
    video.style.setProperty('max-width', 'none', 'important')
    video.style.setProperty('max-height', 'none', 'important')
    video.style.setProperty('object-fit', 'fill', 'important')
  }
  // The patch shows the page's pixels in place of the element, so it shows the element's cursor too (`all: initial` reset it).
  // The page's own video stays a page child: only a video the surface made is the viewer's.
  if (video !== element) video.setAttribute('data-chariox-region-video', '')
  hideViewerControls(video)
  video.muted = true; video.autoplay = true; video.controls = false
  video.addEventListener?.('playing', letScreenSleep)
  element.dataset.mirrorRegionMode = 'still'
  // Worker-direct MediaStreamTrackGenerator for composited regions (e.g. <canvas>): the decode worker writes
  // VideoFrames straight to the track off the main thread, avoiding rAF pacing, main-thread VideoFrame clones,
  // and main-thread WritableStream hops. Exact tiles/PNG repairs still route through writeFrame onto the same track.
  const ownerApi = owner.defaultView as unknown as {
    VideoFrame?: new (source: CanvasImageSource, options: { timestamp: number }) => VideoFrame
    MediaStreamTrackGenerator?: new (options: { kind: 'video' }) => MediaStreamTrack & { writable: WritableStream<VideoFrame> }
    MediaStream?: typeof MediaStream
    OffscreenCanvas?: typeof OffscreenCanvas
    Worker?: typeof Worker
  } | null
  let workerCallbackRegistered = false
  let pendingMediaTimestamps: number[] = []
  let lastPresentedMediaTimestamp = -Infinity
  const ackWaiters = new Set<() => void>()
  const wakeAckWaiters = () => { for (const wake of ackWaiters) wake(); ackWaiters.clear() }
  let initialWorkerWritable: WritableStream<VideoFrame> | undefined
  const attachWorkerTrack = (): WritableStream<VideoFrame> => {
    if (closed) throw Error('region surface retired')
    if (!ownerApi?.MediaStreamTrackGenerator || !ownerApi.MediaStream) throw Error('worker generator unavailable')
    const prior = workerTrack
    const nextTrack = new ownerApi.MediaStreamTrackGenerator({ kind: 'video' })
    const nextStream = new ownerApi.MediaStream([nextTrack])
    workerTrack = nextTrack
    stream = nextStream
    pendingMediaTimestamps = []
    lastPresentedMediaTimestamp = -Infinity
    workerLastTimestamp = 0
    wakeAckWaiters()
    video.srcObject = nextStream
    void video.play().catch(() => {})
    video.dataset.charioxRegionTransport = 'worker-generator'
    prior?.stop()
    if (!workerCallbackRegistered && video.requestVideoFrameCallback) {
      workerCallbackRegistered = true
      const tick = (_at: number, metadata: VideoFrameCallbackMetadata) => {
        if (closed) return
        if (originalVideo && shownAt && inPlaceHeld.has(originalVideo)) releaseInPlaceHold(originalVideo)
        const presentedTs = Math.round(metadata.mediaTime * 1e6)
        if (Number.isSafeInteger(presentedTs) && presentedTs > lastPresentedMediaTimestamp) {
          lastPresentedMediaTimestamp = presentedTs
          let write = 0
          for (let i = 0; i < pendingMediaTimestamps.length; i += 1) {
            const ts = pendingMediaTimestamps[i]!
            if (ts > presentedTs) pendingMediaTimestamps[write++] = ts
          }
          pendingMediaTimestamps.length = write
        } else if (!Number.isFinite(metadata.mediaTime) && pendingMediaTimestamps.length > 0) {
          pendingMediaTimestamps.shift()
        }
        if (pendingMediaTimestamps.length < 2) wakeAckWaiters()
        const origin = video.ownerDocument.defaultView?.performance?.timeOrigin
        if (Number.isFinite(origin)) {
          const committedAt = origin! + metadata.presentationTime
          browserDisplayTiming(driver, 'client_region_present', committedAt, {
            committedAt,
            mediaTimestamp: presentedTs,
            expectedDisplayAt: origin! + metadata.expectedDisplayTime,
            presentedFrames: metadata.presentedFrames,
          })
        }
        workerCallback = video.requestVideoFrameCallback(tick)
      }
      workerCallback = video.requestVideoFrameCallback(tick)
    }
    return nextTrack.writable
  }
  // Uncomposited <video> negotiates full-element size even when partially clipped by the viewport or an overflow scroller;
  // if a clipped binding still arrives, !fitsUnclippedVideo below safely reopens on the offset surface (or pads via sinkSlotSize).
  const unclippedVideo = video === element && !clippedVideo.has(element) && !!videoRect
  const canPadWorkerTrack = Boolean(originalVideo && !overlay && typeof ownerApi?.OffscreenCanvas === 'function')
  if ((overlay || unclippedVideo || canPadWorkerTrack) && ownerApi?.Worker && ownerApi.MediaStreamTrackGenerator && ownerApi.MediaStream && ownerApi.VideoFrame) {
    try {
      initialWorkerWritable = attachWorkerTrack()
    } catch {
      workerTrack?.stop()
      workerTrack = undefined
      stream = undefined
      initialWorkerWritable = undefined
    }
  }
  const sinkSlotSize = workerTrack && canPadWorkerTrack ? ([width, height] as const) : undefined
  const sinkFactory = workerTrack
    ? (): WritableStream<VideoFrame> => {
      if (closed) throw Error('region surface retired')
      if (initialWorkerWritable) {
        const w = initialWorkerWritable
        initialWorkerWritable = undefined
        return w
      }
      return attachWorkerTrack()
    }
    : undefined
  // The patch tracks the element's current on-screen rect in the root document (it scrolls with it); its own rect
  // corrects whatever offset the containing block adds. Avoid forcing synchronous layout on every video frame:
  // re-place only on initial mount, geometry change, scroll, or element resize.
  let placed = false, validPlacement = false, clip: Mirror2RegionGeometry | undefined, placeDirty = true, lastClipKey = '', lastPlaceKey = '', lastPlacedAt = 0, holdVideoStill = false
  let shownAt: Mirror2RegionGeometry | undefined
  const hole = originalVideo ? filmHole(element, owner, () => video, () => closed ? undefined : shownAt) : undefined
  let lastSource: HTMLCanvasElement | undefined, paintHasFrame = false, lastVideoFrame: VideoFrame | undefined
  let lastSnapshot: ((context: CanvasRenderingContext2D) => boolean | void) | undefined, lastWidth = 0, lastHeight = 0, lastOffsetX = 0, lastOffsetY = 0
  let watchingPlacement = false
  let placeWatchOff = () => {}
  let fsSyncDoc: Document | undefined
  let fsSyncOff = () => {}
  const watchPlacement = (rootDoc: Document) => {
    if (watchingPlacement) return
    watchingPlacement = true
    // The overlay follows a scroll at once (no frame of lag); one coalesced frame later it settles any layout the scroll moved.
    const stop = watchOverlayMovement(element, rootDoc, owner, () => {
      placeDirty = true
      if (!closed && placed && element.isConnected) place()
    }, true, true)
    placeWatchOff = () => { watchingPlacement = false; stop(); placeWatchOff = () => {} }
  }
  const place = () => {
    if (closed) return
    patchMeta.set(video, { element, owner, place })
    const r = rootRect(element, owner), view = r.doc.defaultView
    if (!view) return
    if (fsSyncDoc !== r.doc) {
      fsSyncOff()
      fsSyncDoc = r.doc
      fsSyncOff = registerFullscreenSync(r.doc, () => {
        if (!closed && element.isConnected) { placeDirty = true; place() }
      })
    }
    if (!placed) watchPlacement(r.doc)
    // Row 532 / 2423: an element transiently collapsed to 0x0 or covered by an outside [chariox-fullscreen]
    // element must hide its root overlay instead of painting at (0, 0) or above the fullscreen layer.
    if (!(r.width > 0 && r.height > 0) || coveredByFullscreen(element, owner)) {
      if (video.isConnected) {
        video.style.setProperty('visibility', 'hidden', 'important')
        try { if (video.matches?.(':popover-open')) video.hidePopover?.() } catch { /* not in top layer */ }
      }
      validPlacement = false; lastPlaceKey = ''; placeDirty = false
      return
    }
    const connected = video.isConnected
    const box = patchBox(element, owner, r.doc.documentElement, view, r.x + (clip?.x ?? 0), r.y + (clip?.y ?? 0), clip?.width ?? width, clip?.height ?? height)
      if (!placed || !connected || box.key !== lastPlaceKey) {
      writePatchBox(video, box)
      if (originalVideo) syncOverlayMask(video, element, !clip?.layered)
      video.style.removeProperty('visibility')
      if (!connected) { patchBackdrop(r.doc); r.doc.documentElement.append(video) }
      raisePatch(video)
      correctPatchBox(video, box)
      lastPlaceKey = box.key
    }
    validPlacement = true; placeDirty = false; lastPlacedAt = performance.now()
    // A snapshot held from the previous patch goes once this one is placed; a later snapshot is its own.
    if (!placed) { placed = true; const stale = held.get(element); setTimeout(() => { if (stale && held.get(element) === stale) release(element) }, 120) }
  }
  const close = (preserveFrame = false) => {
    if (closed) return
    closed = true; wakeAckWaiters(); off(); placeWatchOff(); fsSyncOff(); fsSyncOff = () => {}; fsSyncDoc = undefined; layersSyncOff(); layersSyncOff = () => {}; layersSyncDoc = undefined; hole?.close(); clearTimeout(layersTimer)
    if (workerCallback !== undefined) video.cancelVideoFrameCallback?.(workerCallback)
    workerCallback = undefined
    const holdDirectVideo = Boolean(holdVideoStill && originalVideo && stream && element.isConnected)
    const holdInPlaceVideo = Boolean(!preserveFrame && !overlay && originalVideo && !holdDirectVideo && stream && shownAt && element.isConnected)
    const heldBox = (): { doc: Document; box: PatchBox } | null => {
      if (!element.isConnected) return null
      const r = rootRect(element, owner), view = r.doc.defaultView
      if (!view || !r.doc.documentElement || r.width < 1 || r.height < 1) return null
      const size = clip ?? (overlay ? { width, height } : r)
      const box = patchBox(element, owner, r.doc.documentElement, view, r.x + (clip?.x ?? 0), r.y + (clip?.y ?? 0), size.width, size.height)
      return box.shown ? { doc: r.doc, box } : null
    }
    // Asked before a picture is captured and encoded: a region that retires off-screen, clipped away, or covered by fullscreen needs none.
    const hold = !coveredByFullscreen(element, owner) && (holdDirectVideo || (overlay && stream && validPlacement)) ? heldBox() : null
    const willHold = Boolean(hold || (shadow && element === element.ownerDocument.body && stream))
    // Capture in-place retirement still for non-overlay <video> BEFORE detaching srcObject / stopping tracks,
    // staying inside DOM stacking order (never a top-layer popover) so sticky headers/controls stay above the video
    // and scrolling away and back never exposes a black empty surface before the next live frame paints.
    let inPlaceUrl: string | null = null
    if (holdInPlaceVideo && shownAt) {
      const rawW = Math.max(1, Math.round(shownAt.width * shownAt.scale))
      const rawH = Math.max(1, Math.round(shownAt.height * shownAt.scale))
      const down = Math.max(1, rawW / 1920, rawH / 1080)
      const cw = Math.max(1, Math.round(rawW / down))
      const ch = Math.max(1, Math.round(rawH / down))
      let captured = false
      if (lastSnapshot && rawW > 0 && rawH > 0) {
        try {
          paint.width = rawW; paint.height = rawH
          const ctx = paint.getContext('2d')
          if (ctx) {
            ctx.clearRect(0, 0, rawW, rawH)
            if (lastSnapshot(ctx) !== false) captured = true
          }
        } catch { /* fall through */ }
      }
      if (!captured && workerTrack && video.readyState >= 2 && cw > 0 && ch > 0) {
        try {
          const vw = (video as HTMLVideoElement).videoWidth || lastWidth
          const vh = (video as HTMLVideoElement).videoHeight || lastHeight
          const padded = Boolean(vw > 0 && vh > 0 && (lastOffsetX > 0 || lastOffsetY > 0 || Math.abs(shownAt.width - width) > 2 || Math.abs(shownAt.height - height) > 2))
          paint.width = cw; paint.height = ch
          const ctx = paint.getContext('2d')
          if (ctx) {
            ctx.clearRect(0, 0, cw, ch)
            if (padded && width > 0 && height > 0) {
              const rx = vw / width, ry = vh / height
              const sx = Math.max(0, Math.min(vw - 1, Math.round(shownAt.x * rx)))
              const sy = Math.max(0, Math.min(vh - 1, Math.round(shownAt.y * ry)))
              const sw = Math.max(1, Math.min(vw - sx, Math.round(shownAt.width * rx)))
              const sh = Math.max(1, Math.min(vh - sy, Math.round(shownAt.height * ry)))
              ctx.drawImage(video, sx, sy, sw, sh, 0, 0, cw, ch)
            } else {
              ctx.drawImage(video, 0, 0, cw, ch)
            }
            captured = true
          }
        } catch { /* fall through */ }
      }
      if (!captured && lastVideoFrame) {
        try {
          const fw = lastVideoFrame.displayWidth || cw, fh = lastVideoFrame.displayHeight || ch
          if (fw > 0 && fh > 0) {
            paint.width = cw; paint.height = ch
            const ctx = paint.getContext('2d')
            if (ctx) { ctx.clearRect(0, 0, cw, ch); ctx.drawImage(lastVideoFrame, 0, 0, cw, ch); captured = true }
          }
        } catch { /* closed frame */ }
      }
      if (!captured && paintHasFrame && paint.width > 0 && paint.height > 0) {
        if (lastOffsetX > 0 || lastOffsetY > 0 || paint.width !== cw || paint.height !== ch) {
          try {
            const crop = owner.createElement('canvas')
            crop.width = cw; crop.height = ch
            const cctx = crop.getContext('2d')
            if (cctx) {
              const sx = Math.max(0, Math.min(paint.width - 1, Math.round(lastOffsetX)))
              const sy = Math.max(0, Math.min(paint.height - 1, Math.round(lastOffsetY)))
              const sw = Math.max(1, Math.min(paint.width - sx, rawW))
              const sh = Math.max(1, Math.min(paint.height - sy, rawH))
              cctx.drawImage(paint, sx, sy, sw, sh, 0, 0, cw, ch)
              const u = crop.toDataURL?.('image/jpeg', 0.85) ?? ''
              if (u.startsWith('data:image/')) inPlaceUrl = u
              crop.width = crop.height = 1
            }
          } catch { /* fall through */ }
        } else {
          captured = true
        }
      }
      if (!inPlaceUrl && captured) {
        try {
          const u = paint.toDataURL?.('image/jpeg', 0.85) ?? ''
          if (u.startsWith('data:image/')) inPlaceUrl = u
        } catch { /* ignore */ }
      }
    }
    // Capture retirement still BEFORE detaching video.srcObject / stopping tracks so drawImage(video) can read live decoded pixels when snapshot() returns false.
    if (willHold && lastSnapshot && lastWidth > 0 && lastHeight > 0) {
      try {
        paint.width = lastWidth; paint.height = lastHeight
        const ctx = paint.getContext('2d')
        if (ctx) {
          ctx.clearRect(0, 0, lastWidth, lastHeight)
          let drew: boolean | void = false
          if (lastOffsetX || lastOffsetY) {
            ctx.save?.()
            ctx.translate?.(lastOffsetX, lastOffsetY)
            drew = lastSnapshot(ctx)
            ctx.restore?.()
          } else {
            drew = lastSnapshot(ctx)
          }
          if (drew !== false) paintHasFrame = true
        }
      } catch { /* fallback to video element, lastVideoFrame, or existing paint */ }
    }
    if (willHold && !paintHasFrame && workerTrack && video.readyState >= 2 && lastWidth > 0 && lastHeight > 0) {
      try {
        paint.width = lastWidth; paint.height = lastHeight
        paint.getContext('2d')?.drawImage(video, 0, 0, lastWidth, lastHeight)
        paintHasFrame = true
      } catch { /* fallback to lastVideoFrame or existing paint */ }
    }
    if (willHold && !paintHasFrame && lastVideoFrame) {
      try {
        const w = lastVideoFrame.displayWidth, h = lastVideoFrame.displayHeight
        if (w > 0 && h > 0) { paint.width = w; paint.height = h; paint.getContext('2d')?.drawImage(lastVideoFrame, 0, 0, w, h); paintHasFrame = true }
      } catch { /* closed frame */ }
    }
    if (inPlaceUrl && originalVideo && shownAt) {
      setInPlaceHold(originalVideo, inPlaceUrl, { x: shownAt.x, y: shownAt.y, width: shownAt.width, height: shownAt.height })
    }
    video.pause()
    // Stopping the tracks leaves the paused picture in the retiring mirror.
    // Clearing srcObject would erase it before the replacement page paints.
    if (!preserveFrame || video !== originalVideo) video.srcObject = null
    delete video.dataset.charioxRegionTransport
    delete video.dataset.charioxDisplaySubId
    if(writer)writer.close();else for (const track of stream?.getTracks() ?? []) track.stop()
    if (originalVideo && !overlay) {
      Object.assign(originalVideo, previous)
      if (crispRendering) { crispRendering = false; restoreImageRendering(originalVideo) }
      // The picture that stays in a retiring mirror keeps its filter too.
      if (!preserveFrame) dropLayersFilter(originalVideo, driver)
    }
    if (video !== element) video.remove()
    lastVideoFrame = undefined; lastSnapshot = undefined
    const snapshotCanvas = paintHasFrame ? paint : (!workerTrack ? lastSource : undefined)
    if (hold && (snapshotCanvas || holdDirectVideo)) {
      // The sandboxed mirror draws no canvas bitmap: the held frame is an image.
      const { doc } = hold, snap = doc.createElement('img')
      snap.src = (snapshotCanvas ?? paint).toDataURL?.('image/jpeg', 0.85) ?? paint.toDataURL('image/jpeg', 0.85)
      if (overlay) snap.style.cssText = video.style.cssText
      else {
        for (const [key, value] of PATCH_STYLE_ENTRIES) snap.style.setProperty(key, value, 'important')
        snap.style.setProperty('object-fit', 'fill', 'important')
      }
      snap.setAttribute('data-chariox-region-held', '')
      patchMeta.set(snap, { element, owner })
      let key = hold.box.key
      writePatchBox(snap, hold.box)
      release(element); patchBackdrop(doc); doc.documentElement.append(snap); raisePatch(snap)
      correctPatchBox(snap, hold.box)
      const startScrollX = doc.defaultView?.scrollX ?? 0, startScrollY = doc.defaultView?.scrollY ?? 0
      const pinnedBackdrop = isScrollPinnedBackdrop(element)
      const follow = () => {
        const view = doc.defaultView
        // A retired position:fixed/sticky viewport backdrop's native capture includes page content at its retirement scroll offset;
        // once the viewport scrolls away, release the frozen frame immediately so it never covers later sections.
        if (pinnedBackdrop && view && (Math.abs((view.scrollX ?? 0) - startScrollX) >= 16 || Math.abs((view.scrollY ?? 0) - startScrollY) >= 16)) { release(element); return }
        const next = snap.isConnected && !coveredByFullscreen(element, owner) ? heldBox() : null
        if (!next) { release(element); return }
        if (next.box.key === key) return
        key = next.box.key
        writePatchBox(snap, next.box); correctPatchBox(snap, next.box)
      }
      held.set(element, { node: snap, timer: setTimeout(() => release(element), HOLD_MS), cleanup: watchOverlayMovement(element, doc, owner, follow, false) })
    } else if (overlay || originalVideo) releaseOverlayPatch(element)
    if (iframe) { iframe.setAttribute('sandbox', ''); iframe.removeAttribute('srcdoc') }
    if (shadow) {
      // A document such as Chromium's PDF viewer has no readable still of its
      // closed root. Keep its admitted pixels while another tab owns Chrome;
      // a failed lease retry must not replace them with an empty surface.
      if (element === element.ownerDocument.body && stream && snapshotCanvas) {
        const snap = element.ownerDocument.createElement('img')
        snap.src = snapshotCanvas.toDataURL?.() ?? paint.toDataURL(); snap.style.cssText = video.style.cssText
        snap.setAttribute('data-chariox-region-held', '')
        release(element); held.set(element, { node: snap })
      }
      const still = held.get(element)?.node
      shadow.replaceChildren(tileInkSlot(element.ownerDocument), ...(still ? [still] : []))
    }
    active.delete(element)
    const author = positioned.get(element)
    // The still drawn outside the element's box keeps the element as its containing block.
    if (author) { positioned.delete(element); if (author.value) element.style.setProperty('position', author.value, author.priority); else element.style.removeProperty('position'); keepTileInkLayout(element) }
    driver.width = driver.height = paint.width = paint.height = 1
    element.dataset.mirrorRegionMode = 'still'
    delete element.dataset.charioxDisplaySubId
  }
  const beforeAck = workerTrack
    ? (): Promise<void> | void => {
      if (closed || !workerTrack || !workerCallbackRegistered || pendingMediaTimestamps.length < 2) return
      return new Promise<void>(resolve => {
        const wake = () => { clearTimeout(timer); ackWaiters.delete(wake); resolve() }
        const timer = setTimeout(wake, 45)
        ackWaiters.add(wake)
      })
    }
    : undefined
  return {
    canvas: driver,
    failed,
    composited,
    ...(sinkFactory ? { sinkFactory } : {}),
    ...(sinkSlotSize ? { sinkSlotSize } : {}),
    ...(beforeAck ? { beforeAck } : {}),
    ...(hole ? { hole } : {}),
    present(source: HTMLCanvasElement, g: Mirror2RegionGeometry, presentation) {
      if (closed || !element.isConnected) return
      // A composited box can span a huge clipped canvas. Allocate only the kernel-admitted visible crop.
      const w = Math.ceil((composited ? g.width : width) * g.scale), h = Math.ceil((composited ? g.height : height) * g.scale)
      if (!Number.isSafeInteger(w) || w <= 0 || !Number.isSafeInteger(h) || h <= 0 || w * h > 16_777_216 || source.width !== g.width * g.scale || source.height !== g.height * g.scale) throw Error('opaque surface geometry mismatch')
      lastSource = source
      shownAt = g
      const vf = presentation?.videoFrame
      // Borrow the presenter's retained VideoFrame without cloning per frame; close() materializes from the sink snapshot on demand.
      lastVideoFrame = vf
      lastSnapshot = presentation?.snapshot
      const paddedWorker = Boolean(workerTrack && !composited && !fitsUnclippedVideo(g, width, height))
      if (workerTrack && !paddedWorker) {
        lastWidth = Math.ceil(g.width * g.scale)
        lastHeight = Math.ceil(g.height * g.scale)
      } else {
        lastWidth = w
        lastHeight = h
      }
      if (composited || (workerTrack && !paddedWorker)) {
        lastOffsetX = 0
        lastOffsetY = 0
      } else {
        lastOffsetX = g.x * g.scale
        lastOffsetY = g.y * g.scale
      }
      if (!overlay && originalVideo && !fitsUnclippedVideo(g, width, height) && workerTrack && !sinkSlotSize) {
        clippedVideo.set(element, { width, height, byViewport: isViewportClipped(element, doc).clipped })
        holdVideoStill = true; close()
        rejectFailure(Object.assign(Error('clipped video requires offset surface'), { localSurfaceReopen: true }))
        return
      }
      if (!overlay && originalVideo && !workerTrack && fitsUnclippedVideo(g, width, height)) {
        clippedVideo.delete(element)
      }
      takeLayersOut(g.layered)
      syncImageRendering(presentation?.exact ?? (presentation?.writtenAt === undefined && presentation?.videoFrame === undefined), g.scale)
      if (workerTrack) {
        paintHasFrame = false
        if (overlay) {
          const key = `${g.x},${g.y},${g.width},${g.height}`
          if (key !== lastClipKey) { lastClipKey = key; placeDirty = true }
          clip = g
        }
        // Video frames with `writtenAt` were already written directly to `workerTrack` inside the decode worker;
        // exact repair frames (`tiles`/`png`, no `writtenAt`) forward onto the same worker-owned track writer.
        if (presentation?.writtenAt !== undefined) {
          const mediaTs = presentation.mediaTimestamp
          if (Number.isSafeInteger(mediaTs)) {
            if (mediaTs! > workerLastTimestamp) workerLastTimestamp = mediaTs!
            if (mediaTs! > lastPresentedMediaTimestamp) {
              pendingMediaTimestamps.push(mediaTs!)
              if (pendingMediaTimestamps.length > 32) pendingMediaTimestamps.splice(0, pendingMediaTimestamps.length - 32)
            }
          }
        } else if (presentation?.writeFrame && ownerApi?.VideoFrame) {
          // Stay on the worker track's monotonic clock (never window performance.now(), which starts earlier and
          // would advance lastPresentedMediaTimestamp ahead of subsequent decoded frames).
          const floor = Number.isSafeInteger(lastPresentedMediaTimestamp) ? lastPresentedMediaTimestamp : 0
          workerLastTimestamp = Math.max(workerLastTimestamp, floor) + 1
          let repairInput: CanvasImageSource = vf ?? source
          if (paddedWorker) {
            if (paint.width !== w || paint.height !== h) { paint.width = w; paint.height = h }
            const context = paint.getContext('2d')
            if (context) {
              context.clearRect(0, 0, w, h)
              context.drawImage(repairInput, g.x * g.scale, g.y * g.scale, source.width, source.height)
              repairInput = paint
            }
          }
          try { presentation.writeFrame(new ownerApi.VideoFrame(repairInput, { timestamp: workerLastTimestamp })) } catch { /* frame closed */ }
        }
        if (overlay && (placeDirty || !placed || !video.isConnected || performance.now() - lastPlacedAt >= 120)) place()
        else if (originalVideo) {
          if (held.has(element)) releaseOverlayPatch(element)
          if (!workerCallbackRegistered && inPlaceHeld.has(originalVideo)) releaseInPlaceHold(originalVideo)
        }
        if (driver.dataset?.displaySubId) {
          if (video.dataset.charioxDisplaySubId !== driver.dataset.displaySubId) video.dataset.charioxDisplaySubId = driver.dataset.displaySubId
          if (element.dataset.charioxDisplaySubId !== driver.dataset.displaySubId) element.dataset.charioxDisplaySubId = driver.dataset.displaySubId
        }
        if (element.dataset.mirrorRegionMode !== 'video') element.dataset.mirrorRegionMode = 'video'
        return
      }
      if (!stream) {
        writer=regionVideoWriter(paint,video,driver,()=>{close();rejectFailure(Error('opaque video writer failed'))})
        stream=writer?.stream??paint.captureStream(0);video.srcObject=stream;void video.play().catch(()=>{})
        video.dataset.charioxRegionTransport=writer?'generator':'capture'
      }
      const frameInput: CanvasImageSource = vf ?? source
      // Skip redundant full-frame 2D canvas blit when the track generator can wrap the decoded VideoFrame or `source` directly.
      const directFrame = !!writer && (composited || fitsUnclippedVideo(g, width, height))
      if (!directFrame) {
        if (paint.width !== w || paint.height !== h) { paint.width = w; paint.height = h }
        const context = paint.getContext('2d')!
        // A headless/Mac screencast encodes motion at 1x CSS size while paint is sized to DPR (source.width x source.height).
        const srcW = vf ? (vf.displayWidth || source.width) : source.width
        const srcH = vf ? (vf.displayHeight || source.height) : source.height
        paintClampedCrop(context, frameInput, srcW, srcH, composited ? 0 : Math.round(g.x * g.scale), composited ? 0 : Math.round(g.y * g.scale), source.width, source.height, w, h, g.scale, !composited && element.localName === 'video')
        paintHasFrame = true
      } else {
        paintHasFrame = false
      }
      if (composited) {
        const key = `${g.x},${g.y},${g.width},${g.height}`
        if (key !== lastClipKey) { lastClipKey = key; placeDirty = true }
        clip = g
      }
      if(writer)writer.present(presentation, directFrame ? frameInput : paint)
      else (stream.getVideoTracks()[0] as CanvasCaptureMediaStreamTrack).requestFrame()
      if (overlay && (placeDirty || !placed || !video.isConnected || performance.now() - lastPlacedAt >= 120)) place()
      else if (originalVideo) {
        if (held.has(element)) releaseOverlayPatch(element)
        if (inPlaceHeld.has(originalVideo)) releaseInPlaceHold(originalVideo)
      }
      if (driver.dataset?.displaySubId) {
        if (video.dataset.charioxDisplaySubId !== driver.dataset.displaySubId) video.dataset.charioxDisplaySubId = driver.dataset.displaySubId
        if (element.dataset.charioxDisplaySubId !== driver.dataset.displaySubId) element.dataset.charioxDisplaySubId = driver.dataset.displaySubId
      }
      if (element.dataset.mirrorRegionMode !== 'video') element.dataset.mirrorRegionMode = 'video'
    },
    close,
  }
}
