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
const UNPATCHABLE_AT_RULE = /@(?:import|namespace)\b/i
const MAX_PATCH_RULES = 8000
const MAX_ANCHOR_LCS_CELLS = 4096
type RuleContainer = {
  cssRules: CSSRuleList
  deleteRule?: (index: number) => void
  insertRule?: (rule: string, index?: number) => number
}
type MutableRule = CSSRule & {
  style?: CSSStyleDeclaration
  selectorText?: string
  keyText?: string
  cssRules?: CSSRuleList
  media?: MediaList
  conditionText?: string
  containerName?: string
  containerQuery?: string
  name?: string
  start?: string | null
  end?: string | null
  deleteRule?: (index: number) => void
  insertRule?: (rule: string, index?: number) => number
}
function sameRuleHeader(before: MutableRule, after: MutableRule): boolean {
  return before.constructor === after.constructor
    && before.selectorText === after.selectorText
    && before.keyText === after.keyText
    && before.media?.mediaText === after.media?.mediaText
    && before.conditionText === after.conditionText
    && before.containerName === after.containerName
    && before.containerQuery === after.containerQuery
    && before.name === after.name
    && before.start === after.start
    && before.end === after.end
}
function ruleHeaderKey(rule: MutableRule): string {
  return JSON.stringify([
    rule.constructor?.name ?? rule.type,
    rule.selectorText ?? null,
    rule.keyText ?? null,
    rule.media?.mediaText ?? null,
    rule.conditionText ?? null,
    rule.containerName ?? null,
    rule.containerQuery ?? null,
    rule.name ?? null,
    rule.start ?? null,
    rule.end ?? null,
  ])
}
function isPatchableGroup(rule: MutableRule): rule is MutableRule & Required<Pick<RuleContainer, 'cssRules' | 'deleteRule' | 'insertRule'>> {
  return Boolean(rule.cssRules && typeof rule.deleteRule === 'function' && typeof rule.insertRule === 'function')
}
function isLayerStatement(rule: MutableRule): boolean {
  return Array.isArray((rule as CSSRule & { nameList?: readonly string[] }).nameList)
}
function isLayerBlock(rule: MutableRule): boolean {
  return isPatchableGroup(rule) && rule.type === 0 && typeof rule.name === 'string' && !isLayerStatement(rule)
}
function anchorKey(rule: MutableRule): string | null {
  if (rule.type === 5) return `f:${rule.cssText}`
  // Preserving @layer statements and blocks in place avoids rebuilding Chromium's
  // CascadeLayerMap, which would otherwise evict every CSS-connected FontFace in the sheet.
  if (isLayerStatement(rule)) return `ls:${rule.cssText}`
  if (isLayerBlock(rule)) return `lb:${ruleHeaderKey(rule)}`
  if (isPatchableGroup(rule) && /@font-face\b/i.test(rule.cssText)) return `g:${ruleHeaderKey(rule)}`
  return null
}
function pairPreservesFont(a: MutableRule, b: MutableRule): boolean {
  if (a.type === 5) return a.cssText === b.cssText
  if (!isPatchableGroup(a) || !b.cssRules || !sameRuleHeader(a, b)) return false
  if (a.cssText === b.cssText) return /@font-face\b/i.test(a.cssText)
  if (!/@font-face\b/i.test(a.cssText) || !/@font-face\b/i.test(b.cssText)) return false
  const innerOld = [...a.cssRules] as MutableRule[], innerNext = [...b.cssRules] as MutableRule[]
  return matchAnchors(innerOld, innerNext).some(([oi, ni]) => {
    const oldRule = innerOld[oi], nextRule = innerNext[ni]
    return Boolean(oldRule && nextRule && pairPreservesFont(oldRule, nextRule))
  })
}
function matchAnchors(oldRules: readonly MutableRule[], nextRules: readonly MutableRule[]): Array<[number, number]> {
  const oldCands: Array<{ idx: number; key: string; rule: MutableRule }> = []
  const nextCands: Array<{ idx: number; key: string; rule: MutableRule }> = []
  for (let i = 0; i < oldRules.length; i++) {
    const rule = oldRules[i]
    if (!rule) continue
    const key = anchorKey(rule)
    if (key) oldCands.push({ idx: i, key, rule })
  }
  for (let j = 0; j < nextRules.length; j++) {
    const rule = nextRules[j]
    if (!rule) continue
    const key = anchorKey(rule)
    if (key) nextCands.push({ idx: j, key, rule })
  }
  if (!oldCands.length || !nextCands.length) return []
  const compatible = (a: { key: string; rule: MutableRule }, b: { key: string; rule: MutableRule }): boolean => {
    if (a.key !== b.key) return false
    if (a.rule.type === 5 || isLayerStatement(a.rule)) return true
    if (isLayerBlock(a.rule)) return sameRuleHeader(a.rule, b.rule)
    return pairPreservesFont(a.rule, b.rule)
  }
  const m = oldCands.length, n = nextCands.length
  if (m * n <= MAX_ANCHOR_LCS_CELLS) {
    const dp = new Uint16Array((m + 1) * (n + 1))
    const stride = n + 1
    for (let i = m - 1; i >= 0; i--) {
      const a = oldCands[i]!
      for (let j = n - 1; j >= 0; j--) {
        const b = nextCands[j]!
        dp[i * stride + j] = compatible(a, b)
          ? (dp[(i + 1) * stride + (j + 1)] ?? 0) + 1
          : Math.max(dp[(i + 1) * stride + j] ?? 0, dp[i * stride + (j + 1)] ?? 0)
      }
    }
    const pairs: Array<[number, number]> = []
    let i = 0, j = 0
    while (i < m && j < n) {
      const a = oldCands[i]!, b = nextCands[j]!
      if (compatible(a, b) && (dp[i * stride + j] ?? 0) === (dp[(i + 1) * stride + (j + 1)] ?? 0) + 1) {
        pairs.push([a.idx, b.idx])
        i++; j++
      } else if ((dp[(i + 1) * stride + j] ?? 0) >= (dp[i * stride + (j + 1)] ?? 0)) {
        i++
      } else {
        j++
      }
    }
    return pairs
  }
  const pairs: Array<[number, number]> = []
  let start = 0
  for (let i = 0; i < m; i++) {
    const a = oldCands[i]!
    for (let j = start; j < n; j++) {
      const b = nextCands[j]!
      if (compatible(a, b)) {
        pairs.push([a.idx, b.idx])
        start = j + 1
        break
      }
    }
  }
  return pairs
}
function syncSameLengthRules(container: RuleContainer, nextRules: readonly MutableRule[]): boolean {
  const current = container.cssRules
  if (current.length !== nextRules.length) return false
  for (let i = 0; i < nextRules.length; i++) {
    const before = current[i] as MutableRule | undefined, after = nextRules[i]
    if (!before || !after) return false
    if (before.cssText === after.cssText) continue
    if (sameRuleHeader(before, after)) {
      let ok = true
      if (before.style && after.style && before.style.cssText !== after.style.cssText) {
        before.style.cssText = after.style.cssText
      }
      if (before.cssRules && after.cssRules) {
        ok = syncSameLengthRules(before as RuleContainer, [...after.cssRules] as MutableRule[])
      } else if (before.cssRules || after.cssRules) {
        ok = false
      }
      if (ok && (before.style || before.cssRules)) continue
    }
    if (typeof container.deleteRule !== 'function' || typeof container.insertRule !== 'function') return false
    container.deleteRule(i)
    container.insertRule(after.cssText, i)
  }
  return true
}
function patchWithFontAnchors(container: RuleContainer, nextRules: readonly MutableRule[], requireFont = true): boolean {
  if (typeof container.deleteRule !== 'function' || typeof container.insertRule !== 'function') return false
  const oldRules = [...container.cssRules] as MutableRule[]
  const anchors = matchAnchors(oldRules, nextRules)
  if (requireFont && !anchors.some(([oi, ni]) => {
    const oldRule = oldRules[oi], nextRule = nextRules[ni]
    return Boolean(oldRule && nextRule && pairPreservesFont(oldRule, nextRule))
  })) return false
  const bounds: Array<[number, number]> = [[-1, -1], ...anchors, [oldRules.length, nextRules.length]]
  for (let g = bounds.length - 1; g >= 1; g--) {
    const [oPrev, nPrev] = bounds[g - 1]!
    const [oCurr, nCurr] = bounds[g]!
    if (oCurr < oldRules.length) {
      const anchorOld = oldRules[oCurr], anchorNext = nextRules[nCurr]
      if (!anchorOld || !anchorNext) return false
      if (anchorOld.cssText !== anchorNext.cssText) {
        if (!isPatchableGroup(anchorOld) || !anchorNext.cssRules) return false
        if (!patchWithFontAnchors(anchorOld, [...anchorNext.cssRules] as MutableRule[], false)) return false
      }
    }
    const oldStart = oPrev + 1, oldCount = oCurr - oldStart
    const newStart = nPrev + 1, newCount = nCurr - newStart
    const shared = Math.min(oldCount, newCount)
    for (let k = oldCount - 1; k >= shared; k--) container.deleteRule(oldStart + k)
    for (let k = 0; k < shared; k++) {
      const before = container.cssRules[oldStart + k] as MutableRule | undefined
      const after = nextRules[newStart + k]
      if (!before || !after) return false
      if (before.cssText === after.cssText) continue
      if (sameRuleHeader(before, after) && before.style && after.style && !before.cssRules && !after.cssRules) {
        before.style.cssText = after.style.cssText
      } else {
        container.deleteRule(oldStart + k)
        container.insertRule(after.cssText, oldStart + k)
      }
    }
    for (let k = shared; k < newCount; k++) {
      const after = nextRules[newStart + k]
      if (!after) return false
      container.insertRule(after.cssText, oldStart + k)
    }
  }
  return container.cssRules.length === nextRules.length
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
    if (text === this.rendered && sheet === this.sheet && (!this.dirty || sheet !== null)) { this.dirty = false; return }
    const view = this.node.ownerDocument.defaultView as (Window & typeof globalThis) | null
    let edited = false
    const hasFonts = this.dirty ? /@font-face\b/i.test(this.rendered) && /@font-face\b/i.test(text) : /@font-face\b/i.test(this.raw)
    if (sheet && sheet === this.sheet && hasFonts && view?.CSSStyleSheet && !UNPATCHABLE_AT_RULE.test(text)) {
      try {
        const existing = [...sheet.cssRules]
        if (!existing.some(rule => rule.type === 3 || rule.type === 10)) {
          const parsed = new view.CSSStyleSheet(); parsed.replaceSync(text)
          const next = [...parsed.cssRules] as MutableRule[]
          if (next.length <= MAX_PATCH_RULES && !next.some(rule => LOSSY_CSSOM.test(rule.cssText))) {
            edited = !this.dirty && next.length === existing.length
              ? syncSameLengthRules(sheet, next)
              : patchWithFontAnchors(sheet, next)
          }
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

export function mirror2RenderedFontReady(element: Element, style: CSSStyleDeclaration): boolean {
  const doc = element.ownerDocument
  const ready = (font: CSSStyleDeclaration, text: string): boolean => {
    if (!text.trim() || font.visibility !== 'visible' || Number(font.opacity) === 0) return true
    try { return !!font.font && doc.fonts.check(font.font, text) } catch { return false }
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
      const generated = view.getComputedStyle(element, pseudoElements[i]!), content = generated?.content
      if (generated && content && content !== 'none' && content !== 'normal' && content !== '""' && content !== "''" && !content.startsWith('url(') && !ready(generated, content)) return false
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
