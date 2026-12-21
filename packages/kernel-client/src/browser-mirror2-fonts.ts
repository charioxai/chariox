// An empty TrueType face mapped only to the Unicode noncharacter U+10FFFF. Its valid
// bytes keep missing-family shadows from failing and exposing viewer-only system fonts.
export function mirror2AbsentFont(): Blob {
  return new Blob([Uint8Array.from(atob('AAEAAAAKAIAAAwAgT1MvMkTfQ5sAAAEoAAAAYGNtYXAAPQCxAAABkAAAAFBnbHlmAAAAAAAAAegAAAABaGVhZFdhoeAAAACsAAAANmhoZWEDIf86AAAA5AAAACRobXR4AAAAAAAAAYgAAAAGbG9jYQAAAAAAAAHgAAAABm1heHAAAwACAAABCAAAACBuYW1lyF5UQAAAAewAAADYcG9zdG52ed4AAALEAAAALAABAAAAAQAA+Kk0lF8PPPUAAwPoAAAAAHwlsIAAAAAAfCWwgAAAAAAAAAAAAAAAAwACAAAAAAAAAAEAAAMg/zgAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAABAAEAAAACAAAAAAAAAAAAAgAAAAAAAAAAAAAAAAAAAAAAAwAAAZAABQAEAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAgAAAAAAAAAAAAAAPz8/PwAA/////wMg/zgAAAMgAMgAAAAAAAAAAAAAAAAAAAAgAAAAAAAAAAAAAAAAAAMAAAADAAAAHAADAAEAAAAcAAMACgAAADQABAAYAAAAAgACAAAAAP//AAD//wABAAAADAAAAAAAHAAAAAAAAAABABD//wAQ//8AAAABAAAAAAAAAAAAAAAAAAAACgB+AAEAAAAAAAEADAAAAAEAAAAAAAIABwAMAAEAAAAAAAMADAAAAAEAAAAAAAQADAAAAAEAAAAAAAYACwATAAMAAQQJAAEAGAAeAAMAAQQJAAIADgA2AAMAAQQJAAMAGAAeAAMAAQQJAAQAGAAeAAMAAQQJAAYAFgBETWlycm9yIEVtcHR5UmVndWxhck1pcnJvckVtcHR5AE0AaQByAHIAbwByACAARQBtAHAAdAB5AFIAZQBnAHUAbABhAHIATQBpAHIAcgBvAHIARQBtAHAAdAB5AAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAgAAAQIFZW1wdHk='), char => char.charCodeAt(0))], { type: 'font/ttf' })
}

// MP-08/MP-10/MP-11: preserve font-face objects when unrelated image URLs hydrate.
// CSSOM edits keep the source style node, cascade order and DOM selectors intact.
type MutableRule = CSSRule & { style?: CSSStyleDeclaration; selectorText?: string }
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
    let edited = false
    if (!this.dirty && sheet && sheet === this.sheet && /@font-face\b/i.test(this.raw) && view?.CSSStyleSheet) {
      try {
        const parsed = new view.CSSStyleSheet(); parsed.replaceSync(text)
        const next = [...parsed.cssRules]
        if (next.length === sheet.cssRules.length) {
          for (let i = 0; i < next.length; i++) {
            const before = sheet.cssRules[i] as MutableRule, after = next[i] as MutableRule
            if (before.cssText === after.cssText) continue
            if (before.type === after.type && before.style && after.style && before.selectorText === after.selectorText) before.style.cssText = after.style.cssText
            else { sheet.deleteRule(i); sheet.insertRule(after.cssText, i) }
          }
          edited = true
        }
      } catch { /* use the original complete-sheet path if CSSOM editing is unavailable */ }
    }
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

function pseudoContentText(content: string): string {
  const trimmed = content.trim()
  if (!trimmed || trimmed === 'none' || trimmed === 'normal') return ''
  // CSS Content Level 3: drop non-visual alternative text after a top-level '/'.
  let value = '', i = 0, sawString = false, sawOther = false
  while (i < trimmed.length) {
    while (i < trimmed.length && /\s/.test(trimmed[i]!)) i++
    if (i >= trimmed.length || trimmed[i] === '/') break
    const ch = trimmed[i]!
    if (ch === '"' || ch === "'") {
      sawString = true; i++
      while (i < trimmed.length && trimmed[i] !== ch) {
        if (trimmed[i] === '\\' && i + 1 < trimmed.length) {
          i++
          if (/[0-9a-fA-F]/.test(trimmed[i]!)) {
            let hex = ''
            while (i < trimmed.length && hex.length < 6 && /[0-9a-fA-F]/.test(trimmed[i]!)) hex += trimmed[i++]!
            if (i < trimmed.length && /\s/.test(trimmed[i]!)) i++
            const cp = parseInt(hex, 16)
            if (cp > 0 && cp <= 0x10ffff) value += cp >= 0xd800 && cp <= 0xdfff ? '\ufffd' : String.fromCodePoint(cp)
          } else value += trimmed[i++]!
        } else value += trimmed[i++]!
      }
      if (i < trimmed.length && trimmed[i] === ch) i++
      continue
    }
    if (trimmed.slice(i).toLowerCase().startsWith('url(')) {
      let depth = 0, quote = ''
      while (i < trimmed.length) {
        const c = trimmed[i++]!
        if (quote) { if (c === '\\') { if (i < trimmed.length) i++ } else if (c === quote) quote = '' }
        else if (c === '"' || c === "'") quote = c
        else if (c === '(') depth++
        else if (c === ')') { if (--depth <= 0) break }
      }
      continue
    }
    sawOther = true
    const start = i
    while (i < trimmed.length && !/\s/.test(trimmed[i]!) && trimmed[i] !== '/') i++
    value += trimmed.slice(start, i)
  }
  return sawString || sawOther ? value : ''
}

// MP-08/MP-10/MP-11: failed/unused font declarations do not describe the
// fonts used by visible text, controls or generated content. Let Chromium
// resolve the actual family, weight and unicode range for that rendered text.
export function mirror2RenderedFontReady(element: Element, style: CSSStyleDeclaration): boolean {
  const doc = element.ownerDocument
  const ready = (font: CSSStyleDeclaration, text: string): boolean => {
    if (!text.trim() || font.display === 'none' || font.visibility !== 'visible' || Number(font.opacity) === 0) return true
    try { return !!font.font && doc.fonts.check(font.font, text) } catch { return false }
  }
  let text = [...element.childNodes].filter(node => node.nodeType === 3).map(node => node.textContent ?? '').join('')
  if (['input', 'textarea'].includes(element.localName)) {
    const control = element as HTMLInputElement | HTMLTextAreaElement
    text += control.value || control.placeholder || ''
  }
  if (!ready(style, text)) return false
  for (const pseudo of ['::before', '::after']) {
    const generated = doc.defaultView?.getComputedStyle(element, pseudo), content = generated?.content
    if (generated && content) {
      const rendered = pseudoContentText(content)
      if (rendered && !ready(generated, rendered)) return false
    }
  }
  return true
}

// MP-08/MP-10/MP-11: canonical counterpart of the isolated observer descriptor.
export function mirror2FontDescriptor(font: FontFace): string {
  return JSON.stringify([font.family.replace(/^(['"])(.*)\1$/, '$2').trim().toLowerCase(), font.style.trim().replace(/\s+/g, ' '), font.weight === 'normal' ? '400' : font.weight.trim().replace(/\s+/g, ' '), font.stretch === 'normal' ? '100%' : font.stretch.trim(), font.unicodeRange.replace(/\s+/g, '').toUpperCase()])
}

const fontDigests = new WeakMap<FontFace, { descriptor: string; digest: Promise<string> }>()
function fontDigest(font: FontFace): Promise<string> {
  const descriptor = mirror2FontDescriptor(font), cached = fontDigests.get(font)
  if (cached?.descriptor === descriptor) return cached.digest
  const digest = crypto.subtle.digest('SHA-256', new TextEncoder().encode(descriptor)).then(bytes => Array.from(new Uint8Array(bytes), value => value.toString(16).padStart(2, '0')).join(''))
  fontDigests.set(font, { descriptor, digest }); return digest
}

// MP-08/MP-10/MP-11: the native document specifies required faces. Checking a
// complete font-family list would also test unused fallbacks, including ones
// that failed transiently before the primary font's bytes arrived.
export async function mirror2DocumentFontsReady(doc: Document, required: string[] | null | undefined, nativeFailures: ReadonlySet<string>): Promise<{ ready: boolean; checkRendered: boolean }> {
  if (required === null) return { ready: false, checkRendered: false }
  await doc.fonts.ready
  const fonts = [...doc.fonts]
  if (fonts.length > 4096) return { ready: false, checkRendered: false }
  if (required === undefined) {
    const failures = await Promise.all(fonts.filter(font => font.status === 'error').map(fontDigest))
    return { ready: true, checkRendered: failures.some(signature => !nativeFailures.has(signature)) }
  }
  const entries = await Promise.all(fonts.map(async font => ({ font, descriptor: mirror2FontDescriptor(font), digest: await fontDigest(font) })))
  const needed = required.flatMap(signature => entries.filter(entry => entry.digest === signature))
  if (required.some(signature => !entries.some(entry => entry.digest === signature))) return { ready: false, checkRendered: false }
  // A source-loaded face can be offscreen in this viewer. Load its already
  // kernel-materialized URL explicitly, rather than waiting for local layout.
  const loaded = await Promise.all(needed.map(async entry => {
    if (!doc.fonts.has(entry.font) || mirror2FontDescriptor(entry.font) !== entry.descriptor) return false
    try { await entry.font.load() } catch { return false }
    return doc.fonts.has(entry.font) && entry.font.status === 'loaded' && mirror2FontDescriptor(entry.font) === entry.descriptor
  }))
  return { ready: loaded.every(Boolean), checkRendered: false }
}
