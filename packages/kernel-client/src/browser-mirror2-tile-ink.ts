import type { Mirror2Tile } from './browser-mirror2-types.js'

// A closed shadow root's content can paint outside its host's box (a consent banner in a 0x0 host with fixed content).
// Its still is then drawn by the viewer's own child of the host, which also takes the pointer for the host.
const INK = 'data-chariox-region-ink'
export type TileBox = Pick<Mirror2Tile, 'x' | 'y' | 'width' | 'height'>

const safeTileBox = (tile: TileBox): boolean =>
  Number.isFinite(tile.x) && Number.isFinite(tile.y)
  && Number.isFinite(tile.width) && Number.isFinite(tile.height)
  && tile.width > 0 && tile.height > 0

const hasControlChar = (value: string): boolean => {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i)
    if (code <= 0x1f || code === 0x7f) return true
  }
  return false
}

const safeCssImageUrl = (url: string | null): string | null => {
  if (typeof url !== 'string') return null
  const trimmed = url.trim()
  if (!trimmed || hasControlChar(trimmed)) return null
  if (!/^(?:blob:|data:image\/|https?:\/\/)/i.test(trimmed)) return null
  return trimmed.replace(/\\/g, '\\\\').replace(/"/g, '\\"')
}

/** Whether a still lies outside its element's box by more than the kernel's pixel rounding. */
export const tileOutsideBox = (tile: TileBox, [width, height]: [number, number]) =>
  safeTileBox(tile) && Number.isFinite(width) && Number.isFinite(height)
  && (tile.x < -1 || tile.y < -1 || tile.x + tile.width > width + 1 || tile.y + tile.height > height + 1)

/** The kernel places a still relative to its element's border box, and so does the pointer offset the viewer sends back;
 * the element's background and its positioned children are placed relative to its padding box, inside the border. */
export const paddingOrigin = (element: HTMLElement): [number, number] => {
  const style = element.ownerDocument.defaultView?.getComputedStyle(element)
  return [parseFloat(style?.borderLeftWidth ?? '') || 0, parseFloat(style?.borderTopWidth ?? '') || 0]
}

export const isTileInk = (node: Node) => (node as Element).hasAttribute?.(INK) === true

/** Draws the still at its place relative to the element, or removes the drawing (no url). */
export function paintTileInk(element: HTMLElement, tile: TileBox, url: string | null): void {
  let ink = Array.from(element.children).find(isTileInk) as HTMLElement | undefined
  const cssUrl = safeTileBox(tile) ? safeCssImageUrl(url) : null
  if (!cssUrl) { ink?.remove(); return }
  if (!ink) { ink = element.ownerDocument.createElement('div'); ink.setAttribute(INK, ''); element.append(ink) }
  const host = element.style, view = element.ownerDocument.defaultView
  host.setProperty('overflow', 'visible', 'important'); host.removeProperty('background-image')
  if (view?.getComputedStyle(element).position === 'static') host.setProperty('position', 'relative', 'important')
  const style = ink.style, [left, top] = paddingOrigin(element)
  for (const [name, value] of Object.entries({ all: 'initial', position: 'absolute', display: 'block', left: `${tile.x - left}px`, top: `${tile.y - top}px`, width: `${tile.width}px`, height: `${tile.height}px`,
    'background-image': `url("${cssUrl}")`, 'background-repeat': 'no-repeat', 'background-size': '100% 100%' })) style.setProperty(name, value, 'important')
}
