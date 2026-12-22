// SPDX-License-Identifier: AGPL-3.0-only
// a mirror input refused as stale (its epoch or node reference died with a snapshot or a native document
// change) is re-aimed once at the element of the new copy that matches what the person aimed at. A target that is gone or
// ambiguous drops the input silently: it is never delivered to another element or field.
export class Mirror2InputStale extends Error { constructor(readonly refusal: unknown) { super('stale mirror input') } }
export const staleMirrorInput = (error: unknown): boolean =>
  (error as { code?: unknown } | null)?.code === 'user_domain_stale_reference' || /\bMP-11: stale mirror input epoch\b/.test(String((error as Error | null)?.message ?? ''))

type Print = { tag: string; text: string; attrs: ReadonlyArray<readonly [string, string | null]> }
type ScopeStep = { kind: 'frame' | 'shadow'; host: Print }
export type Aim = Print & { at: readonly [number, number]; anchor: Print | null; scopes: readonly ScopeStep[] }
const ATTRS = ['id', 'name', 'type', 'role', 'aria-label', 'placeholder', 'for', 'title', 'alt'] as const
const INTERACTIVE = 'a,button,input,select,textarea,summary,label,[role=button],[role=link],[role=tab],[role=menuitem],[role=option],[tabindex]'
const CONTROLS = new Set(['input', 'textarea', 'select', 'option', 'button'])
const WHITESPACE_RUN = /\s+/g
const SKIP_TEXT_TAG = new Set(['style', 'script', 'template'])
function collectComposedText(node: Node, out: { text: string; space: boolean }, depth: number): void {
  if (depth > 32 || out.text.length >= 80) return
  if (node.nodeType === 3) {
    const raw = node.nodeValue ?? ''
    for (let i = 0; i < raw.length && out.text.length < 80; i++) {
      const ch = raw[i]!
      if (/\s/.test(ch)) {
        if (out.text.length > 0) out.space = true
      } else {
        if (out.space) {
          out.text += ' '
          out.space = false
          if (out.text.length >= 80) break
        }
        out.text += ch
      }
    }
    return
  }
  if (node.nodeType !== 1 && node.nodeType !== 11) return
  const el = node.nodeType === 1 ? (node as Element) : null
  if (el && SKIP_TEXT_TAG.has(el.localName)) return
  let children: ArrayLike<Node>
  if (el && el.localName === 'slot' && typeof (el as HTMLSlotElement).assignedNodes === 'function') {
    const assigned = (el as HTMLSlotElement).assignedNodes({ flatten: true })
    children = assigned.length ? assigned : el.childNodes
  } else if (el?.shadowRoot) {
    children = el.shadowRoot.childNodes
  } else {
    children = node.childNodes
  }
  for (let i = 0; i < children.length && out.text.length < 80; i++) {
    collectComposedText(children[i]!, out, depth + 1)
  }
}
const text = (element: Element): string => {
  if (!element.childNodes?.length && !element.shadowRoot && element.localName !== 'slot') {
    return (element.textContent ?? '').replace(WHITESPACE_RUN, ' ').trim().slice(0, 80)
  }
  const out = { text: '', space: false }
  collectComposedText(element, out, 0)
  return out.text
}
function frameGeometry(frame: HTMLIFrameElement): { left: number; top: number; scaleX: number; scaleY: number; insetX: number; insetY: number } {
  const box = frame.getBoundingClientRect()
  const scaleX = frame.offsetWidth && box.width ? box.width / frame.offsetWidth : 1
  const scaleY = frame.offsetHeight && box.height ? box.height / frame.offsetHeight : 1
  const style = frame.ownerDocument?.defaultView?.getComputedStyle?.(frame)
  const insetX = (frame.clientLeft || 0) + (parseFloat(style?.paddingLeft ?? '') || 0)
  const insetY = (frame.clientTop || 0) + (parseFloat(style?.paddingTop ?? '') || 0)
  return { left: box.left, top: box.top, scaleX, scaleY, insetX, insetY }
}
function print(element: Element): Print {
  const attrs: Array<readonly [string, string | null]> = new Array(ATTRS.length)
  for (let i = 0; i < ATTRS.length; i++) {
    const name = ATTRS[i]!
    attrs[i] = [name, element.getAttribute(name)]
  }
  return { tag: element.localName, text: text(element), attrs }
}
function sameAttrs(element: Element, from: Print): boolean {
  if (element.localName !== from.tag) return false
  const attrs = from.attrs
  for (let i = 0; i < attrs.length; i++) {
    const pair = attrs[i]!
    if (element.getAttribute(pair[0]) !== pair[1]) return false
  }
  return true
}
const DETACHED_SCOPE: ScopeStep = { kind: 'frame', host: { tag: '', text: '', attrs: [] } }
const flatParent = (element: Element): Element | null =>
  element.assignedSlot ?? element.parentElement ?? (typeof element.getRootNode === 'function' ? ((element.getRootNode() as ShadowRoot | null)?.host ?? null) : null)

function closestInteractive(element: Element): Element | null {
  if (typeof element.matches !== 'function') return element.closest?.(INTERACTIVE) ?? null
  for (let cur: Element | null = element, depth = 0; cur && depth < 512; cur = flatParent(cur), depth++) {
    if (cur.matches(INTERACTIVE)) return cur
  }
  return null
}

function scopeAndCoords(element: Element, x: number, y: number, topDoc?: Document | null): { at: readonly [number, number]; scopes: ScopeStep[] } {
  const ownerDoc = element.ownerDocument ?? null
  const targetTop = topDoc ?? ownerDoc
  if (!ownerDoc || !targetTop) return { at: [x, y], scopes: [] }
  let px = x, py = y
  const scopes: ScopeStep[] = []
  let root: Node | null = typeof element.getRootNode === 'function' ? element.getRootNode() : ownerDoc
  for (let depth = 0; root && root !== targetTop && depth < 64; depth++) {
    if (root.nodeType === 11) {
      const host: Element | undefined = (root as ShadowRoot).host
      if (!host) return { at: [px, py], scopes: [DETACHED_SCOPE] }
      scopes.push({ kind: 'shadow', host: print(host) })
      root = typeof host.getRootNode === 'function' ? host.getRootNode() : host.ownerDocument
      continue
    }
    if (root.nodeType === 9) {
      const frame = (root as Document).defaultView?.frameElement as HTMLIFrameElement | null | undefined
      if (!frame) return { at: [px, py], scopes: [DETACHED_SCOPE] }
      scopes.push({ kind: 'frame', host: print(frame) })
      const g = frameGeometry(frame)
      px = g.left + (px + g.insetX) * g.scaleX
      py = g.top + (py + g.insetY) * g.scaleY
      root = typeof frame.getRootNode === 'function' ? frame.getRootNode() : frame.ownerDocument
      continue
    }
    return { at: [px, py], scopes: [DETACHED_SCOPE] }
  }
  if (root !== targetTop) return { at: [px, py], scopes: [DETACHED_SCOPE] }
  scopes.reverse()
  return { at: [px, py], scopes }
}

// Indexed scans only (no Array.from/filter): reaim runs on every resync of a pending input.
function elementsInRoot(root: Document | ShadowRoot, tag: string): ArrayLike<Element> {
  if ('getElementsByTagName' in root && typeof root.getElementsByTagName === 'function') return root.getElementsByTagName(tag)
  if (typeof root.querySelectorAll !== 'function') return []
  const all = root.querySelectorAll('*'), out: Element[] = []
  for (let i = 0; i < all.length; i++) if (all[i]!.localName === tag) out.push(all[i]!)
  return out
}

function resolveScope(doc: Document, scopes: readonly ScopeStep[]): Document | ShadowRoot | null {
  let current: Document | ShadowRoot = doc
  for (const step of scopes) {
    if (!step.host.tag) return null
    const candidates = elementsInRoot(current, step.host.tag)
    let attrHost: Element | null = null, attrCount = 0
    let textHost: Element | null = null, textCount = 0
    for (let i = 0; i < candidates.length; i++) {
      const el = candidates[i]!
      if (!sameAttrs(el, step.host)) continue
      let opens = false
      if (step.kind === 'shadow') opens = Boolean(el.shadowRoot)
      else try { opens = Boolean((el as HTMLIFrameElement).contentDocument) } catch { opens = false }
      if (!opens) continue
      attrCount++
      if (attrCount === 1) attrHost = el
      if (step.host.text && textCount < 2 && text(el) === step.host.text) {
        textCount++
        if (textCount === 1) textHost = el
      }
      if (attrCount > 1 && (!step.host.text || textCount > 1)) break
    }
    const host = attrCount === 1 ? attrHost : textCount === 1 ? textHost : null
    if (!host) return null
    const next: Document | ShadowRoot | null = step.kind === 'shadow' ? host.shadowRoot : (host as HTMLIFrameElement).contentDocument
    if (!next) return null
    current = next
  }
  return current
}

function hitAtPoint(doc: Document, pointX: number, pointY: number): { hit: Element | null; x: number; y: number } {
  let curDoc: Document = doc, x = pointX, y = pointY
  let hit = curDoc.elementFromPoint(x, y)
  for (let depth = 0; hit && depth < 64; depth++) {
    const shadow = hit.shadowRoot as (ShadowRoot & { elementFromPoint?: (x: number, y: number) => Element | null }) | null | undefined
    if (shadow && typeof shadow.elementFromPoint === 'function') {
      const inner = shadow.elementFromPoint(x, y)
      if (inner && inner !== hit) { hit = inner; continue }
    }
    if (hit.localName === 'iframe') {
      let nested: Document | null = null
      try { nested = (hit as HTMLIFrameElement).contentDocument } catch { nested = null }
      if (nested && typeof nested.elementFromPoint === 'function') {
        const frame = hit as HTMLIFrameElement
        const g = frameGeometry(frame)
        x = (x - g.left) / g.scaleX - g.insetX
        y = (y - g.top) / g.scaleY - g.insetY
        curDoc = nested
        hit = curDoc.elementFromPoint(x, y)
        continue
      }
    }
    break
  }
  return { hit, x, y }
}

// `at` is the screen point (top mirror frame client coordinates) the person pressed (a click), else the middle of the element.
// The copy keeps its scroll through a resync, so the same point is what the person still sees there.
export const aimOf = (element: Element, point?: readonly [number, number], topDoc?: Document | null): Aim => {
  const anchor = closestInteractive(element)
  const [localX, localY] = point ?? ((): readonly [number, number] => { const box = element.getBoundingClientRect(); return [box.x + box.width / 2, box.y + box.height / 2] })()
  const { at, scopes } = scopeAndCoords(element, localX, localY, topDoc)
  return { ...print(element), at, anchor: anchor ? print(anchor) : null, scopes }
}

export type Aimed = { element: Element; x?: number; y?: number }
// The element of the new copy the person aimed at, or why there is none. A unique element with the same text and attributes
// inside the same resolved shadow/frame scope is the target. Otherwise (repeated links, a card whose counter or time changed)
// the element standing at the same page point is, when its scope and what it belongs to match: the interactive ancestor the
// old one belonged to, or the same tag and attributes. Form controls must match exactly. Nothing else is ever chosen, so an
// input is never given to a look-alike.
export type Dropped = 'gone' | 'ambiguous' | 'nohit' | 'kin' | 'text'
export function reaim(doc: Document, aim: Aim, pointed: boolean): Aimed | Dropped {
  const scopes = aim.scopes ?? []
  const targetRoot = resolveScope(doc, scopes)
  if (!targetRoot) return 'gone'
  const elements = elementsInRoot(targetRoot, aim.tag)
  let exactCount = 0
  let firstExact: Element | null = null
  for (let i = 0; i < elements.length; i++) {
    const element = elements[i]!
    if (sameAttrs(element, aim) && text(element) === aim.text) {
      if (exactCount === 0) firstExact = element
      exactCount++
      if (exactCount > 1) break
    }
  }
  if (exactCount === 1) { const kin = closestInteractive(firstExact!); return aim.anchor ? kin && sameAttrs(kin, aim.anchor) ? { element: firstExact! } : 'kin' : kin && kin !== firstExact ? 'kin' : { element: firstExact! } }
  if (CONTROLS.has(aim.tag)) return exactCount ? 'ambiguous' : 'gone'
  const [pointX, pointY] = aim.at
  const { hit, x: hitX, y: hitY } = hitAtPoint(doc, pointX, pointY)
  if (!hit) return 'nohit'
  const rootOf = (el: Element): Node | null => (typeof el.getRootNode === 'function' ? el.getRootNode() : (el.ownerDocument ?? doc))
  if (rootOf(hit) !== targetRoot) return exactCount > 1 ? 'ambiguous' : 'kin'
  // What is there now must be what was aimed at: the same interactive ancestor (or itself); and none where the old target had none.
  const kin = closestInteractive(hit)
  if (aim.anchor ? !kin || !sameAttrs(kin, aim.anchor) : kin) return exactCount > 1 ? 'ambiguous' : 'kin'
  if (aim.anchor && text(kin!).slice(0, 24) !== aim.anchor.text.slice(0, 24)) return 'text'
  // The element itself: the aimed tag and attributes on the way up from what is under the point (else that element).
  let target: Element = hit
  for (let up: Element | null = hit, n = 0; up && n < 12; up = flatParent(up), n++) if (sameAttrs(up, aim)) { target = up; break }
  if (rootOf(target) !== targetRoot) return exactCount > 1 ? 'ambiguous' : 'kin'
  if (!pointed) return { element: target }
  const box = target.getBoundingClientRect()
  return { element: target, x: hitX - box.x, y: hitY - box.y }
}
