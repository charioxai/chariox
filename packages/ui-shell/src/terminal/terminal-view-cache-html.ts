// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// cache text and presentation, never executable controls.
const tags = new Set("div span section article figure figcaption p pre code ol ul li em strong b i s del blockquote hr br table caption colgroup col thead tbody tfoot tr td th h1 h2 h3 h4 h5 h6 kbd samp sub sup details summary svg path circle rect line polyline polygon g img input".split(" "))
const removedTags = new Set(["script", "style", "iframe", "object", "embed", "form", "textarea", "select", "option", "link", "meta", "base"])
const layoutOnlyTags = new Set(["header", "footer", "nav", "aside", "main", "a", "small", "label", "abbr", "time"])
const cachedKeyAttributes = new Set(["data-entry-key", "data-turn-key", "data-sidebar-row", "data-cached-entry-key", "data-cached-turn-key", "data-cached-sidebar-row"])
const svgAttributes = new Set(["viewBox", "d", "cx", "cy", "r", "x", "y", "x1", "y1", "x2", "y2", "width", "height", "points", "fill", "stroke", "stroke-width"])

/** The presentation a cached copy keeps from each element's computed style. */
export const layoutProperties = "display position top right bottom left box-sizing width height min-width min-height max-width max-height flex flex-direction flex-wrap flex-shrink flex-grow flex-basis order align-items align-self align-content justify-content justify-items justify-self gap padding margin border-top border-right border-bottom border-left border-radius opacity visibility transform transform-origin color background-color font-family font-size font-weight font-style font-variant line-height letter-spacing white-space overflow overflow-wrap word-break text-align text-transform text-decoration vertical-align list-style-type grid-template-columns grid-template-rows grid-column grid-row border-collapse border-spacing table-layout text-overflow".split(" ")
/** What an icon is drawn with: its stylesheet gives it, so the copy has to carry it. */
export const svgPaintProperties = ["fill", "stroke", "stroke-width", "stroke-linecap", "stroke-linejoin"]
const svgLayoutProperties = [...layoutProperties, ...svgPaintProperties]
const colorProperties = ["color", "background-color"]
const EMPTY_STYLE: readonly (readonly [string, string])[] = []
const UNSAFE_STYLE_VALUE = /url\s*\(|expression|javascript/i

export function inertTerminalViewHtml(document: Document, html: string, layout = false): DocumentFragment {
  const { content, elements } = parsed(document, html)
  for (const element of elements) inertElement(document, element, layout)
  return content
}

/** Asked after each step of a long copy: answers false once the copy is no longer wanted. */
export type CopyYield = () => Promise<boolean>
/** How much work runs before the browser gets its frame. */
const sliceMs = 8

/**
 * The yield of one copy, however many panes it spans: the browser gets a frame once a slice's time is up, counted from its
 * last frame. A clock per pane never let a copy of many small panes draw at all (one 150 ms task after each Room switch).
 */
export function copySlices(wanted: () => boolean): CopyYield {
  let start = performance.now()
  return async () => {
    if (performance.now() - start < sliceMs) return true
    await new Promise(resolve => setTimeout(resolve, 0))
    start = performance.now()
    return wanted()
  }
}

/** Runs `step` on each item, asking `yieldNow` after each; false once `yieldNow` stops the work. */
export async function inSlices<T>(items: Iterable<T>, step: (item: T) => void, yieldNow: CopyYield): Promise<boolean> {
  for (const item of items) {
    step(item)
    if (!await yieldNow()) return false
  }
  return true
}

/** `inertTerminalViewHtml` in slices; null when `yieldNow` stopped it. */
export async function inertTerminalViewHtmlInSlices(document: Document, html: string, layout: boolean, yieldNow: CopyYield): Promise<DocumentFragment | null> {
  const { content, elements } = parsed(document, html)
  return await inSlices(elements, element => inertElement(document, element, layout), yieldNow) ? content : null
}

function parsed(document: Document, html: string): { readonly content: DocumentFragment; readonly elements: readonly Element[] } {
  const template = document.createElement("template")
  template.innerHTML = html
  for (const interaction of template.content.querySelectorAll("[data-interaction-id]")) interaction.remove()
  return { content: template.content, elements: [...template.content.querySelectorAll("*")] }
}

/** The presentation kept from an element's own style: its layout when the copy is a layout copy, else its colours. */
function keptStyle(element: Element, layout: boolean): readonly (readonly [string, string])[] {
  // R1-E: an element without a style attribute has nothing to keep; reading its ~70 allowed properties one by one only cost time.
  if (!("style" in element) || !element.hasAttribute("style")) return EMPTY_STYLE
  const keys = layout ? (element.namespaceURI === "http://www.w3.org/2000/svg" ? svgLayoutProperties : layoutProperties) : colorProperties
  const decl = (element as HTMLElement).style
  let kept: (readonly [string, string])[] | null = null
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i]!
    const value = decl.getPropertyValue(key)
    if (value && !UNSAFE_STYLE_VALUE.test(value)) {
      kept ??= []
      kept.push([key, value])
    }
  }
  return kept ?? EMPTY_STYLE
}

function inertElement(document: Document, element: Element, layout: boolean): void {
  const tag = element.localName.toLowerCase()
  if (removedTags.has(tag)) {
    element.remove(); return
  }
  if (tag === "input" && element.getAttribute("type") !== "checkbox") { element.remove(); return }
  if (!tags.has(tag) && !(layout && layoutOnlyTags.has(tag))) {
    const span = document.createElement("span")
    span.replaceChildren(...element.childNodes)
    span.className = element.getAttribute("class") ?? ""
    // What the element looked like carries over: a hover-only label must stay hidden as a span.
    if (layout) applyStyle(span, keptStyle(element, layout))
    element.replaceWith(span)
    return
  }
  const colors = layout || tag !== "svg" ? keptStyle(element, layout) : EMPTY_STYLE
  const isSvg = element.namespaceURI === "http://www.w3.org/2000/svg"
  for (const attribute of [...element.attributes]) {
    const name = attribute.name, value = attribute.value
    const presentation = name === "class" && /^[\w\s:-]*$/.test(value)
      || name === "title" || name === "aria-label"
      || name === "hidden" || name === "open" && tag === "details"
      || (name === "data-collapsed" || name === "data-expanded") && (value === "true" || value === "false")
      || cachedKeyAttributes.has(name)
      || name === "data-cached-scroll" && /^\d+ \d+$/.test(value)
      || isSvg && svgAttributes.has(name) && !/url\s*\(|javascript|data:/i.test(value)
      || tag === "input" && (name === "type" || name === "checked")
      || tag === "img" && (name === "alt" || name === "width" || name === "height")
      || tag === "img" && name === "src" && safeImage(value)
    element.removeAttribute(name)
    if (presentation) element.setAttribute(name === "data-entry-key" ? "data-cached-entry-key"
      : name === "data-turn-key" ? "data-cached-turn-key" : name === "data-sidebar-row" ? "data-cached-sidebar-row" : name, value)
  }
  if (tag === "input") element.setAttribute("disabled", "")
  applyStyle(element as HTMLElement, colors)
}

function applyStyle(element: HTMLElement, style: readonly (readonly [string, string])[]): void {
  // Sanitizer change, security-relevant (R1-E): the kept declarations, filtered exactly as before and in the same order, are written as one
  // style attribute (one parse) instead of one setProperty each. The values are the browser's own serialization of what it parsed. The
  // write stands only when the browser's serialization of the result is that very text; any difference (a merged shorthand, a dropped or
  // reordered declaration, anything the parser read otherwise) falls back to the property-by-property rebuild, so the copy is always the one
  // the rebuild makes.
  if (style.length === 0) return
  let text = ""
  for (let i = 0; i < style.length; i++) {
    const [name, value] = style[i]!
    if (i > 0) text += "; "
    text += `${name}: ${value}`
  }
  text += ";"
  element.setAttribute("style", text)
  if (element.style.cssText === text) return
  element.removeAttribute("style")
  for (let i = 0; i < style.length; i++) {
    const [name, value] = style[i]!
    element.style.setProperty(name, value)
  }
}

// A remote image needs this page's own consent; a cached preview must not fetch it.
function safeImage(value: string): boolean {
  return /^data:image\/(?:png|jpeg|webp);base64,[a-z0-9+/=]+$/i.test(value)
    || /^\/assets\/[\w./-]+$/.test(value) && !value.includes("..")
}
