// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { rememberedScrollOffsets, storeScrollOffset, trackedScrollRoots } from "./window-scroll-memory.js"

const scrollOptions = { capture: true, passive: true } as const
const formEventOptions = { capture: true, passive: true } as const
const isFormControl = (tag: string) => tag === "input" || tag === "textarea" || tag === "select" || tag === "option"
const nonScrollableTag = /^(?:span|small|strong|em|b|i|a|br|hr|img|button|label|time|code|input|h[1-6]|option|optgroup|legend|dt|dd|th|td|tr|thead|tbody|colgroup|col|caption|picture|source|video|audio|canvas|iframe|meta|link|style|script)$/
const mayHaveScrollOffset = (el: Element) =>
  el.namespaceURI === "http://www.w3.org/1999/xhtml" &&
  !nonScrollableTag.test(el.localName) &&
  (el.childElementCount > 0 || el.localName === "textarea" || el.localName === "pre")
/** What a window holds but does not show: a hidden part, a closed dialog, an agent's pane beside the ones in view. */
const notShown = "[hidden], dialog:not([open]), [data-out-of-view]"
/** Copy only the presented DOM and media. The kernel's admitted mirror remains the sole browser viewer.
 * A `still` preview is one picture of the source as it is now; it follows no change and costs nothing afterwards. */
export function windowPreview(source: HTMLElement, surface: HTMLElement, options?: { readonly onRefresh?: () => void; readonly still?: boolean }) {
  const view = source.ownerDocument.defaultView!
  const nodes = new Map<Node, Node>()
  const formNodes = new Map<HTMLElement, HTMLElement>()
  const canvasNodes = new Map<HTMLCanvasElement, HTMLCanvasElement>()
  const videoNodes = new Map<HTMLVideoElement, HTMLVideoElement>()
  const styleNodes = new Map<HTMLStyleElement, HTMLStyleElement>()
  const styleCache = new Map<HTMLStyleElement, { readonly text: string; readonly ruleCount: number }>()
  const scrolledNodes = new Set<Element>()
  const documents = new Map<HTMLIFrameElement, { source: Document; copy: Document }>()
  const frames = new Set<HTMLIFrameElement>()
  const roots = new Set<Document | ShadowRoot>()
  const sheets = new Map<Document | ShadowRoot, string>()
  let closed = false
  const observer = new view.MutationObserver(records => {
    if (records.some(record => record.type !== "attributes" || (record.target as Element).localName !== "canvas" || ["width", "height", "class", "style"].includes(record.attributeName ?? ""))) refresh(true)
  })
  const copyScroll = (element: Element, copy: Element): boolean => {
    const top = element.scrollTop, left = element.scrollLeft
    if (copy.scrollTop !== top || copy.scrollLeft !== left) {
      // Replaying author smooth scrolling makes the copy chase the already presented position.
      if (typeof copy.scrollTo === "function") copy.scrollTo({ top, left, behavior: "instant" })
      else { copy.scrollTop = top; copy.scrollLeft = left }
    }
    return storeScrollOffset(element, top, left)
  }
  const scroll = (event: Event) => {
    if (source.closest("[hidden]")) return
    const original = event.target as Node
    const element = original.nodeType === 9 ? (original as Document).scrollingElement : original as Element
    const copy = element && nodes.get(element) as Element | undefined
    if (element && copy) {
      if (copyScroll(element, copy)) scrolledNodes.add(element)
      else scrolledNodes.delete(element)
    }
  }
  const syncFormControl = (original: Element) => {
    const borrowed = formNodes.get(original as HTMLElement)
    if (!borrowed) return
    const field = original as HTMLInputElement & HTMLOptionElement, target = borrowed as typeof field
    if (target.value !== field.value) target.value = field.value
    if ("checked" in field && target.checked !== field.checked) target.checked = field.checked
    if ("selected" in field && target.selected !== field.selected) target.selected = field.selected
  }
  const onFormEvent = (event: Event) => {
    if (closed) return
    const target = event.target as Element | null
    if (!target || target.nodeType !== 1) return
    if (target.localName === "select") {
      syncFormControl(target)
      for (const option of (target as HTMLSelectElement).options) syncFormControl(option)
    } else {
      syncFormControl(target)
    }
  }
  const watch = (root: Document | ShadowRoot) => {
    if (!roots.has(root)) {
      roots.add(root)
      root.addEventListener("scroll", scroll, scrollOptions)
      root.addEventListener("input", onFormEvent, formEventOptions)
      root.addEventListener("change", onFormEvent, formEventOptions)
    }
  }
  source.addEventListener("scroll", scroll, scrollOptions)
  source.addEventListener("input", onFormEvent, formEventOptions)
  source.addEventListener("change", onFormEvent, formEventOptions)
  const loaded = () => refresh(true)
  const isOmittedPreviewNode = (node: Node): boolean => node !== source && node.nodeType === 1 && (node as Element).matches(notShown)
  /** Copies the source without what it does not show: in one piece, except along the way to each part that is left out. */
  const copyShown = (doc: Document): HTMLElement => {
    const ways = new Set<Node>()
    for (const part of source.querySelectorAll(notShown)) for (let above = part.parentNode; above && !ways.has(above); above = above.parentNode) { ways.add(above); if (above === source) break }
    const copyOf = (original: Node): Node => {
      if (!ways.has(original)) return doc.importNode(original, true)
      const copy = doc.importNode(original, false)
      for (const child of original.childNodes) if (!isOmittedPreviewNode(child)) copy.appendChild(copyOf(child))
      return copy
    }
    return copyOf(source) as HTMLElement
  }
  const children = (original: Node, copy: Node, seen: Set<Node>, deferredFrames?: Array<readonly [HTMLIFrameElement, HTMLIFrameElement]>) => {
    let next = copy.firstChild
    for (const child of original.childNodes) {
      if (isOmittedPreviewNode(child)) continue
      const borrowed = sync(child, copy.ownerDocument!, seen)
      if (borrowed !== next) copy.insertBefore(borrowed, next)
      next = borrowed.nextSibling
      children(child, borrowed, seen, deferredFrames)
      nested(child, borrowed, seen, deferredFrames)
    }
    while (next) { const removed = next; next = next.nextSibling; copy.removeChild(removed) }
  }
  const sync = (original: Node, doc: Document, seen: Set<Node>): Node => {
    seen.add(original)
    let copy = nodes.get(original)
    const isNew = !copy
    if (!copy) {
      copy = doc.importNode(original, false)
      if (copy.nodeType === 1) {
        const tag = (copy as Element).localName
        if (tag === "iframe") {
          // Never reload the source URL or its empty srcdoc. Populate the script-free document after attachment.
          ;(copy as Element).removeAttribute("src"); (copy as Element).removeAttribute("srcdoc")
        } else if (isFormControl(tag)) {
          formNodes.set(original as HTMLElement, copy as HTMLElement)
        } else if (tag === "canvas") {
          canvasNodes.set(original as HTMLCanvasElement, copy as HTMLCanvasElement)
        } else if (tag === "video") {
          videoNodes.set(original as HTMLVideoElement, copy as HTMLVideoElement)
        } else if (tag === "style") {
          styleNodes.set(original as HTMLStyleElement, copy as HTMLStyleElement)
        }
      }
      nodes.set(original, copy)
    }
    if (!isNew) {
      if (original.nodeType === 1) {
        const element = original as Element, borrowed = copy as Element
        if (borrowed.attributes.length > 0) {
          for (const attr of [...borrowed.attributes]) if (!element.hasAttribute(attr.name)) borrowed.removeAttribute(attr.name)
        }
        const isFrame = element.localName === "iframe"
        for (const attr of element.attributes) {
          if (isFrame && (attr.name === "src" || attr.name === "srcdoc")) continue
          if (borrowed.getAttribute(attr.name) !== attr.value) borrowed.setAttribute(attr.name, attr.value)
        }
      } else if (copy.nodeValue !== original.nodeValue) copy.nodeValue = original.nodeValue
    }
    return copy
  }
  const registerClonedTree = (original: Node, copy: Node, seen: Set<Node>, deferredFrames: Array<readonly [HTMLIFrameElement, HTMLIFrameElement]>) => {
    seen.add(original)
    nodes.set(original, copy)
    if (original.nodeType === 1) {
      const element = original as HTMLElement, borrowed = copy as HTMLElement
      const tag = borrowed.localName
      if (tag === "iframe") {
        borrowed.removeAttribute("src"); borrowed.removeAttribute("srcdoc")
        if (element.getAttribute("sandbox") === "allow-same-origin") {
          deferredFrames.push([element as HTMLIFrameElement, borrowed as HTMLIFrameElement])
        }
      } else if (isFormControl(tag)) {
        formNodes.set(element, borrowed)
      } else if (tag === "canvas") {
        canvasNodes.set(element as HTMLCanvasElement, borrowed as HTMLCanvasElement)
      } else if (tag === "video") {
        videoNodes.set(element as HTMLVideoElement, borrowed as HTMLVideoElement)
      } else if (tag === "style") {
        styleNodes.set(element as HTMLStyleElement, borrowed as HTMLStyleElement)
      }
      if (element.shadowRoot) {
        const shadow = borrowed.shadowRoot ?? borrowed.attachShadow({ mode: "open" })
        nodes.set(element.shadowRoot, shadow); seen.add(element.shadowRoot); watch(element.shadowRoot)
        children(element.shadowRoot, shadow, seen, deferredFrames)
      }
    }
    let copyChild = copy.firstChild
    for (const child of original.childNodes) {
      if (isOmittedPreviewNode(child)) continue
      registerClonedTree(child, copyChild!, seen, deferredFrames)
      copyChild = copyChild!.nextSibling
    }
  }
  const syncFrame = (frame: HTMLIFrameElement, target: HTMLIFrameElement, seen: Set<Node>) => {
    if (!frames.has(frame)) { frames.add(frame); frame.addEventListener("load", loaded) }
    const doc = frame.contentDocument
    if (!doc?.documentElement || !target.contentDocument) return
    let entry = documents.get(frame)
    if (!entry || entry.source !== doc || entry.copy !== target.contentDocument) {
      const preview = target.contentDocument
      const doctype = doc.doctype ? new view.XMLSerializer().serializeToString(doc.doctype) : ""
      const policy = doc.querySelector('meta[http-equiv="Content-Security-Policy"]')
      const csp = policy ? new view.XMLSerializer().serializeToString(policy) : ""
      preview.open(); preview.write(`${doctype}<html><head>${csp}</head><body></body></html>`); preview.close()
      entry = { source: doc, copy: preview }; documents.set(frame, entry)
    }
    nodes.set(doc, entry.copy); seen.add(doc); watch(doc)
    const root = sync(doc.documentElement, entry.copy, seen)
    if (entry.copy.documentElement !== root) entry.copy.replaceChild(root, entry.copy.documentElement)
    children(doc.documentElement, root, seen)
    nested(doc.documentElement, root, seen)
  }
  const nested = (original: Node, copy: Node, seen: Set<Node>, deferredFrames?: Array<readonly [HTMLIFrameElement, HTMLIFrameElement]>) => {
    if (original.nodeType !== 1) return
    const element = original as HTMLElement, borrowed = copy as HTMLElement
    if (element.shadowRoot) {
      const shadow = borrowed.shadowRoot ?? borrowed.attachShadow({ mode: "open" })
      nodes.set(element.shadowRoot, shadow); seen.add(element.shadowRoot); watch(element.shadowRoot)
      children(element.shadowRoot, shadow, seen, deferredFrames)
    }
    if (element.localName !== "iframe") return
    const frame = element as HTMLIFrameElement, target = borrowed as HTMLIFrameElement
    // Mirror documents (including nested frames) have this exact script-free sandbox. Other frames stay inert.
    if (frame.getAttribute("sandbox") !== "allow-same-origin") return
    if (deferredFrames) {
      deferredFrames.push([frame, target])
      return
    }
    syncFrame(frame, target, seen)
  }
  const styles = (force = false) => {
    for (const [styleNode, copy] of styleNodes) {
      const sheet = styleNode.sheet
      if (!sheet) continue
      const styleText = styleNode.textContent ?? ""
      const ruleCount = sheet.cssRules.length
      const cached = styleCache.get(styleNode)
      if (!force && styleText && cached && cached.text === styleText && cached.ruleCount === ruleCount) continue
      const text = [...sheet.cssRules].map(rule => rule.cssText).join("\n")
      styleCache.set(styleNode, { text: styleText, ruleCount })
      if (copy.textContent !== text) copy.textContent = text
    }
    for (const root of roots) {
      const adopted = root.adoptedStyleSheets ?? []
      if (adopted.length === 0 && !sheets.has(root)) continue
      const text = adopted.map(sheet => [...sheet.cssRules].map(rule => rule.cssText).join("\n"))
      const signature = JSON.stringify(text)
      if (sheets.get(root) === signature) continue
      const copy = nodes.get(root) as Document | ShadowRoot
      const owner = copy.nodeType === 9 ? copy as Document : copy.ownerDocument!
      const Sheet = owner.defaultView?.CSSStyleSheet
      if (Sheet && "adoptedStyleSheets" in copy) copy.adoptedStyleSheets = text.map(css => { const sheet = new Sheet(); sheet.replaceSync(css); return sheet })
      sheets.set(root, signature)
    }
  }
  const paint = (force = false, syncSourceScroll = true) => {
    const syncVisibleScroll = syncSourceScroll && !source.closest("[hidden]")
    if (syncVisibleScroll) {
      const sourceCopy = nodes.get(source) as Element | undefined
      if (sourceCopy) copyScroll(source, sourceCopy)
      for (const root of roots) {
        if (root.nodeType !== 9) continue
        const scrolling = (root as Document).scrollingElement
        const copy = scrolling && nodes.get(scrolling) as Element | undefined
        if (scrolling && copy) copyScroll(scrolling, copy)
      }
      for (const element of scrolledNodes) {
        const copy = nodes.get(element) as Element | undefined
        if (!copy || !copyScroll(element, copy)) scrolledNodes.delete(element)
      }
    }
    for (const [element, borrowed] of formNodes) {
      // Values here already carry the mirror's observation protection; never read the source browser.
      const field = element as HTMLInputElement & HTMLOptionElement, target = borrowed as typeof field
      if (target.value !== field.value) target.value = field.value
      if ("checked" in field && target.checked !== field.checked) target.checked = field.checked
      if ("selected" in field && target.selected !== field.selected) target.selected = field.selected
    }
    for (const [canvas, target] of canvasNodes) {
      if (!canvas.width || !canvas.height) continue
      if (target.width !== canvas.width) target.width = canvas.width
      if (target.height !== canvas.height) target.height = canvas.height
      target.getContext("2d")?.drawImage(canvas, 0, 0)
    }
    if (!options?.still) for (const [video, target] of videoNodes) {
      if (target.srcObject !== video.srcObject) {
        target.srcObject = video.srcObject; target.muted = true; target.autoplay = true
        if (target.srcObject) void target.play().catch(() => {})
      }
    }
    styles(force)
  }
  function refresh(notify = false) {
    if (closed) return
    const seen = new Set<Node>()
    let body = nodes.get(source) as HTMLElement | undefined
    const needsAttach = !body || surface.firstChild !== body
    const deferredFrames = needsAttach ? [] as Array<readonly [HTMLIFrameElement, HTMLIFrameElement]> : undefined
    if (!body) {
      body = copyShown(surface.ownerDocument)
      registerClonedTree(source, body, seen, deferredFrames!)
    } else {
      body = sync(source, surface.ownerDocument, seen) as HTMLElement
      children(source, body, seen, deferredFrames)
      nested(source, body, seen, deferredFrames)
    }
    body.style.height = "100%"
    for (const [original, copy] of nodes) if (!seen.has(original)) {
      if (copy.nodeType === 1) {
        const tag = (copy as Element).localName
        if (tag === "video") { (copy as HTMLVideoElement).srcObject = null; videoNodes.delete(original as HTMLVideoElement) }
        else if (isFormControl(tag)) formNodes.delete(original as HTMLElement)
        else if (tag === "canvas") canvasNodes.delete(original as HTMLCanvasElement)
        else if (tag === "style") { styleNodes.delete(original as HTMLStyleElement); styleCache.delete(original as HTMLStyleElement) }
        scrolledNodes.delete(original as Element)
      }
      nodes.delete(original)
    }
    for (const frame of frames) if (!seen.has(frame)) { frame.removeEventListener("load", loaded); frames.delete(frame); documents.delete(frame) }
    for (const root of roots) if (!seen.has(root)) {
      root.removeEventListener("scroll", scroll, scrollOptions)
      root.removeEventListener("input", onFormEvent, formEventOptions)
      root.removeEventListener("change", onFormEvent, formEventOptions)
      roots.delete(root)
      sheets.delete(root)
    }
    // Read scroll offsets from the clean source tree BEFORE attaching `body` to `surface`.
    // For hidden (`content-visibility: hidden`) window subtrees, restore offsets remembered while visible
    // instead of reading `scrollTop`/`scrollLeft` from the hidden DOM (which forces synchronous layout; Row 1394).
    // For visible WindowView-tracked frames, probe only the outer `source` root directly and restore nested scrollers
    // from `rememberedScrollOffsets` so off-screen `content-visibility: auto` rows stay skipped (Row 1394).
    const sourceHidden = Boolean(source.closest("[hidden]"))
    const hostWindow = source.closest("[data-window-id]")
    const sourceTracked = trackedScrollRoots.has(source) || (hostWindow !== null && trackedScrollRoots.has(hostWindow))
    const pendingScrolls: Array<{ readonly original: Element; readonly copy: Element; readonly top: number; readonly left: number }> = []
    const collectScrolls = (skip?: ReadonlySet<Node>) => {
      const iframePass = skip !== undefined
      for (const [original, copy] of nodes) {
        if (skip?.has(original) || original.nodeType !== 1) continue
        const el = original as Element
        if (sourceHidden || (!iframePass && sourceTracked && el !== source)) {
          const saved = rememberedScrollOffsets.get(el)
          if (saved) pendingScrolls.push({ original: el, copy: copy as Element, top: saved.top, left: saved.left })
          continue
        }
        if (!mayHaveScrollOffset(el)) continue
        const top = el.scrollTop, left = el.scrollLeft
        if (storeScrollOffset(el, top, left)) pendingScrolls.push({ original: el, copy: copy as Element, top, left })
      }
    }
    collectScrolls()
    if (needsAttach) surface.replaceChildren(body)
    if (deferredFrames?.length) {
      const beforeFrameNodes = new Set(nodes.keys())
      for (const [frame, target] of deferredFrames) syncFrame(frame, target, seen)
      collectScrolls(beforeFrameNodes)
    }
    for (const { original, copy, top, left } of pendingScrolls) {
      if (typeof copy.scrollTo === "function") copy.scrollTo({ top, left, behavior: "instant" })
      else { copy.scrollTop = top; copy.scrollLeft = left }
      scrolledNodes.add(original)
    }
    observer.disconnect()
    observer.observe(source, { childList: true, subtree: true, characterData: true, attributes: true })
    for (const root of roots) observer.observe(root, { childList: true, subtree: true, characterData: true, attributes: true })
    paint(true, !needsAttach)
    if (notify) options?.onRefresh?.()
  }
  const stopFollowing = () => {
    closed = true; observer.disconnect()
    source.removeEventListener("scroll", scroll, scrollOptions)
    source.removeEventListener("input", onFormEvent, formEventOptions)
    source.removeEventListener("change", onFormEvent, formEventOptions)
    for (const root of roots) {
      root.removeEventListener("scroll", scroll, scrollOptions)
      root.removeEventListener("input", onFormEvent, formEventOptions)
      root.removeEventListener("change", onFormEvent, formEventOptions)
    }
    for (const frame of frames) frame.removeEventListener("load", loaded)
  }
  // The source's stream may stop as soon as the still picture covers it: hold the frame, never the stream.
  // The frame is the copy's poster: a mirrored page runs no script and Chrome paints no canvas in it.
  const holdVideoFrames = () => {
    for (const [video, copy] of videoNodes) {
      if (video.readyState < 2 || !video.videoWidth || !video.videoHeight) continue
      try {
        const frame = view.document.createElement("canvas")
        frame.width = video.videoWidth; frame.height = video.videoHeight
        frame.getContext("2d")?.drawImage(video, 0, 0)
        const poster = frame.toDataURL("image/webp", 0.8)
        if (poster.startsWith("data:image/")) copy.poster = poster
      } catch {
        // Cross-origin or unreadable video frames cannot be exported to a data URL; keep the element without a live stream.
      }
    }
    videoNodes.clear()
  }
  refresh()
  if (options?.still) { stopFollowing(); holdVideoFrames() }
  // Only canvas and video paint frames without DOM mutations or form events.
  // Form controls sync via capture input/change listeners; stylesheets sync on refresh/mutations.
  const needsFrameSync = () => !options?.still && (canvasNodes.size > 0 || videoNodes.size > 0)
  return {
    paint: () => paint(false),
    needsFrameSync,
    close() {
      stopFollowing()
      for (const copy of videoNodes.values()) copy.srcObject = null
      nodes.clear(); formNodes.clear(); canvasNodes.clear(); videoNodes.clear(); styleNodes.clear(); styleCache.clear(); scrolledNodes.clear()
      documents.clear(); roots.clear(); frames.clear(); sheets.clear()
      // Skip live-DOM teardown when the preview host has already been detached by React unmount.
      if (surface.isConnected) surface.replaceChildren()
    },
  }
}
