// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { Mirror2Tile } from './browser-mirror2-types.js'

// A closed shadow root's content can paint outside its host's box (a consent banner in a 0x0 host with fixed content).
// Its still is then drawn by the viewer's own child of the host, which also takes the pointer for the host.
const INK = 'data-chariox-region-ink'
// A region surface gives the host a shadow root of the viewer's own; its slot of this name keeps the still painted.
const SLOT = 'chariox-region-ink'
export type TileBox = Pick<Mirror2Tile, 'x' | 'y' | 'width' | 'height'>

/** Whether a still lies outside its element's box by more than the kernel's pixel rounding. */
export const tileOutsideBox = (tile: TileBox, [width, height]: [number, number]) =>
  tile.x < -1 || tile.y < -1 || tile.x + tile.width > width + 1 || tile.y + tile.height > height + 1

/** The kernel places a still relative to its element's border box, and so does the pointer offset the viewer sends back;
 * the element's background and its positioned children are placed relative to its padding box, inside the border. */
export const paddingOrigin = (element: HTMLElement): [number, number] => {
  const style = element.ownerDocument.defaultView?.getComputedStyle(element)
  return [parseFloat(style?.borderLeftWidth ?? '') || 0, parseFloat(style?.borderTopWidth ?? '') || 0]
}

type SavedStyle = { value: string; priority: string }
const savedOverflowX = new WeakMap<HTMLElement, SavedStyle>()
const savedOverflowY = new WeakMap<HTMLElement, SavedStyle>()
const savedPosition = new WeakMap<HTMLElement, SavedStyle>()
let positionGuard: ((element: HTMLElement) => void) | undefined

/** Registers a layout guard (e.g. an active region surface) re-checked if clearing tile ink restores `position`. */
export function registerTileInkPositionGuard(guard: (element: HTMLElement) => void): void { positionGuard = guard }

const isOwnOverride = (style: CSSStyleDeclaration, prop: string, value: string) =>
  style.getPropertyValue(prop) === value && style.getPropertyPriority(prop) === 'important'

const overrideStyle = (element: HTMLElement, prop: string, value: string, saved: WeakMap<HTMLElement, SavedStyle>) => {
  if (!isOwnOverride(element.style, prop, value)) {
    saved.set(element, { value: element.style.getPropertyValue(prop), priority: element.style.getPropertyPriority(prop) })
  }
  element.style.setProperty(prop, value, 'important')
}

const restoreStyle = (element: HTMLElement, prop: string, ownValue: string, saved: WeakMap<HTMLElement, SavedStyle>): boolean => {
  const prior = saved.get(element)
  if (!prior) return false
  saved.delete(element)
  if (!isOwnOverride(element.style, prop, ownValue)) return false
  if (prior.value) element.style.setProperty(prop, prior.value, prior.priority)
  else element.style.removeProperty(prop)
  return true
}

export const isTileInk = (node: Node) => (node as Element).hasAttribute?.(INK) === true
/** The slot a viewer-owned shadow root of the host keeps for the still. */
export function tileInkSlot(doc: Document): HTMLSlotElement { const slot = doc.createElement('slot'); slot.name = SLOT; return slot }
/** The still is placed relative to its element: the element stays its containing block. */
export function keepTileInkLayout(element: HTMLElement): void {
  if (Array.from(element.children).some(isTileInk) && element.ownerDocument.defaultView?.getComputedStyle(element).position === 'static') {
    overrideStyle(element, 'position', 'relative', savedPosition)
  }
}

const splitDevicePixels = (cssPx: number, scale: number): readonly [number, number] => {
  const whole = (Math.trunc(cssPx * scale) / scale) || 0
  return [whole, (cssPx - whole) || 0]
}

const devicePixelScale = (element: HTMLElement): number => {
  const view = element.ownerDocument.defaultView
  const dpr = typeof view?.devicePixelRatio === 'number' && Number.isFinite(view.devicePixelRatio) && view.devicePixelRatio > 0 ? view.devicePixelRatio : 1
  const rawZoom = (element as HTMLElement & { currentCSSZoom?: number }).currentCSSZoom
  const zoom = typeof rawZoom === 'number' && Number.isFinite(rawZoom) && rawZoom > 0 ? rawZoom : 1
  return dpr * zoom
}

/** Draws the still at its place relative to the element, or removes the drawing (no url). */
/** `under`: the still this one replaces, kept beneath it until it has painted (row 488). */
export function paintTileInk(element: HTMLElement, tile: TileBox, url: string | null, under?: string): void {
  let ink = Array.from(element.children).find(isTileInk) as HTMLElement | undefined
  if (!url) {
    ink?.remove()
    restoreStyle(element, 'overflow-x', 'visible', savedOverflowX)
    restoreStyle(element, 'overflow-y', 'visible', savedOverflowY)
    if (restoreStyle(element, 'position', 'relative', savedPosition)) positionGuard?.(element)
    return
  }
  if (!ink) { ink = element.ownerDocument.createElement('div'); ink.setAttribute(INK, ''); ink.slot = SLOT; element.append(ink) }
  overrideStyle(element, 'overflow-x', 'visible', savedOverflowX)
  overrideStyle(element, 'overflow-y', 'visible', savedOverflowY)
  element.style.removeProperty('background-image')
  keepTileInkLayout(element)
  const style = ink.style, [left, top] = paddingOrigin(element)
  // Translate by whole device pixels and keep the < 1 device-px remainder in left/top so Chrome
  // snaps to whole screen pixels (matching main's crispness) without emitting layout shifts (< 3 px).
  const scale = devicePixelScale(element)
  const [tx, remX] = splitDevicePixels(tile.x - left, scale)
  const [ty, remY] = splitDevicePixels(tile.y - top, scale)
  for (const [name, value] of Object.entries({ all: 'initial', position: 'absolute', display: 'block', left: `${remX}px`, top: `${remY}px`, transform: `translate(${tx}px, ${ty}px)`, width: `${tile.width}px`, height: `${tile.height}px`,
    'background-image': under ? `url("${url}"), url("${under}")` : `url("${url}")`, 'background-repeat': 'no-repeat', 'background-size': '100% 100%' })) style.setProperty(name, value, 'important')
}
