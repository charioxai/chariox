// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { pageOfFrame, samePageUrl } from '../kernel/mirror-input-page.js'

// while a navigation holds the previous page on screen it is inert (its node ids die with
// its document), so a click on it reaches nothing. Keep that click as a fingerprint of what the user aimed at
// and replay it into the new copy at handover through the normal mirror click path (node-addressed, kernel
// revalidated). It is delivered only on the page it was made for, to an element that matches the fingerprint: the same
// button on another page can stand for another thing, and in another place Chrome would not press it either.
const INTERACTIVE = 'a,button,input,select,textarea,summary,label,[role=button],[role=link],[role=tab],[role=menuitem],[role=option],[tabindex]'
const MAX_AGE_MS = 15_000
export const WINDOW_CLICK_MAX_AGE_MS = 60_000
function collectComposedText(node: Node, out: string[], depth = 0): void {
  if (depth > 32 || out.length >= 64) return
  if (node.nodeType === 3) {
    const data = node.textContent
    if (data) out.push(data)
    return
  }
  if (node.nodeType !== 1) return
  const el = node as Element
  if (el.localName === 'style' || el.localName === 'script') return
  if (el.localName === 'slot' && typeof (el as HTMLSlotElement).assignedNodes === 'function') {
    const assigned = (el as HTMLSlotElement).assignedNodes({ flatten: true })
    if (assigned.length) {
      for (let i = 0; i < assigned.length && out.length < 64; i++) collectComposedText(assigned[i]!, out, depth + 1)
      return
    }
  }
  const children = el.shadowRoot ? el.shadowRoot.childNodes : el.childNodes
  for (let i = 0; i < children.length && out.length < 64; i++) collectComposedText(children[i]!, out, depth + 1)
}
const text = (element: Element): string => {
  const parts: string[] = []
  collectComposedText(element, parts)
  return parts.join('').replace(/\s+/g, ' ').trim().slice(0, 80)
}
export type HeldClick = { x: number; y: number; tag: string; text: string; href: string | null; label: string | null; id: string | null; at: number; src?: 'incoming' | 'shown'; point?: true; page?: string; unique?: boolean }
const composedParent = (el: Element): Element | null => {
  const root = el.getRootNode?.() as (Node & { host?: Element }) | undefined
  return el.assignedSlot ?? el.parentElement ?? (root?.nodeType === 11 ? root.host ?? null : null)
}
function deepElementFromPoint(doc: Document, x: number, y: number): Element | null {
  let hit = doc.elementFromPoint(x, y)
  for (let depth = 0; hit && depth < 64; depth++) {
    const sr = hit.shadowRoot as (ShadowRoot & { elementFromPoint?: (x: number, y: number) => Element | null }) | null | undefined
    if (!sr || typeof sr.elementFromPoint !== 'function') break
    const inner = sr.elementFromPoint(x, y)
    if (!inner || inner === hit) break
    hit = inner
  }
  return hit
}
const MAX_DEEP_SCAN = 20_000
function queryByTagDeep(doc: Document, tag: string): { matches: Element[]; complete: boolean } {
  const matches: Element[] = []
  const stack: Array<Document | ShadowRoot> = [doc]
  let scanned = 0
  while (stack.length) {
    const root = stack.pop()!
    const all = root.querySelectorAll('*')
    for (let i = 0; i < all.length; i++) {
      if (scanned >= MAX_DEEP_SCAN) return { matches, complete: false }
      const el = all[i]!
      scanned += 1
      if (el.localName === tag) matches.push(el)
      if (el.shadowRoot) stack.push(el.shadowRoot)
    }
  }
  return { matches, complete: true }
}
const aimed = (hit: Element | null): Element | null => {
  if (!hit || hit.localName === 'html' || hit.localName === 'body') return null
  for (let cur: Element | null = hit, depth = 0; cur && depth < 512; cur = composedParent(cur), depth++) {
    if (cur.matches?.(INTERACTIVE)) return cur
  }
  return hit
}
// Mirror links carry href="#" when unvisited and href="" once visited; treat both as the same link attribute.
const mirrorHref = (href: string | null): string | null => (href === '' ? '#' : href)
const same = (element: Element, held: HeldClick): boolean => element.localName === held.tag
  && element.getAttribute('id') === held.id && mirrorHref(element.getAttribute('href')) === mirrorHref(held.href) && element.getAttribute('aria-label') === held.label && text(element) === held.text

// `container` holds the visible, inert previous frame; null when there is no such page or the click was not a plain primary click.
export function captureHeldClick(container: HTMLElement, event: MouseEvent, now: number): HeldClick | null {
  if (!plainClick(event)) return null
  for (const candidate of container.querySelectorAll('iframe')) {
    if (candidate.inert && candidate.style.visibility === 'visible') return captureClickOn(candidate, event, now)
  }
  return null
}

const plainClick = (event: MouseEvent): boolean => event.button === 0 && !event.ctrlKey && !event.metaKey && !event.shiftKey && !event.altKey
function captureClickOn(frame: HTMLIFrameElement | undefined, event: MouseEvent, now: number): HeldClick | null {
  if (!plainClick(event)) return null
  const rect = frame?.getBoundingClientRect()
  if (!frame?.contentDocument || !rect?.width || !rect.height) return null
  const x = (event.clientX - rect.left) * frame.offsetWidth / rect.width, y = (event.clientY - rect.top) * frame.offsetHeight / rect.height
  const element = aimed(deepElementFromPoint(frame.contentDocument, x, y))
  if (!element) return null
  const held: HeldClick = { x, y, tag: element.localName, text: text(element), href: element.getAttribute('href'), label: element.getAttribute('aria-label'), id: element.getAttribute('id'), at: now, page: pageOfFrame(frame) }
  const { matches, complete } = queryByTagDeep(frame.contentDocument, held.tag)
  let count = 0
  if (complete) {
    for (const candidate of matches) {
      if (same(candidate, held) && ++count > 1) break
    }
  }
  held.unique = complete && count === 1
  return held
}

// native window pixels can show a new page while every mirror below is still old.
// Keep the visible point; only the painted replacement can resolve what was clicked.
export function captureWindowClick(layers: HTMLElement, event: MouseEvent, now: number, page: string | undefined): HeldClick | null {
  if (!plainClick(event)) return null
  const box = layers.getBoundingClientRect()
  return box.width > 0 && box.height > 0 && event.clientX >= box.left && event.clientX < box.right && event.clientY >= box.top && event.clientY < box.bottom
    ? { x: event.clientX, y: event.clientY, at: now, tag: '', text: '', href: null, label: null, id: null, point: true, page } : null
}

// Why a held click cannot be delivered (counts only, no page text): where it was aimed and what the live page offers.
export function heldClickState(frame: HTMLIFrameElement | undefined, held: HeldClick): string {
  const doc = frame?.contentDocument
  if (!doc) return `src=${held.src};page=none`
  if (held.point) return 'src=window;point=pending'
  const under = aimed(deepElementFromPoint(doc, held.x, held.y))
  const { matches, complete } = queryByTagDeep(doc, held.tag)
  let sameCount = 0
  for (const element of matches) {
    if (same(element, held)) sameCount += 1
  }
  return `src=${held.src};under=${under ? (same(under, held) ? 'same' : 'other') : 'none'};same=${sameCount}${complete ? '' : '+'}`
}

// The page that takes input now: visible, not inert itself or through its layer, not a background or incoming layer.
export function liveFrame(layers: HTMLElement): HTMLIFrameElement | undefined {
  for (const frame of layers.querySelectorAll('iframe')) {
    if (frame.style.visibility === 'visible' && !frame.closest('[inert],[data-incoming],[data-background]')) return frame
  }
  return undefined
}

// True when the click reached an element of the new document that matches what the user aimed at.
export function replayHeldClick(frame: HTMLIFrameElement | undefined, held: HeldClick, now: number): boolean {
  const doc = frame?.contentDocument, view = doc?.defaultView
  const livePage = pageOfFrame(frame)
  const sameDocument = !!held.page && held.page === livePage
  if (!doc || !view || now - held.at > (held.point ? WINDOW_CLICK_MAX_AGE_MS : MAX_AGE_MS)) return false
  if (!sameDocument && !samePageUrl(held.page, livePage)) return false
  if (held.point) {
    // Window clicks carry no captured element fingerprint, so they are only safe within the exact same document.
    if (!sameDocument) return false
    const aimed = captureClickOn(frame, { button: 0, clientX: held.x, clientY: held.y, ctrlKey: false, metaKey: false, shiftKey: false, altKey: false } as MouseEvent, now)
    return !!aimed && replayHeldClick(frame, aimed, now)
  }
  // Across a different document at the same URL, require that the element was the only match when clicked too.
  if (!sameDocument && !held.unique) return false
  const under = aimed(deepElementFromPoint(doc, held.x, held.y))
  // The page may have shifted: a unique element with the same fingerprint is still what the user aimed at.
  // Across a different document at the same URL, require uniqueness so a shifted repeated button cannot press another row.
  let target: Element | undefined
  if (sameDocument && under && same(under, held)) {
    target = under
  } else {
    const { matches, complete } = queryByTagDeep(doc, held.tag)
    if (!complete) return false
    for (const element of matches) {
      if (!same(element, held)) continue
      if (target) return false
      target = element
    }
  }
  if (!target) return false
  const box = target.getBoundingClientRect()
  if (!box.width || !box.height || box.bottom <= 0 || box.top >= view.innerHeight || box.right <= 0 || box.left >= view.innerWidth) return false
  const clientX = target === under ? held.x : box.left + box.width / 2, clientY = target === under ? held.y : box.top + box.height / 2
  const init = { bubbles: true, cancelable: true, composed: true, button: 0, clientX, clientY, view }
  const Pointer = (view as unknown as { PointerEvent?: typeof PointerEvent }).PointerEvent ?? view.MouseEvent
  target.dispatchEvent(new Pointer('pointerdown', { ...init, buttons: 1 }))
  target.dispatchEvent(new Pointer('pointerup', init))
  target.dispatchEvent(new view.MouseEvent('click', init))
  return true
}

const RETRY_MS = 50, MAX_RETRIES = 40
// Keeps the latest click on the held previous page until the next document can take it. `enabled` says whether a
// navigation is holding the page; `report` gets the fixed states queued | replayed | stale | discarded. `released` runs
// once the click is replayed or dropped: the keys typed after it were waiting for it.
export class HeldClickKeeper {
  private held: HeldClick | undefined
  private timer: ReturnType<typeof setTimeout> | undefined
  constructor(private container: HTMLElement, private enabled: () => boolean, private report: (state: string) => void, private released: () => void = () => {}) {
    container.addEventListener('click', this.capture, true)
  }
  get pending(): boolean { return !!this.held }
  private capture = (event: Event) => {
    if (!this.enabled()) return
    const held = captureHeldClick(this.container, event as MouseEvent, performance.now())
    if (held) { this.held = held; this.report('queued') }
  }
  // The user clicked the page that is now live: the held click is obsolete.
  clear(): void { const held = this.held; this.held = undefined; clearTimeout(this.timer); this.timer = undefined; if (held) this.released() }
  // `ready` is false while the new document is applying a packet (it drops input then): retry for up to two seconds.
  replay(frame: () => HTMLIFrameElement | undefined, ready: () => boolean = () => true, tries = 0): void {
    clearTimeout(this.timer); this.timer = undefined
    const held = this.held
    if (!held) return
    if (!ready() && tries < MAX_RETRIES) { this.timer = setTimeout(() => this.replay(frame, ready, tries + 1), RETRY_MS); return }
    this.held = undefined
    this.report(ready() && replayHeldClick(frame(), held, performance.now()) ? 'replayed' : 'stale')
    this.released()
  }
  close(): void {
    this.container.removeEventListener('click', this.capture, true)
    if (this.held) this.report('discarded')
    this.clear()
  }
}
