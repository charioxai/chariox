// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { Rect } from "./geometry.js"

// Shared by DOM quote admission, rasterization and the final compositor. A
// protected ancestor covers descendants, including ordinary text credentials.
// Snapshot before signed native-App code runs. Page overrides of DOM getters
// cannot disable protected ancestry, inventory or compositor mask geometry.
const apply = Reflect.apply
const elementClosest = typeof Element === "undefined" ? null : Element.prototype.closest
const elementBounds = typeof Element === "undefined" ? null : Element.prototype.getBoundingClientRect
const documentQuery = typeof Document === "undefined" ? null : Document.prototype.querySelectorAll
const elementQuery = typeof Element === "undefined" ? null : Element.prototype.querySelectorAll
const computed = typeof window === "undefined" ? null : window.getComputedStyle.bind(window)
export function captureClosest(element: Element, selector: string): Element | null {
  return elementClosest ? apply(elementClosest, element, [selector]) : element.closest(selector)
}
export function captureBounds(element: Element): DOMRect {
  return elementBounds ? apply(elementBounds, element, []) : element.getBoundingClientRect()
}
function query(root: Document | Element, selector: string): NodeListOf<Element> {
  const fn = root.nodeType === 9 ? documentQuery : elementQuery
  return fn ? apply(fn, root, [selector]) : root.querySelectorAll(selector)
}

export const protectedSelector = [
  '[data-chariox-observation-protected]', '[data-sensitive]', '[data-screenshot-sensitive]', '[data-credential-field]',
  '[data-vault-panel]', '[data-passkey-popup-root]',
  'input[type="password"]', 'input[autocomplete="current-password"]', 'input[autocomplete="new-password"]', 'input[autocomplete="one-time-code"]',
  'input[autocomplete="cc-number"]', 'input[autocomplete="cc-csc"]',
].join(",")
export const privateOverlaySelector = '[data-screenshot-overlay],[data-notes-overlay]'
export function protectedCaptureRects(root: Document = document): Rect[] {
  const elements = new Set<Element>()
  for (const protectedRoot of query(root, protectedSelector)) {
    elements.add(protectedRoot)
    // Include descendants: overflow, display:contents and top-layer dialogs can
    // paint outside (or without) the protected ancestor's own layout box.
    for (const child of query(protectedRoot, "*")) elements.add(child)
  }
  return Array.from(elements).flatMap(element => {
    if (captureClosest(element, privateOverlaySelector)) return []
    const style = (computed ?? root.defaultView!.getComputedStyle.bind(root.defaultView))(element)
    if (style.display === "none" || style.visibility === "hidden") return []
    const b = captureBounds(element)
    return b.width > 0 && b.height > 0 ? [{ x: b.x, y: b.y, width: b.width, height: b.height }] : []
  })
}
export function paintProtection(context: CanvasRenderingContext2D, region: Rect, masks: readonly Rect[]) {
  context.save()
  context.globalAlpha = 1
  context.globalCompositeOperation = "source-over"
  context.fillStyle = "black"
  for (const b of masks) {
    const left = Math.floor(b.x - region.x), top = Math.floor(b.y - region.y)
    context.fillRect(left, top, Math.ceil(b.x + b.width - region.x) - left, Math.ceil(b.y + b.height - region.y) - top)
  }
  context.restore()
}

/** Preserve layout without copying protected attributes, text or CSS URLs. */
export function protectedPlaceholderStyle(element: Element, style: CSSStyleDeclaration, offset={x:0,y:0}): string {
  const properties = ['display','position','top','right','bottom','left','z-index','order',
    'margin-top','margin-right','margin-bottom','margin-left','vertical-align','float','clear',
    'flex','flex-basis','flex-grow','flex-shrink','align-self','justify-self','grid-area','grid-column','grid-row',
    'transform','transform-origin','visibility','overflow','clip-path']
  // clip-path may carry an external URL; keep only URL-free layout values.
  const layout = properties.flatMap(property => {
    const value = style.getPropertyValue(property)
    return value && !/url\s*\(/i.test(value) ? [property + ':' + value + ';'] : []
  }).join('')
  const b = captureBounds(element)
  const topLayer = element.tagName === "DIALOG" && (element as HTMLDialogElement).open
  const fixed = style.position === "fixed" || topLayer
    ? `position:fixed;left:${b.x+offset.x}px;top:${b.y+offset.y}px;margin:0;z-index:${topLayer?100000:style.zIndex};` : ''
  return layout + (style.display === 'inline' ? 'display:inline-block;' : '') + `width:${b.width}px;height:${b.height}px;box-sizing:border-box;background:black;color:transparent;border:0;` + fixed
}
