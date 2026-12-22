// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// bounded mirror snapshots may contain only a document's head.
// Prepare the next script-free document without exposing that empty prefix. The
// prior, inert frame stays until the continuation has something visible to paint.
import { mirror2SandboxCsp } from './browser-mirror2-security.js'
import type { Mirror2DocumentMode, Mirror2Record } from './browser-mirror2-types.js'

const CONTENT_TAGS = new Set(['input', 'textarea', 'select', 'button', 'img', 'svg', 'canvas', 'video', 'iframe'])
const SAMPLE_Y = [8, 24, 64, 160, 320, 600] as const
const SAMPLE_X = [8, 64, 160, 320, 640, 960, 1200] as const

// The text nodes an element shows itself: its own, and the direct ones of its open shadow root.
function* ownTexts(element: Element): Generator<Node> {
  for (const container of [element, element.shadowRoot]) for (const child of container?.childNodes ?? []) if (child.nodeType === 3 && child.textContent!.trim()) yield child
}

function composedParent(node: Node): Element | null {
  return (node as Element).assignedSlot ?? node.parentElement
    ?? (node.parentNode?.nodeType === 11 ? (node.parentNode as ShadowRoot).host : null)
}

function composedContains(ancestor: Element, target: Element): boolean {
  for (let at: Element | null = target, depth = 0; at && depth < 512; at = composedParent(at), depth++) if (at === ancestor) return true
  return false
}

function inTransparentAncestor(element: Element, view: Window): boolean {
  for (let at = composedParent(element), depth = 0; at && depth < 512; at = composedParent(at), depth++) if (Number(view.getComputedStyle(at).opacity) === 0) return true
  return false
}

// The page's elements at a viewport point, outermost first: a shadow host, then what its open shadow root shows there.
function elementsAt(doc: Document, x: number, y: number): Element[] {
  const found: Element[] = []
  let hit = doc.elementFromPoint(x, y)
  while (hit && hit !== doc.body && hit !== doc.documentElement && hit !== found.at(-1) && found.length < 16) {
    found.push(hit)
    hit = hit.shadowRoot?.elementFromPoint(x, y) ?? null
  }
  return found
}

export function hasVisibleMirrorContent(doc: Document): boolean {
  if (!doc.body || !doc.defaultView) return false
  const view = doc.defaultView
  const scrolling = doc.scrollingElement
  if (scrolling && (scrolling.scrollHeight > view.innerHeight || scrolling.scrollWidth > view.innerWidth)) return true
  const visible = (element: Element, rect: DOMRect): boolean => {
    if (rect.width < 2 || rect.height < 2 || rect.right <= 0 || rect.bottom <= 0 || rect.left >= view.innerWidth || rect.top >= view.innerHeight) return false
    const style = view.getComputedStyle(element)
    if (style.visibility !== 'visible' || style.display === 'none' || Number(style.opacity) === 0) return false
    const x = Math.max(0, Math.min(view.innerWidth - 1, (Math.max(0, rect.left) + Math.min(view.innerWidth, rect.right)) / 2))
    const y = Math.max(0, Math.min(view.innerHeight - 1, (Math.max(0, rect.top) + Math.min(view.innerHeight, rect.bottom)) / 2))
    if (inTransparentAncestor(element, view)) return false
    // Text and colour of the body itself: there the point hits the body, which elementsAt leaves out.
    const hit = elementsAt(doc, x, y).at(-1) ?? doc.elementFromPoint(x, y)
    return !!hit && composedContains(element, hit)
  }
  const content = (element: Element): boolean => {
    const style = view.getComputedStyle(element)
    const opaque = style.backgroundColor !== 'rgba(0, 0, 0, 0)' && style.backgroundColor !== 'rgb(255, 255, 255)'
    return (CONTENT_TAGS.has(element.localName)
      || opaque || style.backgroundImage !== 'none' || element.scrollHeight > element.clientHeight || element.scrollWidth > element.clientWidth) && visible(element, element.getBoundingClientRect())
  }
  const text = (node: Node): boolean => {
    const parent = node.parentElement ?? (node.parentNode as ShadowRoot | null)?.host
    if (!parent || parent.localName === 'style' || parent.localName === 'script' || !node.textContent?.trim()) return false
    const range = doc.createRange(); range.selectNodeContents(node)
    return visible(parent, range.getBoundingClientRect())
  }
  // Bounded work only while a document is being prepared, never on steady-state
  // deltas. A clipped skip link or a hidden loader cannot release the old page.
  const walkers = [doc.createTreeWalker(doc.body, 5 /* elements + text */)]
  for (let i = 0; i < 512 && walkers.length; i++) {
    const node = walkers.at(-1)!.nextNode()
    if (!node) { walkers.pop(); continue }
    if (node.nodeType === 3) { if (text(node)) return true }
    else {
      const element = node as Element
      if (content(element)) return true
      if (element.shadowRoot) walkers.push(doc.createTreeWalker(element.shadowRoot, 5))
    }
  }
  // Fragment/scroll restoration may put the visible content beyond that prefix.
  // Sample its viewport instead of walking an unbounded, already-continued tree.
  for (let yi = 0; yi < SAMPLE_Y.length; yi += 1) {
    const py = Math.min(SAMPLE_Y[yi]!, view.innerHeight - 1)
    for (let xi = 0; xi < SAMPLE_X.length; xi += 1) {
      const px = Math.min(SAMPLE_X[xi]!, view.innerWidth - 1)
      for (const element of elementsAt(doc, px, py)) {
        if (content(element)) return true
        let count = 0
        for (const node of ownTexts(element)) {
          if (text(node)) return true
          if (++count === 32) break
        }
      }
    }
  }
  return false
}

// BROWSER-UX-09: the share of a 16x10 viewport grid that lands on content (text-bearing,
// replaced or painted boxes). A continuation's lone "Skip to content" link covers ~nothing.
const COVERAGE_POINTS = 160
export function mirrorContentCoverage(doc: Document): number { return contentPoints(doc, COVERAGE_POINTS) / COVERAGE_POINTS }
/** Grid points on content, counted up to `enough`: a decision needs no more hit tests than that. */
function contentPoints(doc: Document, enough: number): number {
  const view = doc.defaultView
  if (!doc.body || !view) return 0
  let hits = 0
  for (let row = 0; row < 10; row++) for (let column = 0; column < 16; column++) {
    if (hits >= enough) return hits
    const x = (column + 0.5) * view.innerWidth / 16, y = (row + 0.5) * view.innerHeight / 10
    for (const element of elementsAt(doc, x, y)) {
      const style = view.getComputedStyle(element)
      if (Number(style.opacity) === 0 || inTransparentAncestor(element, view)) break
      if (style.visibility === 'visible' && (CONTENT_TAGS.has(element.localName) || style.backgroundImage !== 'none'
        || style.backgroundColor !== 'rgba(0, 0, 0, 0)' && style.backgroundColor !== 'rgb(255, 255, 255)'
        || !ownTexts(element).next().done)) { hits++; break }
    }
  }
  return hits
}
const MEANINGFUL_POINTS = COVERAGE_POINTS * 0.05, SPARSE_HOLD_MS = 2000
// An iframe srcdoc document is always no-quirks (HTML parsing, "initial" insertion mode), so a frame for a page in
// another mode starts as about:blank and is written with a doctype that selects that mode.
const MODE_DOCTYPE: Record<Exclude<Mirror2DocumentMode, 'no-quirks'>, string> = {
  'limited-quirks': '<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd">',
  quirks: '',
}
type Frame = [HTMLIFrameElement, Promise<void>, Mirror2DocumentMode]
/** The HTML mode a document is in: quirks, or limited-quirks by its almost-standards doctype. */
export const documentModeOf = (doc: Document): Mirror2DocumentMode => doc.compatMode === 'BackCompat' ? 'quirks' : doc.doctype?.publicId ? 'limited-quirks' : 'no-quirks'
/** Rewrites a frame's initial (quirks) document so it lays out in `mode`; like any document.open() it drops the document's listeners. */
export function writeDocumentMode(doc: Document, mode: Mirror2DocumentMode, html = '<html></html>'): void {
  doc.open(); doc.write((mode === 'no-quirks' ? '<!doctype html>' : MODE_DOCTYPE[mode]) + html); doc.close()
}

export type Mirror2HistorySave = { url: string; width: number; height: number; blobs: string[] }
type HistoryEntry = { url: string; frame: HTMLIFrameElement; width: number; height: number; blobs: string[] }
const HISTORY_LIMIT = 4

export class Mirror2Navigation {
  frame: HTMLIFrameElement
  loaded: Promise<void>
  mode: Mirror2DocumentMode
  painted = false
  readyToPresent = false
  private filled = false
  private filledAt = 0
  private deferred = false
  private waiting: HTMLIFrameElement | undefined // the page that is shown once its fonts are here
  private held: HTMLIFrameElement | undefined
  private history = new Map<string, HistoryEntry>()
  private historyFrames = new WeakSet<HTMLIFrameElement>()
  private detachedBlobs = new Map<HTMLIFrameElement, Set<string>>()
  private historyShown = false
  private cancelLoad: (() => void) | undefined
  private spare: Frame | undefined
  private cancelSpareLoad: (() => void) | undefined
  private emptyTimer: ReturnType<typeof setTimeout> | undefined
  private sparseTimer: ReturnType<typeof setTimeout> | undefined
  private cancelEmpty(): void { clearTimeout(this.emptyTimer); this.emptyTimer = undefined }
  private cancelSparse(): void { clearTimeout(this.sparseTimer); this.sparseTimer = undefined }
  /** `onLatePaint`: the page was shown after `present` returned. `fonts`: the wait for the fonts of the page about to be shown. */
  constructor(private container: HTMLElement, private onLatePaint?: () => void, private fonts?: (doc: Document) => Promise<void> | undefined) { [this.frame, this.loaded, this.mode] = this.create('no-quirks') }
  private revokeUrls(urls: Iterable<string>): void {
    for (const url of urls) if (url.startsWith('blob:')) URL.revokeObjectURL(url)
  }
  private deferBlobs(frame: HTMLIFrameElement, urls: Iterable<string>): void {
    let set = this.detachedBlobs.get(frame)
    for (const url of urls) {
      if (!url.startsWith('blob:')) continue
      if (!set) { set = new Set(); this.detachedBlobs.set(frame, set) }
      set.add(url)
    }
  }
  private releaseFrame(frame: HTMLIFrameElement): void {
    frame.remove()
    const blobs = this.detachedBlobs.get(frame)
    if (blobs) { this.detachedBlobs.delete(frame); this.revokeUrls(blobs) }
  }
  /** Reflects whether a visible non-parked mirror iframe is inert so screenshot.ts avoids `:has()` on `.kernel-browser-mirror`. */
  syncBusyCursor(): void {
    let busy = false
    for (const child of this.container.children) {
      if (child.tagName === 'IFRAME' && (child as HTMLIFrameElement).inert && child.hasAttribute('data-mirror-visible') && !child.hasAttribute('data-mirror-history-parked')) {
        busy = true
        break
      }
    }
    this.container.toggleAttribute('data-mirror-busy', busy)
  }
  private parkHistoryFrame(frame: HTMLIFrameElement): void {
    frame.inert = true
    frame.setAttribute('data-mirror-history-parked', '1')
    frame.setAttribute('aria-hidden', 'true')
    frame.style.position = 'absolute'
    frame.style.inset = '0'
    // Keep the parked frame attached (no display:none) so layout stays warm for Back/Forward
    // swaps, while hiding it so only the active mirror layer is visible at any time.
    frame.style.visibility = 'hidden'
    frame.removeAttribute('data-mirror-visible')
    frame.style.opacity = '0'
    frame.style.pointerEvents = 'none'
    frame.style.zIndex = '0'
    this.syncBusyCursor()
  }
  private showHistoryFrame(frame: HTMLIFrameElement): void {
    frame.inert = true
    frame.removeAttribute('data-mirror-history-parked')
    frame.removeAttribute('aria-hidden')
    frame.style.position = 'absolute'
    frame.style.inset = '0'
    frame.style.visibility = 'visible'
    frame.setAttribute('data-mirror-visible', '')
    frame.style.opacity = '1'
    frame.style.pointerEvents = 'auto'
    frame.style.zIndex = '1'
    this.syncBusyCursor()
  }
  private retireFrame(frame: HTMLIFrameElement | undefined): void {
    if (!frame) return
    if (this.historyFrames.has(frame)) this.parkHistoryFrame(frame)
    else { this.releaseFrame(frame); this.syncBusyCursor() }
  }
  private evictEntry(entry: HistoryEntry): void {
    this.historyFrames.delete(entry.frame)
    if (this.held === entry.frame || this.frame === entry.frame) this.deferBlobs(entry.frame, entry.blobs)
    else { this.releaseFrame(entry.frame); this.revokeUrls(entry.blobs) }
  }
  private trimHistory(): void {
    while (this.history.size > HISTORY_LIMIT) {
      let oldest: HistoryEntry | undefined
      for (const entry of this.history.values()) {
        if (entry.frame !== this.held && entry.frame !== this.frame) { oldest = entry; break }
      }
      if (!oldest) break
      this.history.delete(oldest.url)
      this.evictEntry(oldest)
    }
  }
  private saveToHistory(frame: HTMLIFrameElement, save: Mirror2HistorySave): void {
    const carried = this.detachedBlobs.get(frame)
    if (carried) this.detachedBlobs.delete(frame)
    let existing = this.history.get(save.url)
    if (existing && existing.frame !== frame) {
      this.history.delete(save.url)
      this.evictEntry(existing)
      existing = undefined
    }
    const merged = new Set<string>()
    if (carried) for (const url of carried) merged.add(url)
    if (existing) for (const url of existing.blobs) merged.add(url)
    for (const [oldUrl, oldEntry] of [...this.history.entries()]) {
      if (oldEntry.frame === frame && oldUrl !== save.url) {
        for (const url of oldEntry.blobs) merged.add(url)
        this.history.delete(oldUrl)
      }
    }
    for (const url of save.blobs) merged.add(url)
    this.historyFrames.add(frame)
    this.history.delete(save.url)
    this.history.set(save.url, { url: save.url, frame, width: save.width, height: save.height, blobs: [...merged] })
    this.trimHistory()
  }
  hasHistory(url: string, width: number, height: number): boolean {
    const entry = this.history.get(url)
    return !!entry && entry.width === width && entry.height === height && (this.historyShown || entry.frame !== this.frame)
  }
  showHistory(url: string, width: number, height: number, currentSave?: Mirror2HistorySave): boolean {
    const entry = this.history.get(url)
    if (!entry || entry.width !== width || entry.height !== height || !this.historyShown && entry.frame === this.frame) return false
    // Reserve the target before saving the outgoing page so eviction at capacity never evicts the hit.
    this.history.delete(url)
    if (this.held && this.held !== entry.frame && this.held !== this.frame) this.retireFrame(this.held)
    this.held = entry.frame
    if (this.painted && currentSave) {
      this.saveToHistory(this.frame, currentSave)
      this.parkHistoryFrame(this.frame)
    } else if (this.painted) {
      if (this.historyFrames.has(this.frame)) this.parkHistoryFrame(this.frame)
      else { this.frame.inert = true; this.frame.style.visibility = 'hidden'; this.frame.removeAttribute('data-mirror-visible') }
    }
    // Re-insert the shown page as the most recent entry and enforce capacity.
    this.history.set(url, entry)
    this.trimHistory()
    this.showHistoryFrame(entry.frame)
    this.historyShown = true
    return true
  }
  showCurrentFrameAsPreview(): boolean {
    if (!this.historyShown) return false
    if (this.held && this.held !== this.frame) this.retireFrame(this.held)
    // Keep the visible outgoing iframe held so a subsequent reset retains it on screen until the replacement paints.
    this.held = this.frame
    this.frame.removeAttribute('data-mirror-history-parked')
    this.frame.removeAttribute('aria-hidden')
    this.frame.style.visibility = 'visible'
    this.frame.setAttribute('data-mirror-visible', '')
    this.frame.style.opacity = '1'
    this.frame.style.pointerEvents = 'auto'
    this.frame.style.zIndex = '1'
    // Keep the outgoing frame inert until commit/handover confirms it is authoritative again.
    this.frame.inert = true
    this.syncBusyCursor()
    return true
  }
  cancelHistoryPreview(interactive = true): boolean {
    if (!this.historyShown) return false
    this.historyShown = false
    if (this.held && this.held !== this.frame) this.retireFrame(this.held)
    this.held = undefined
    this.frame.removeAttribute('data-mirror-history-parked')
    this.frame.removeAttribute('aria-hidden')
    this.frame.style.visibility = 'visible'
    this.frame.setAttribute('data-mirror-visible', '')
    this.frame.style.opacity = '1'
    this.frame.style.pointerEvents = 'auto'
    this.frame.style.zIndex = '1'
    this.frame.inert = !interactive
    this.syncBusyCursor()
    return true
  }
  clearHistory(keepFrame?: HTMLIFrameElement): void {
    for (const entry of this.history.values()) {
      this.historyFrames.delete(entry.frame)
      if (entry.frame === keepFrame || entry.frame === this.held || entry.frame === this.frame) {
        // Defer blob URL revocation while a recovery/active/held frame remains attached so its images stay intact until retirement or close().
        this.deferBlobs(entry.frame, entry.blobs)
        continue
      }
      this.releaseFrame(entry.frame)
      this.revokeUrls(entry.blobs)
    }
    this.history.clear()
  }
  private create(mode: Mirror2DocumentMode, spare = false): Frame {
    const frame = this.container.ownerDocument.createElement('iframe')
    frame.setAttribute('sandbox', 'allow-same-origin')
    frame.setAttribute('referrerpolicy', 'no-referrer')
    frame.setAttribute('title', 'Browser page')
    // The viewer's page area sets the layout size (protocol 560/168 layout_width/height); canonical when unset.
    // A composited frame draws greyscale-antialiased text, as the kernel's Chrome draws the native page: with LCD
    // subpixel text every glyph edge differed from the native preview, so each handover re-rendered the page's text.
    frame.style.cssText = 'width:var(--mirror-frame-width,1280px);height:var(--mirror-frame-height,800px);border:0;display:block;visibility:hidden;background:white;will-change:transform;position:relative;z-index:1'
    if (spare) { frame.inert = true; frame.style.display = 'none' }
    const html = `<html><head><meta http-equiv="Content-Security-Policy" content="${mirror2SandboxCsp}"></head><body></body></html>`
    if (mode !== 'no-quirks') {
      this.container.append(frame)
      const doc = frame.contentDocument; if (!doc) throw Error('mirror sandbox unavailable')
      writeDocumentMode(doc, mode, html)
      return [frame, Promise.resolve(), mode]
    }
    frame.srcdoc = `<!doctype html>${html}`
    const loaded = new Promise<void>(resolve => {
      const finish = () => { frame.removeEventListener('load', finish); resolve() }
      if (spare) this.cancelSpareLoad = finish; else this.cancelLoad = finish
      frame.addEventListener('load', finish, { once: true })
    })
    this.container.append(frame)
    return [frame, loaded, mode]
  }
  private evictMismatchedHistory(width: number, height: number): void {
    for (const [url, entry] of [...this.history.entries()]) {
      if (entry.width !== width || entry.height !== height) {
        this.history.delete(url)
        this.evictEntry(entry)
      }
    }
  }
  async prepare(mode: Mirror2DocumentMode, save?: Mirror2HistorySave): Promise<void> {
    this.cancelEmpty(); this.cancelSparse()
    this.cancelLoad?.()
    if (save) this.evictMismatchedHistory(save.width, save.height)
    if (this.historyShown) {
      this.historyShown = false
      if (this.painted && save) this.saveToHistory(this.frame, save)
      if (this.frame !== this.held) this.retireFrame(this.frame)
    } else if (this.painted) {
      if (save) this.saveToHistory(this.frame, save)
      this.retireFrame(this.held)
      this.held = this.frame; this.held.inert = true
    } else this.retireFrame(this.frame) // a second navigation retires only its unpainted prefix
    this.painted = false; this.readyToPresent = false; this.filled = false; this.filledAt = 0
    if (this.spare?.[2] !== mode) this.dropSpare()
    if (this.spare) {
      ;[this.frame, this.loaded, this.mode] = this.spare; this.spare = undefined
      this.cancelLoad = this.cancelSpareLoad; this.cancelSpareLoad = undefined
      this.frame.inert = false; this.frame.style.display = 'block'
    } else [this.frame, this.loaded, this.mode] = this.create(mode)
    this.syncBusyCursor()
    await this.loaded
  }
  present(complete = false): void {
    if (!complete) this.cancelEmpty()
    // Native video owns paint while incomplete continuation records arrive.
    // Defer visibility/layout until completion can actually release that view.
    if (this.painted || !this.frame.contentDocument || this.deferred && !complete) return
    if (!hasVisibleMirrorContent(this.frame.contentDocument)) {
      // a body can intentionally stay empty. Bound its
      // paint hold only after the kernel confirms the initial serialization
      // has drained and the native document has completed.
      if (complete && this.frame.contentDocument.body && this.emptyTimer === undefined) {
        const frame = this.frame
        this.emptyTimer = setTimeout(() => {
          this.emptyTimer = undefined
          if (this.frame === frame && frame.contentDocument?.body) this.reveal(true)
        }, 2000)
      }
      return
    }
    // An unfinished document holds the prior page until it covers some of the viewport;
    // a sparse page (or a slow continuation) still presents after a bounded wait.
    if (!complete && contentPoints(this.frame.contentDocument, MEANINGFUL_POINTS) < MEANINGFUL_POINTS) {
      if (this.sparseTimer === undefined) {
        const frame = this.frame
        this.sparseTimer = setTimeout(() => {
          this.sparseTimer = undefined
          if (this.frame === frame && !this.painted && frame.contentDocument && hasVisibleMirrorContent(frame.contentDocument)) this.reveal(true)
        }, SPARSE_HOLD_MS)
      }
      return
    }
    this.reveal()
  }
  // A held, still-parsing document is ready once content continues below the fold (so the viewport is fully
  // serialized, in document order) and covers the viewport. Evaluated at most every 250 ms: it lays out a growing tree.
  viewportFilled(): boolean {
    if (this.filled) return true
    const doc = this.frame.contentDocument, view = doc?.defaultView, now = performance.now()
    if (!this.deferred || !doc || !view || now - this.filledAt < 250) return false
    this.filledAt = now
    if ((doc.scrollingElement?.scrollHeight ?? 0) <= view.innerHeight || !hasVisibleMirrorContent(doc) || contentPoints(doc, MEANINGFUL_POINTS) < MEANINGFUL_POINTS) return false
    this.filled = true; this.reveal()
    return true
  }
  get holding(): boolean { return this.deferred }
  // The previous page is on screen, inert, while the next one has not painted.
  get replacing(): boolean { return !this.painted && !!this.held }
  hold(): void { this.deferred = true }
  release(): void { this.deferred = false; if (this.readyToPresent) this.show() }
  private reveal(late = false): void {
    this.readyToPresent = true
    if (this.deferred || this.waiting === this.frame) return
    const frame = this.frame, fonts = this.fonts?.(frame.contentDocument!)
    if (!fonts) { this.show(); if (late) this.onLatePaint?.(); return }
    this.waiting = frame
    void fonts.then(() => {
      this.waiting = undefined
      if (this.frame === frame && !this.painted && !this.deferred && frame.contentDocument) { this.show(); this.onLatePaint?.() }
    })
  }
  private show(): void {
    this.cancelEmpty(); this.cancelSparse()
    this.frame.removeAttribute('data-mirror-history-parked')
    this.frame.removeAttribute('aria-hidden')
    this.frame.style.visibility = 'visible'; this.frame.setAttribute('data-mirror-visible', ''); this.frame.style.opacity = '1'; this.frame.style.zIndex = '1'; this.painted = true
    if (this.held !== this.frame) this.retireFrame(this.held)
    this.held = undefined; this.historyShown = false
    this.spare ??= this.create(this.mode, true)
    this.syncBusyCursor()
  }
  private dropSpare(): void {
    this.cancelSpareLoad?.(); this.cancelSpareLoad = undefined
    this.spare?.[0].remove(); this.spare = undefined
  }
  preserve(): void {
    this.dropSpare()
    this.cancelEmpty(); this.cancelSparse()
    this.cancelLoad?.()
    if (this.held) { if (this.held !== this.frame) this.retireFrame(this.frame); this.frame = this.held; this.held = undefined; this.painted = true }
    this.clearHistory(this.frame)
    this.frame.inert = true; this.frame.style.pointerEvents = 'none'
    this.syncBusyCursor()
  }
  close(): void {
    this.dropSpare(); this.cancelEmpty(); this.cancelSparse(); this.cancelLoad?.(); this.clearHistory()
    this.releaseFrame(this.frame)
    if (this.held) this.releaseFrame(this.held)
    this.held = undefined
    for (const blobs of this.detachedBlobs.values()) this.revokeUrls(blobs)
    this.detachedBlobs.clear()
    this.syncBusyCursor()
  }
}

const HTML_NS = 'http://www.w3.org/1999/xhtml'

/** Whether a click on this node presses a link. The mirror keeps an anchor's href only as '#' (its :link style; it never
 * navigates here), so the press says a navigation may follow, not where to. */
export function pressesMirrorLink(records: ReadonlyMap<string, Mirror2Record>, id: string, node?: Node | null): boolean {
  if (node) {
    let cur: Element | null = node.nodeType === 1
      ? node as Element
      : (node as Text).assignedSlot ?? node.parentElement ?? (node.parentNode?.nodeType === 11 ? (node.parentNode as ShadowRoot).host ?? null : null)
    for (let depth = 0; cur && depth < 64; depth++) {
      if (cur.namespaceURI === HTML_NS && (cur.localName === 'a' || cur.localName === 'area') && cur.hasAttribute('href')) return true
      const root = typeof cur.getRootNode === 'function' ? cur.getRootNode() : null
      cur = cur.assignedSlot ?? cur.parentElement ?? (root?.nodeType === 11 ? (root as ShadowRoot).host ?? null : null)
    }
    return false
  }
  for (let at: string | null | undefined = id, depth = 0; at && depth < 64; at = records.get(at)?.parent, depth++) {
    const record = records.get(at)
    if (!record || record.kind === 'document') return false
    if (record.kind === 'element' && !record.ns && (record.tag === 'a' || record.tag === 'area') && record.attrs?.href !== undefined) return true
  }
  return false
}
