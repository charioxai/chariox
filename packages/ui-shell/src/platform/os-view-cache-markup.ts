// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { hideCachedStatus } from "./os-view-cache-status.js"
// retain the existing presentation without executable controls or external resources.
import { inertTerminalViewHtml, inertTerminalViewHtmlInSlices, inSlices, layoutProperties, svgPaintProperties, type CopyYield } from "../terminal/terminal-view-cache-html.js"
const tableParts = new Set(["tr", "td", "th", "thead", "tbody", "tfoot", "caption", "colgroup", "col"])
const offsets = ["top", "right", "bottom", "left", "transform"]
const boxProperties = ["display", "position", ...offsets, "width", "height", "margin", "flex"]
const svgChildProperties = ["display", "opacity", "visibility", "transform", "transform-origin", "color", ...svgPaintProperties]
const defaultLayoutValues: Readonly<Record<string, string>> = {
  "min-width": "auto", "min-height": "auto", "max-width": "none", "max-height": "none",
  flex: "0 1 auto", "flex-direction": "row", "flex-wrap": "nowrap", order: "0",
  "align-items": "normal", "align-self": "auto", "align-content": "normal",
  "justify-content": "normal", "justify-items": "normal", "justify-self": "auto",
  gap: "normal", "border-radius": "0px",
  "grid-template-columns": "none", "grid-template-rows": "none", "grid-column": "auto", "grid-row": "auto",
  "table-layout": "auto",
}

/**
 * The element's markup with its computed presentation inlined, or null when it is too large to keep. A copy of a whole
 * transcript takes longer than a frame, so with `yieldNow` it is made in slices between which the browser draws; it is null
 * as well when `yieldNow` stopped it because the page changed meanwhile.
 *
 * Only what a person sees is copied: an element outside the window, or clipped away by a scroller that holds it, is replaced
 * by a box of its size, and a hidden one by a hidden box, so every window keeps its length and its place however much it lists.
 */
export async function osViewCacheMarkup(element: HTMLElement, address?: string, yieldNow?: CopyYield, maxBytes = 512 * 1024): Promise<string | null> {
  const doc = element.ownerDocument, view = doc.defaultView!, clone = element.cloneNode(true) as HTMLElement
  const pairs: (readonly [HTMLElement, HTMLElement])[] = []
  const walk = async (source: HTMLElement, copy: HTMLElement, clip: Area): Promise<boolean> => {
    pairs.push([source, copy])
    // Its rows were copied as they sit in its viewport, so a scrolled list keeps its offset; the first paint scrolls the copy back there.
    if (source.scrollTop || source.scrollLeft) copy.setAttribute("data-cached-scroll", `${Math.round(source.scrollTop)} ${Math.round(source.scrollLeft)}`)
    const twins = [...copy.children] as HTMLElement[]
    for (const [index, child] of ([...source.children] as HTMLElement[]).entries()) {
      if (yieldNow && !await yieldNow()) return false
      const area = child.getBoundingClientRect(), css = view.getComputedStyle(child)
      // An inline element stays (a box in its place would change how its line wraps), and so does an SVG one (no HTML box can stand in it).
      // A transformed container that does not clip its overflow (such as a panned/zoomed canvas viewport) can have its own box outside `clip`
      // while descendants it positions paint inside `clip`; descend so each descendant is tested against `clip` on its own box.
      if (css.display === "inline" || child instanceof view.SVGElement || !hidden(area, css) && (!outside(area, clip) || overflows(child, area, css))) {
        if (!await walk(child, twins[index]!, clips(css) ? meet(clip, area) : clip)) return false
        continue
      }
      // A table part stays one: the parser moves any other element out of a table.
      const box = doc.createElement(tableParts.has(child.localName) ? child.localName : "div")
      for (const property of boxProperties) box.style.setProperty(property, css.getPropertyValue(property))
      // A row without a cell has no height of its own.
      if (box.localName === "tr") { const cell = doc.createElement("td"); cell.style.setProperty("height", css.getPropertyValue("height")); cell.style.setProperty("padding", "0"); box.append(cell) }
      twins[index]!.replaceWith(box)
    }
    return true
  }
  if (!await walk(element, clone, element.getBoundingClientRect())) return null
  if (pairs.length > 1200) return null
  const sourceOf = new Map(pairs.map(([source, copy]) => [copy, source] as const))
  const copyStyle = (index: number) => {
    const [source, copy] = pairs[index]!
    const css = view.getComputedStyle(source)
    const isSvg = source instanceof view.SVGElement
    const tag = source.localName
    const noTransform = css.transform === "none"
    copy.removeAttribute("style")
    if (isSvg && tag !== "svg") {
      // Inner SVG primitives (<path>, <circle>, <g>, ...) ignore HTML box-model and typography rules; keeping only their paint, visibility and transform shrinks first-paint work.
      for (const property of svgChildProperties) {
        if (noTransform && property === "transform-origin") continue
        const value = css.getPropertyValue(property)
        if (value) copy.style?.setProperty(property, value)
      }
      return
    }
    const isStatic = css.position === "static"
    const isTable = css.display === "table" || css.display === "inline-table" || tag === "table"
    const hasFlex = css.getPropertyValue("flex") !== ""
    for (const property of isSvg ? [...layoutProperties, ...svgPaintProperties] : layoutProperties) {
      // Skip non-applicable and non-inherited default declarations so cached markup stays small and the first-paint sanitizer hits its single-parse fast path. Keep every inherited text property (text-transform, font-variant, letter-spacing, list-style-type) and text-overflow intact.
      if (isStatic && (property === "top" || property === "right" || property === "bottom" || property === "left")) continue
      if (noTransform && property === "transform-origin") continue
      if (hasFlex && (property === "flex-shrink" || property === "flex-grow" || property === "flex-basis")) continue
      const value = css.getPropertyValue(property)
      if (!value || defaultLayoutValues[property] === value) continue
      if ((property === "border-top" || property === "border-right" || property === "border-bottom" || property === "border-left") && value.startsWith("0px none ") && tag !== "hr" && tag !== "input") continue
      if (property === "text-decoration" && (value === "none" || value.startsWith("none ")) && tag !== "a") continue
      if (property === "vertical-align" && value === "baseline" && !tableParts.has(tag) && tag !== "sub" && tag !== "sup") continue
      if (!isTable && (property === "border-collapse" && value === "separate" || property === "border-spacing" && (value === "0px" || value === "0px 0px"))) continue
      copy.style?.setProperty(property, value)
    }
    // The cached copy is placed by its holder, not by the offsets its original has in the page.
    if (index === 0) for (const property of offsets) copy.style?.removeProperty(property)
  }
  if (yieldNow) { if (!await inSlices(pairs.keys(), copyStyle, yieldNow)) return null }
  else pairs.forEach((_pair, index) => copyStyle(index))
  // A saved view is old by the time it is drawn: it must not claim a status. A kernel or agent dot keeps its place but is not drawn, so
  // the first frame never shows a stale green, spinner or error before the live view draws the true one.
  hideCachedStatus(clone)
  // The copy stands on the page's own background, which is the colour the live view has behind it.
  const behind = backdrop(element)
  if (behind && isClear(view.getComputedStyle(element).backgroundColor)) clone.style.setProperty("background-color", behind)
  for (const control of [clone, ...clone.querySelectorAll<HTMLElement>("button,form,input,select,textarea")].reverse()) {
    if (!["BUTTON", "FORM", "INPUT", "SELECT", "TEXTAREA"].includes(control.tagName) || control.tagName === "INPUT" && (control as HTMLInputElement).type === "checkbox") continue
    const replacement = doc.createElement("div")
    replacement.className = control.className; replacement.style.cssText = control.style.cssText
    if (control.tagName === "INPUT") {
      const input = control as HTMLInputElement
      const value = input.type === "password" ? "" : address ?? input.value
      const source = sourceOf.get(control) as HTMLInputElement | undefined
      if (value) replacement.textContent = value
      else if (input.type !== "password" && input.placeholder) {
        replacement.textContent = input.placeholder
        const hintColor = source ? view.getComputedStyle(source, "::placeholder").color : ""
        if (hintColor) replacement.style.setProperty("color", hintColor)
      }
    } else if (control.tagName === "TEXTAREA") {
      const source = sourceOf.get(control) as HTMLTextAreaElement
      if (source.value) replacement.textContent = source.value
      else if (source.placeholder) {
        replacement.textContent = source.placeholder
        const hintColor = view.getComputedStyle(source, "::placeholder").color
        if (hintColor) replacement.style.setProperty("color", hintColor)
      }
    } else if (control.tagName === "SELECT") {
      const select = sourceOf.get(control) as HTMLSelectElement
      replacement.textContent = select.selectedOptions?.[0]?.textContent ?? select.options?.[select.selectedIndex]?.textContent ?? ""
    } else replacement.replaceChildren(...control.childNodes)
    if (control === clone) { const holder = doc.createElement("div"); holder.append(replacement); return inertMarkup(doc, holder.innerHTML, maxBytes, yieldNow) }
    control.replaceWith(replacement)
  }
  return inertMarkup(doc, clone.outerHTML, maxBytes, yieldNow)
}
async function inertMarkup(doc: Document, html: string, maxBytes: number, yieldNow?: CopyYield): Promise<string | null> {
  const content = yieldNow ? await inertTerminalViewHtmlInSlices(doc, html, true, yieldNow) : inertTerminalViewHtml(doc, html, true)
  if (!content) return null
  const holder = doc.createElement("div"); holder.append(content)
  return holder.innerHTML.length <= maxBytes ? holder.innerHTML : null
}

type Area = Pick<DOMRect, "left" | "top" | "right" | "bottom">
const clips = (css: CSSStyleDeclaration) => /hidden|auto|scroll|clip/.test(css.overflow)
const hidden = (area: DOMRect, css: CSSStyleDeclaration) => area.width === 0 && area.height === 0 && css.display === "none"
const outside = (area: DOMRect, clip: Area) => (area.width > 0 || area.height > 0) && (area.bottom <= clip.top || area.top >= clip.bottom || area.right <= clip.left || area.left >= clip.right)
const overflows = (el: HTMLElement, area: DOMRect, css: CSSStyleDeclaration) =>
  !clips(css) && (
    el.scrollWidth > el.clientWidth
    || el.scrollHeight > el.clientHeight
    || (area.width === 0 || area.height === 0) && el.childElementCount > 0
    || css.transform !== "none" && [...el.children].some(c => { const r = c.getBoundingClientRect(); return r.width === 0 || r.height === 0 })
  )
const meet = (a: Area, b: Area): Area => ({ left: Math.max(a.left, b.left), top: Math.max(a.top, b.top), right: Math.min(a.right, b.right), bottom: Math.min(a.bottom, b.bottom) })
const isClear = (color: string) => color === "" || color === "transparent" || /^rgba\(.*,\s*0\)$/.test(color)
/** The first colour behind the element that is not clear. */
const backdrop = (element: HTMLElement): string | null => {
  for (let e: HTMLElement | null = element; e; e = e.parentElement) {
    const color = e.ownerDocument.defaultView!.getComputedStyle(e).backgroundColor
    if (!isClear(color)) return color
  }
  return null
}
