import type { Mirror2Tile } from './browser-mirror2-types.js'

// A closed shadow root's content can paint outside its host's box (a consent banner in a 0x0 host with fixed content).
// Its still is then drawn by the viewer's own child of the host, which also takes the pointer for the host.
const INK = 'data-chariox-region-ink'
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
const savedOverflow = new WeakMap<HTMLElement, SavedStyle>()
const savedPosition = new WeakMap<HTMLElement, SavedStyle>()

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

/** Draws the still at its place relative to the element, or removes the drawing (no url). */
export function paintTileInk(element: HTMLElement, tile: TileBox, url: string | null): void {
  let ink = Array.from(element.children).find(isTileInk) as HTMLElement | undefined
  if (!url) {
    ink?.remove()
    restoreStyle(element, 'overflow', 'visible', savedOverflow)
    restoreStyle(element, 'position', 'relative', savedPosition)
    return
  }
  if (!ink) { ink = element.ownerDocument.createElement('div'); ink.setAttribute(INK, ''); element.append(ink) }
  const host = element.style, view = element.ownerDocument.defaultView
  overrideStyle(element, 'overflow', 'visible', savedOverflow)
  host.removeProperty('background-image')
  if (view?.getComputedStyle(element).position === 'static') overrideStyle(element, 'position', 'relative', savedPosition)
  const style = ink.style, [left, top] = paddingOrigin(element)
  for (const [name, value] of Object.entries({ all: 'initial', position: 'absolute', display: 'block', left: `${tile.x - left}px`, top: `${tile.y - top}px`, width: `${tile.width}px`, height: `${tile.height}px`,
    'background-image': `url("${url}")`, 'background-repeat': 'no-repeat', 'background-size': '100% 100%' })) style.setProperty(name, value, 'important')
}
