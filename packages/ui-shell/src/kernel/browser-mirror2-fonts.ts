// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// An empty TrueType face mapped only to the Unicode noncharacter U+10FFFF. Its valid
// bytes keep missing-family shadows from failing and exposing viewer-only system fonts.
const absentFontBase64 = 'AAEAAAAKAIAAAwAgT1MvMkTfQ5sAAAEoAAAAYGNtYXAAPQCxAAABkAAAAFBnbHlmAAAAAAAAAegAAAABaGVhZFdhoeAAAACsAAAANmhoZWEDIf86AAAA5AAAACRobXR4AAAAAAAAAYgAAAAGbG9jYQAAAAAAAAHgAAAABm1heHAAAwACAAABCAAAACBuYW1lyF5UQAAAAewAAADYcG9zdG52ed4AAALEAAAALAABAAAAAQAA+Kk0lF8PPPUAAwPoAAAAAHwlsIAAAAAAfCWwgAAAAAAAAAAAAAAAAwACAAAAAAAAAAEAAAMg/zgAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAABAAEAAAACAAAAAAAAAAAAAgAAAAAAAAAAAAAAAAAAAAAAAwAAAZAABQAEAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAgAAAAAAAAAAAAAAPz8/PwAA/////wMg/zgAAAMgAMgAAAAAAAAAAAAAAAAAAAAgAAAAAAAAAAAAAAAAAAMAAAADAAAAHAADAAEAAAAcAAMACgAAADQABAAYAAAAAgACAAAAAP//AAD//wABAAAADAAAAAAAHAAAAAAAAAABABD//wAQ//8AAAABAAAAAAAAAAAAAAAAAAAACgB+AAEAAAAAAAEADAAAAAEAAAAAAAIABwAMAAEAAAAAAAMADAAAAAEAAAAAAAQADAAAAAEAAAAAAAYACwATAAMAAQQJAAEAGAAeAAMAAQQJAAIADgA2AAMAAQQJAAMAGAAeAAMAAQQJAAQAGAAeAAMAAQQJAAYAFgBETWlycm9yIEVtcHR5UmVndWxhck1pcnJvckVtcHR5AE0AaQByAHIAbwByACAARQBtAHAAdAB5AFIAZQBnAHUAbABhAHIATQBpAHIAcgBvAHIARQBtAHAAdAB5AAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAgAAAQIFZW1wdHk='
let cachedAbsentFontBytes: Uint8Array<ArrayBuffer> | null = null

export function mirror2AbsentFont(): Blob {
  if (!cachedAbsentFontBytes) {
    const decoded = atob(absentFontBase64)
    const bytes = new Uint8Array(decoded.length)
    for (let i = 0; i < decoded.length; i += 1) bytes[i] = decoded.charCodeAt(i)
    cachedAbsentFontBytes = bytes
  }
  return new Blob([cachedAbsentFontBytes], { type: 'font/ttf' })
}

// preserve font-face objects when unrelated image URLs hydrate.
// CSSOM edits keep the source style node, cascade order and DOM selectors intact.
// Chromium serializes a var() shorthand partially overridden by a longhand (for example
// `mask: var(--un-icon) no-repeat; mask-size: 100% 100%`) as empty longhands (`mask-image: ;`
// or `-webkit-mask-position-x: ;`). Writing that lossy cssText back through CSSOM drops the
// shorthand declaration, and identical lossy cssText hides URL updates inside it.
const LOSSY_CSSOM = /(?:^|[;{])\s*(?!--)[a-z-][a-z0-9-]*:\s*;/i
const FONT_FACE = /@font-face\b/i
const MAX_PATCH_RULES = 8000
const MAX_ANCHOR_PAIRS = 4096
type MutableRule = CSSRule & {
  style?: CSSStyleDeclaration; selectorText?: string; keyText?: string; media?: MediaList; conditionText?: string
  containerName?: string; containerQuery?: string; name?: string; nameList?: readonly string[]; start?: string | null; end?: string | null
}
type RuleContainer = { cssRules: CSSRuleList; deleteRule?: (index: number) => void; insertRule?: (rule: string, index?: number) => number }
type EditableContainer = Required<RuleContainer>
const isContainer = (rule: object): rule is RuleContainer => Boolean((rule as Partial<RuleContainer>).cssRules)
const isEditable = (rule: object): rule is EditableContainer => isContainer(rule) && typeof rule.deleteRule === 'function' && typeof rule.insertRule === 'function'
/** What a rule is apart from its declarations and its nested rules: only a rule with the same header can be edited into another. */
const ruleHeader = (rule: MutableRule): string => JSON.stringify([
  rule.constructor.name, rule.selectorText, rule.keyText, rule.media?.mediaText, rule.conditionText,
  rule.containerName, rule.containerQuery, rule.name, rule.start, rule.end,
].map(part => part ?? null))
/** Edits `container` rule by rule into `next`, of the same length; false when a rule could not be edited in place. */
function syncRules(container: RuleContainer, next: CSSRuleList): boolean {
  if (container.cssRules.length !== next.length) return false
  for (let i = 0; i < next.length; i++) {
    const before = container.cssRules[i] as MutableRule, after = next[i] as MutableRule
    if (before.cssText === after.cssText) continue
    if ((before.style || isContainer(before)) && ruleHeader(before) === ruleHeader(after)) {
      if (before.style && after.style && before.style.cssText !== after.style.cssText) before.style.cssText = after.style.cssText
      if (isContainer(before) && isContainer(after) ? syncRules(before, after.cssRules) : isContainer(before) === isContainer(after)) continue
    }
    if (!isEditable(container)) return false
    container.deleteRule(i); container.insertRule(after.cssText, i)
  }
  return true
}
/** Rules that keep their place while others come and go around them; two with the same key can stand for each other. */
function anchorKey(rule: MutableRule): string | null {
  if (rule.type === 5 /* @font-face */) return `font:${rule.cssText}`
  // @layer statements and blocks stay in place: a new one makes Chromium rebuild its cascade layers, which drops every
  // CSS-connected FontFace of the sheet.
  if (rule.nameList) return `layers:${rule.cssText}`
  if (isEditable(rule) && (rule.constructor.name === 'CSSLayerBlockRule' || FONT_FACE.test(rule.cssText))) return `group:${ruleHeader(rule)}`
  return null
}
/** Whether editing `before` into `after` keeps at least one loaded @font-face. */
function keepsFont(before: MutableRule, after: MutableRule): boolean {
  if (before.cssText === after.cssText) return FONT_FACE.test(before.cssText)
  if (!isEditable(before) || !isContainer(after) || !FONT_FACE.test(before.cssText) || !FONT_FACE.test(after.cssText)) return false
  const inner = [...before.cssRules] as MutableRule[], next = [...after.cssRules] as MutableRule[]
  return matchAnchors(inner, next).some(([i, j]) => keepsFont(inner[i]!, next[j]!))
}
/** The longest run of anchors both lists hold in the same order, as index pairs; the first match of each when there are too many. */
function matchAnchors(before: readonly MutableRule[], after: readonly MutableRule[]): Array<[number, number]> {
  const anchorsOf = (rules: readonly MutableRule[]) => rules.flatMap((rule, index) => { const key = anchorKey(rule); return key ? [{ index, key, rule }] : [] })
  const old = anchorsOf(before), next = anchorsOf(after), pairs: Array<[number, number]> = []
  const same = (a: typeof old[number], b: typeof next[number]): boolean =>
    a.key === b.key && (!a.key.startsWith('group:') || a.rule.constructor.name === 'CSSLayerBlockRule' || keepsFont(a.rule, b.rule))
  if (old.length * next.length > MAX_ANCHOR_PAIRS) {
    let from = 0
    for (const a of old) {
      const hit = next.findIndex((b, j) => j >= from && same(a, b))
      if (hit >= 0) { pairs.push([a.index, next[hit]!.index]); from = hit + 1 }
    }
    return pairs
  }
  const width = next.length + 1, longest = new Uint16Array((old.length + 1) * width)
  for (let i = old.length - 1; i >= 0; i--) for (let j = next.length - 1; j >= 0; j--) {
    longest[i * width + j] = same(old[i]!, next[j]!) ? longest[(i + 1) * width + j + 1]! + 1 : Math.max(longest[(i + 1) * width + j]!, longest[i * width + j + 1]!)
  }
  for (let i = 0, j = 0; i < old.length && j < next.length;) {
    if (same(old[i]!, next[j]!)) pairs.push([old[i++]!.index, next[j++]!.index])
    else if (longest[(i + 1) * width + j]! >= longest[i * width + j + 1]!) i++
    else j++
  }
  return pairs
}
/** Edits `container` into `next` around the anchors both hold, so rules may be added and removed without reloading a font. */
function syncAroundAnchors(container: EditableContainer, next: readonly MutableRule[]): boolean {
  const old = [...container.cssRules] as MutableRule[]
  const bounds: Array<[number, number]> = [[-1, -1], ...matchAnchors(old, next), [old.length, next.length]]
  // From the end, so the indexes before the gap being edited stay valid.
  for (let g = bounds.length - 1; g >= 1; g--) {
    const [oldAnchor, nextAnchor] = bounds[g]!, oldStart = bounds[g - 1]![0] + 1, nextStart = bounds[g - 1]![1] + 1
    const before = old[oldAnchor], after = next[nextAnchor]
    if (before && after && before.cssText !== after.cssText && !(isEditable(before) && isContainer(after) && syncAroundAnchors(before, [...after.cssRules] as MutableRule[]))) return false
    const oldCount = oldAnchor - oldStart, nextCount = nextAnchor - nextStart
    for (let k = oldCount - 1; k >= nextCount; k--) container.deleteRule(oldStart + k)
    for (let k = 0; k < nextCount; k++) {
      const rule = next[nextStart + k]!, current = k < oldCount ? old[oldStart + k]! : null
      if (current?.cssText === rule.cssText) continue
      if (current?.style && rule.style && !isContainer(current) && !isContainer(rule) && ruleHeader(current) === ruleHeader(rule)) { current.style.cssText = rule.style.cssText; continue }
      if (current) container.deleteRule(oldStart + k)
      container.insertRule(rule.cssText, oldStart + k)
    }
  }
  return container.cssRules.length === next.length
}
/**
 * Edits a sheet with font faces into `text` and keeps the loaded faces; false when it has to be written whole. `sourceChanged`: the
 * page's own rules changed (a pruned sheet got its missing rules), not only the resource URLs in them.
 */
export function patchMirror2FontSheet(sheet: CSSStyleSheet, text: string, view: Window & typeof globalThis, sourceChanged: boolean): boolean {
  // replaceSync() drops @import, and @namespace cannot be inserted once other rules exist.
  if (!FONT_FACE.test(text) || /@(?:import|namespace)\b/i.test(text)) return false
  try {
    const old = [...sheet.cssRules] as MutableRule[]
    if (old.some(rule => rule.type === 3 /* @import */ || rule.type === 10 /* @namespace */)) return false
    const parsed = new view.CSSStyleSheet(); parsed.replaceSync(text)
    const next = [...parsed.cssRules] as MutableRule[]
    if (next.length > MAX_PATCH_RULES || next.some(rule => LOSSY_CSSOM.test(rule.cssText))) return false
    if (!sourceChanged && old.length === next.length) return syncRules(sheet, parsed.cssRules)
    return matchAnchors(old, next).some(([i, j]) => keepsFont(old[i]!, next[j]!)) && syncAroundAnchors(sheet, next)
  } catch { return false }
}
export class Mirror2FontStyle {
  private raw = ''
  private rendered = ''
  private dirty = true
  private sheet: CSSStyleSheet | null = null
  constructor(readonly node: Element) {}
  set(raw: string): void { if (raw !== this.raw) { this.raw = raw; this.dirty = true } }
  private current(): CSSStyleSheet | null { return (this.node as HTMLStyleElement).sheet ?? null }
  paint(resolve: (text: string) => string): void {
    const text = resolve(this.raw), sheet = this.current()
    if (text === this.rendered && sheet === this.sheet && (!this.dirty || sheet)) { this.dirty = false; return }
    const view = this.node.ownerDocument.defaultView as (Window & typeof globalThis) | null
    const edited = Boolean(sheet && sheet === this.sheet && view?.CSSStyleSheet && patchMirror2FontSheet(sheet, text, view, this.dirty))
    if (!edited) this.node.textContent = text
    this.rendered = text; this.sheet = this.current(); this.dirty = false
  }
  attach(): void {
    const sheet = this.current()
    if (sheet === this.sheet) return
    // Initial insertion parses the text set above. A moved/replaced sheet must
    // recover hydrated URLs that were written through CSSOM, not textContent.
    if (this.sheet && this.node.textContent !== this.rendered) this.node.textContent = this.rendered
    this.sheet = this.current()
  }
  remove(): void { this.sheet = null }
}

// failed/unused font declarations do not describe the
// fonts used by visible text, controls or generated content. Let Chromium
// resolve the actual family, weight and unicode range for that rendered text.
const pseudoElements = ['::before', '::after'] as const
const sharedFontEncoder = new TextEncoder()
const hexAlphabet = '0123456789abcdef'

function bytesToHex(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer)
  let out = ''
  for (let i = 0; i < bytes.length; i += 1) {
    const b = bytes[i]!
    out += hexAlphabet[b >> 4]! + hexAlphabet[b & 0x0f]!
  }
  return out
}

function fontShorthand(font: CSSStyleDeclaration): string {
  if (font.font) return font.font
  const family = font.fontFamily?.trim()
  if (!family) return ''
  return `${font.fontStyle?.trim() || 'normal'} ${font.fontWeight?.trim() || '400'} ${font.fontSize?.trim() || '16px'} ${family}`
}

function generatedContentText(raw: string): string {
  if (!raw || raw === 'none' || raw === 'normal') return ''
  let out = '', depth = 0, beforeAltEnd = raw.length
  for (let i = 0; i < raw.length; i++) {
    const c = raw[i]!
    if (c === '(') { depth++; continue }
    if (c === ')') { if (depth > 0) depth--; continue }
    if (depth === 0 && c === '/') { beforeAltEnd = i; break }
    if (c === '"' || c === "'") {
      let s = ''
      for (i++; i < raw.length && raw[i] !== c; i++) {
        if (raw[i] === '\\' && i + 1 < raw.length) {
          const rest = raw.slice(i + 1)
          const hex = /^([0-9a-fA-F]{1,6})\s?/.exec(rest)
          if (hex) { s += String.fromCodePoint(Math.min(parseInt(hex[1]!, 16), 0x10ffff) || 0xfffd); i += hex[0].length }
          else { s += raw[++i]! }
        } else {
          s += raw[i]!
        }
      }
      if (depth === 0) out += s
    }
  }
  if (out) return out
  return /\b(?:counters?|open-quote|close-quote)\b/i.test(raw.slice(0, beforeAltEnd)) ? '0' : ''
}

export function mirror2RenderedFontReady(element: Element, style: CSSStyleDeclaration): boolean {
  const doc = element.ownerDocument
  const ready = (font: CSSStyleDeclaration, text: string): boolean => {
    if (!text.trim() || font.visibility !== 'visible' || Number(font.opacity) === 0) return true
    const spec = fontShorthand(font)
    try { return !!spec && doc.fonts.check(spec, text) } catch { return false }
  }
  let text = ''
  const children = element.childNodes
  for (let i = 0; i < children.length; i += 1) {
    const node = children[i]!
    if (node.nodeType === 3) text += node.textContent ?? ''
  }
  if (element.localName === 'input' || element.localName === 'textarea') {
    const control = element as HTMLInputElement | HTMLTextAreaElement
    text += control.value || control.placeholder
  }
  if (!ready(style, text)) return false
  const view = doc.defaultView
  if (view) {
    for (let i = 0; i < pseudoElements.length; i += 1) {
      const generated = view.getComputedStyle(element, pseudoElements[i]!)
      const generatedText = generated?.content ? generatedContentText(generated.content) : ''
      if (generated && generatedText && !ready(generated, generatedText)) return false
    }
  }
  return true
}

// canonical counterpart of the isolated observer descriptor.
export function mirror2FontDescriptor(font: FontFace): string {
  return JSON.stringify([font.family.replace(/^(['"])(.*)\1$/, '$2').trim().toLowerCase(), font.style.trim().replace(/\s+/g, ' '), font.weight === 'normal' ? '400' : font.weight.trim().replace(/\s+/g, ' '), font.stretch === 'normal' ? '100%' : font.stretch.trim(), font.unicodeRange.replace(/\s+/g, '').toUpperCase()])
}

const fontDigests = new WeakMap<FontFace, { descriptor: string; digest: Promise<string> }>()
function fontDigest(font: FontFace): Promise<string> {
  const descriptor = mirror2FontDescriptor(font), cached = fontDigests.get(font)
  if (cached?.descriptor === descriptor) return cached.digest
  const digest = crypto.subtle.digest('SHA-256', sharedFontEncoder.encode(descriptor)).then(bytesToHex)
  fontDigests.set(font, { descriptor, digest }); return digest
}

// the native document specifies required faces. Checking a
// complete font-family list would also test unused fallbacks, including ones
// that failed transiently before the primary font's bytes arrived.
export async function mirror2DocumentFontsReady(doc: Document, required: string[] | null | undefined, nativeFailures: ReadonlySet<string>): Promise<Mirror2FontsReady> {
  // A frame document without a font set (a detached or sandboxed frame) has no font to wait for.
  if (!doc.fonts) return { ready: true, checkRendered: false }
  if (required === null) return { ready: false, checkRendered: false, why: 'unknown' }
  await doc.fonts.ready
  const fonts = [...doc.fonts]
  if (fonts.length > 4096) return { ready: false, checkRendered: false, why: 'unknown' }
  if (required === undefined) {
    const errorDigests: Promise<string>[] = []
    for (let i = 0; i < fonts.length; i += 1) {
      if (fonts[i]!.status === 'error') errorDigests.push(fontDigest(fonts[i]!))
    }
    const failures = await Promise.all(errorDigests)
    for (let i = 0; i < failures.length; i += 1) {
      if (!nativeFailures.has(failures[i]!)) return { ready: true, checkRendered: true }
    }
    return { ready: true, checkRendered: false }
  }
  type FontEntry = { font: FontFace; descriptor: string; digest: string }
  const entryPromises = new Array<Promise<FontEntry>>(fonts.length)
  for (let i = 0; i < fonts.length; i += 1) {
    const font = fonts[i]!
    entryPromises[i] = fontDigest(font).then(digest => ({ font, descriptor: mirror2FontDescriptor(font), digest }))
  }
  const entries = await Promise.all(entryPromises)
  const byDigest = new Map<string, FontEntry[]>()
  for (let i = 0; i < entries.length; i += 1) {
    const entry = entries[i]!
    let bucket = byDigest.get(entry.digest)
    if (!bucket) { bucket = []; byDigest.set(entry.digest, bucket) }
    bucket.push(entry)
  }
  const needed: FontEntry[][] = []
  for (let i = 0; i < required.length; i += 1) {
    const bucket = byDigest.get(required[i]!)
    if (!bucket) return { ready: false, checkRendered: false, why: 'missing' }
    needed.push(bucket)
  }
  // A source-loaded face can be offscreen in this viewer. Load its already
  // kernel-materialized URL explicitly, rather than waiting for local layout.
  // Multiple @font-face rules can share one normalized descriptor (duplicate declarations or
  // an invalid unicode-range falling back to U+0-10FFFF): the native page fetches only the
  // winning face while shadowed siblings stay unloaded placeholders, so each required digest
  // is satisfied once at least one face in its bucket loads (still trying all siblings in
  // parallel so every materialized face preloads).
  const loadedBuckets = await Promise.all(needed.map(bucket => Promise.all(bucket.map(async entry => {
    if (!doc.fonts.has(entry.font) || mirror2FontDescriptor(entry.font) !== entry.descriptor) return false
    try { await entry.font.load() } catch { return false }
    return doc.fonts.has(entry.font) && entry.font.status === 'loaded' && mirror2FontDescriptor(entry.font) === entry.descriptor
  }))))
  for (let i = 0; i < loadedBuckets.length; i += 1) {
    if (!loadedBuckets[i]!.some(Boolean)) return { ready: false, checkRendered: false, why: 'loading' }
  }
  return { ready: true, checkRendered: false }
}

// MIRROR-ROBUST-ADOPT (accbrowser r5, postgresql.org docs: the copy was built at 13 s and the native preview stayed 53 s):
// fonts hold the handover only while the document, its resources or its font requirements are still changing. A face that
// never materializes, or a load that never settles, must not keep the preview forever; text reflows if it arrives later.
export function mirror2FontsHold(now: number, activityAt: readonly number[], holdMs: number): boolean { return now - Math.max(...activityAt) < holdMs }
/** `why` names the unmet condition for the handover diagnostic: no font requirements yet, a required face not in the document, or a face still loading. */
export type Mirror2FontsReady = { ready: boolean; checkRendered: boolean; why?: 'unknown' | 'missing' | 'loading' }
export async function mirror2FontsWithin(check: Promise<Mirror2FontsReady>, ms: number): Promise<Mirror2FontsReady> {
  let timer: ReturnType<typeof setTimeout> | undefined
  try { return await Promise.race([check, new Promise<Mirror2FontsReady>(resolve => { timer = setTimeout(() => resolve({ ready: false, checkRendered: false, why: 'loading' }), ms) })]) } finally { clearTimeout(timer) }
}

/** A handover that has waited this long for images, fonts or resource slices goes ahead: those load into the live copy afterwards. */
export const MIRROR2_HANDOVER_CAP_MS = 3000
export function mirror2HandoverOverdue(now: number, documentAt: number): boolean { return documentAt > 0 && now - documentAt >= MIRROR2_HANDOVER_CAP_MS }
