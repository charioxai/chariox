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
type MutableRule = CSSRule & {
  style?: CSSStyleDeclaration; selectorText?: string; keyText?: string; media?: MediaList; conditionText?: string
  containerName?: string; containerQuery?: string; name?: string; start?: string | null; end?: string | null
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
export function patchMirror2FontSheet(sheet: CSSStyleSheet, text: string, view: Window & typeof globalThis): boolean {
  try {
    const parsed = new view.CSSStyleSheet(); parsed.replaceSync(text)
    if ([...parsed.cssRules].some(rule => LOSSY_CSSOM.test(rule.cssText))) return false
    return syncRules(sheet, parsed.cssRules)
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
    if (!this.dirty && text === this.rendered && sheet === this.sheet) return
    const view = this.node.ownerDocument.defaultView as (Window & typeof globalThis) | null
    const edited = !this.dirty && Boolean(sheet && sheet === this.sheet && /@font-face\b/i.test(this.raw) && view?.CSSStyleSheet && patchMirror2FontSheet(sheet, text, view))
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
  const needed: FontEntry[] = []
  for (let i = 0; i < required.length; i += 1) {
    const bucket = byDigest.get(required[i]!)
    if (!bucket) return { ready: false, checkRendered: false, why: 'missing' }
    for (let j = 0; j < bucket.length; j += 1) needed.push(bucket[j]!)
  }
  // A source-loaded face can be offscreen in this viewer. Load its already
  // kernel-materialized URL explicitly, rather than waiting for local layout.
  const loadPromises = new Array<Promise<boolean>>(needed.length)
  for (let i = 0; i < needed.length; i += 1) {
    const entry = needed[i]!
    loadPromises[i] = (async () => {
      if (!doc.fonts.has(entry.font) || mirror2FontDescriptor(entry.font) !== entry.descriptor) return false
      try { await entry.font.load() } catch { return false }
      return doc.fonts.has(entry.font) && entry.font.status === 'loaded' && mirror2FontDescriptor(entry.font) === entry.descriptor
    })()
  }
  const loaded = await Promise.all(loadPromises)
  for (let i = 0; i < loaded.length; i += 1) {
    if (!loaded[i]) return { ready: false, checkRendered: false, why: 'loading' }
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
export const MIRROR2_HANDOVER_CAP_MS = 12000
/** With no native preview on screen the old page is what the person sees: nothing is worth waiting for. */
export const MIRROR2_HANDOVER_HURRY_MS = 3000
export function mirror2HandoverOverdue(now: number, documentAt: number, hurry = false): boolean { return documentAt > 0 && now - documentAt >= (hurry ? MIRROR2_HANDOVER_HURRY_MS : MIRROR2_HANDOVER_CAP_MS) }
