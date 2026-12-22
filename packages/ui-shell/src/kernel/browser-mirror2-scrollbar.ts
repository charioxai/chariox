// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { Mirror2Op, Mirror2Record } from './browser-mirror2-types.js'
// BUX-1 / elpais: a page in the kernel's Chrome takes no room for scrollbars (Emulation.setScrollbarsHidden on every page,
// browser-controller-cdp.mjs), so a page sized to 100vw fits and a banner's close control stays in view. A mirrored page is laid
// out the same way, whatever scrollbar style it asks for: a skin, scrollbar-width or scrollbar-color would otherwise give it a
// gutter the kernel's page does not have, and the text re-wraps. An important declaration in a layer beats a page's own, important
// or not. The page's scroll position is shown by the viewer's overlay thumbs (kernel-browser/mirror-scroll-thumbs.ts).
const clearParts = ':root::-webkit-scrollbar-thumb,:root::-webkit-scrollbar-track,:root::-webkit-scrollbar-corner,:root::-webkit-scrollbar-button'
const nativeRootGutter = (width: number) => `:root{scrollbar-width:auto!important;scrollbar-color:auto!important}
:root::-webkit-scrollbar{all:initial!important;width:${width}px!important;height:0!important}
${clearParts}{all:initial!important}`
const skinRootGutter = `:root::-webkit-scrollbar{width:15px;height:0!important}
${clearParts}{background:transparent!important;border:0!important;box-shadow:none!important}`
const NONE_SCROLLBAR_STYLE = `@layer chariox-native-scrollbar{
:where(*){scrollbar-width:none!important}
}`
const wrapRootGutter = (rule: string) => `@layer chariox-native-scrollbar{
:where(:not(:root)){scrollbar-width:none!important}
${rule}
}`
const THIN_SCROLLBAR_STYLE = wrapRootGutter(nativeRootGutter(10))
const CLASSIC_SCROLLBAR_STYLE = wrapRootGutter(nativeRootGutter(15))
const SKIN_SCROLLBAR_STYLE = wrapRootGutter(skinRootGutter)

export function nativeScrollbarStyle(rootGutter: RootGutter = 'none'): string {
  if (rootGutter === 'none') return NONE_SCROLLBAR_STYLE
  if (rootGutter === 'skin') return SKIN_SCROLLBAR_STYLE
  if (rootGutter === 'thin') return THIN_SCROLLBAR_STYLE
  if (rootGutter === 'classic') return CLASSIC_SCROLLBAR_STYLE
  return wrapRootGutter(nativeRootGutter(rootGutter))
}

// nasa.gov (browserfidelity r2), c#668: the kernel's hidden scrollbars still leave a root that asks for `scrollbar-gutter: stable`
// the width its own scrollbar style gives, so the page's root box is that much narrower than the viewport. Chrome ignores a
// ::-webkit-scrollbar skin on an element whose scrollbar-width or scrollbar-color is not auto. Read with the page's own values:
//   gutter auto (overflow any)                  -> no gutter                      'none'
//   gutter stable, scrollbar-width none         -> no gutter                      'none'
//   gutter stable, scrollbar-width thin         -> native thin bar, 10 px; skin ignored   'thin'
//   gutter stable, scrollbar-color not auto     -> native classic bar, 15 px; skin ignored 'classic'
//   gutter stable, width and colour auto, a skin on <body> -> that skin's width   number
//   gutter stable, width and colour auto        -> the page's skin (width, display), else classic 15 px  'skin'
// angular.dev (browserfidelity r7): Chrome takes the viewport's skin from <body> before the root (when the body's own
// scrollbar-width and scrollbar-color are auto). The mirror's body has no skin (scrollbar-width none), so its root gets that width.
// A mirrored root gets an invisible bar of that width: Chrome and Safari lay a styled bar out at its own width on every
// platform, overlay scrollbars included. A native width resets the page's skin, which the kernel's Chrome ignored; a skin keeps
// the page's width, only its paint is cleared. A bar takes no height, as the kernel's hidden horizontal bar takes none.
type RootGutter = 'none' | 'thin' | 'classic' | 'skin' | number

// What syncNativeScrollbarGutter reads comes from the root's and the body's own style: their attributes, the document's sheets
// (style and link elements, sheet text, adopted sheets), the page size and the frame documents inside it (their elements' attributes
// and sizes). Any other mutation, such as a scroll
// animation's inline transforms, cannot change it, unless a relational rule makes the root's or the body's style follow the
// elements below them (RelationalGutter). A `children` op is judged by the nodes it touches (nodeFeedsGutter, recordFeedsGutter).
export function feedsGutter(op: Mirror2Op, node: Node): boolean {
  switch (op.op) {
    case 'css': case 'adopted': return true
    case 'attr': { const element = node as Element, doc = element.ownerDocument; return element === doc.documentElement || element === doc.body || ownsSheet(element) }
    case 'size': return (node as Element).localName === 'iframe'
    case 'text': return node.parentNode?.nodeName === 'STYLE'
    default: return false
  }
}
export function feedsGutterSheets(op: Mirror2Op, node: Node): boolean {
  switch (op.op) {
    case 'css': case 'adopted': return true
    case 'attr': return ownsSheet(node as Element)
    case 'size': return (node as Element).localName === 'iframe'
    case 'text': return node.parentNode?.nodeName === 'STYLE'
    default: return false
  }
}
/** An element that carries a sheet, or a document with its own. */
export const ownsSheet = (element: Element): boolean => element.localName === 'style' || element.localName === 'link' || element.localName === 'iframe'
/** Nodes whose arrival, removal or move changes the gutter rules or what they apply to. */
export const recordFeedsGutter = (record: Mirror2Record): boolean => record.kind === 'frame' || record.tag === 'style' || record.tag === 'link' || record.tag === 'iframe' || record.tag === 'body'
export const nodeFeedsGutter = (node: Node): boolean => node.nodeType === 1 && (ownsSheet(node as Element) || (node as Element).localName === 'body' || (node as Element).querySelector('style, link, iframe, body') !== null)
type SheetScan = {
  hasStableRule: boolean
  hasHideRule: boolean
  hasSkinRule: boolean
  selectors: string[]
  gutterSelectors: string[]
  gutterVarSelectors: string[]
  displaySelectors: string[]
  displayVarSelectors: string[]
  bgSelectors: string[]
  bgVarSelectors: string[]
  varSelectors: string[]
  mediaQueries: string[]
  hasUnparseable: boolean
  lastKey?: string | null
  lastRoot?: Element | null
  lastBody?: Element | null
  lastFrame?: HTMLIFrameElement | null
  appliedCss?: string
}
const sheetCache = new WeakMap<Document, SheetScan>()
const hiddenScrollbars = new WeakMap<Document, { x: boolean; y: boolean }>()

/** Axes whose viewport scrollbar the page itself hides (scrollbar-width: none or ::-webkit-scrollbar), read without the mirror's override sheet. */
export function hiddenViewportScrollbars(doc: Document): { x: boolean; y: boolean } {
  return hiddenScrollbars.get(doc) ?? { x: false, y: false }
}

function scanGutterSheets(doc: Document, ownSheet: CSSStyleSheet): SheetScan {
  const selectors: string[] = []
  const gutterSelectors: string[] = []
  const gutterVarSelectors: string[] = []
  const displaySelectors: string[] = []
  const displayVarSelectors: string[] = []
  const bgSelectors: string[] = []
  const bgVarSelectors: string[] = []
  const varSelectors: string[] = []
  const mediaQueries = new Set<string>()
  const state: CollectState = { hasStableRule: false, hasHideRule: false, hasSkinRule: false, hasUnparseable: false, gutterSelectors, gutterVarSelectors, displaySelectors, displayVarSelectors, bgSelectors, bgVarSelectors, varSelectors, mediaQueries }
  const styleSheets = doc.styleSheets
  for (let i = 0; i < styleSheets.length; i += 1) {
    const sheet = styleSheets[i]!
    if (sheet === ownSheet) continue
    const media = sheet.media?.mediaText?.trim() ?? ''
    collect(sheet, selectors, null, state, media && media.toLowerCase() !== 'all' ? [media] : [])
  }
  const adopted = doc.adoptedStyleSheets
  for (let i = 0; i < adopted.length; i += 1) {
    const sheet = adopted[i]!
    if (sheet === ownSheet) continue
    const media = sheet.media?.mediaText?.trim() ?? ''
    collect(sheet, selectors, null, state, media && media.toLowerCase() !== 'all' ? [media] : [])
  }
  const result: SheetScan = {
    hasStableRule: state.hasStableRule,
    hasHideRule: state.hasHideRule,
    hasSkinRule: state.hasSkinRule,
    selectors,
    gutterSelectors,
    gutterVarSelectors,
    displaySelectors,
    displayVarSelectors,
    bgSelectors,
    bgVarSelectors,
    varSelectors,
    mediaQueries: [...mediaQueries],
    hasUnparseable: state.hasUnparseable,
  }
  sheetCache.set(doc, result)
  return result
}
const INLINE_GUTTER_PROPS = ['scrollbar-gutter', 'scrollbar-width', 'scrollbar-color', 'all'] as const
// CSSStyleDeclaration subclasses such as CSSPositionTryDescriptors expose length and item(i)
// without numeric index properties (style[i] is undefined in Chromium).
function stylePropertyName(style: CSSStyleDeclaration, index: number): string {
  return (typeof style.item === 'function' ? style.item(index) : '') || style[index] || ''
}
const INLINE_BG_PROPS = ['background', 'background-color', 'color-scheme', 'direction'] as const
function inlineGutterKey(doc: Document, includeDisplay: boolean, includeVars: boolean, includeBg: boolean): { key: string; hasVar: boolean } {
  let key = '', hasVar = false
  for (let idx = 0; idx < 2; idx += 1) {
    const el = idx === 0 ? doc.documentElement : doc.body
    const st = (el as HTMLElement | null)?.style
    if (!st) { key += ';'; continue }
    for (const p of INLINE_GUTTER_PROPS) {
      const v = st.getPropertyValue(p)
      if (v) {
        const prio = st.getPropertyPriority?.(p) ?? ''
        key += `${p}:${v}${prio ? '!' + prio : ''};`
        if (v.includes('var(')) hasVar = true
      }
    }
    if (includeBg) {
      for (const p of INLINE_BG_PROPS) {
        const v = st.getPropertyValue(p)
        if (v) {
          const prio = st.getPropertyPriority?.(p) ?? ''
          key += `${p}:${v}${prio ? '!' + prio : ''};`
          if (v.includes('var(')) hasVar = true
        }
      }
    }
    if (includeDisplay && el === doc.body) {
      const d = st.getPropertyValue('display')
      if (d) {
        const prio = st.getPropertyPriority?.('display') ?? ''
        key += `display:${d}${prio ? '!' + prio : ''};`
        if (d.includes('var(')) hasVar = true
      }
    }
    if (includeVars || hasVar) {
      for (let i = 0; i < st.length; i++) {
        const name = stylePropertyName(st, i)
        if (!name) continue
        if (name.startsWith('--')) {
          const prio = st.getPropertyPriority?.(name) ?? ''
          key += `${name}:${st.getPropertyValue(name)}${prio ? '!' + prio : ''};`
        }
      }
    }
    key += '|'
  }
  return { key, hasVar }
}
function mediaActive(media: MediaList | undefined, view: Window): boolean {
  const text = media?.mediaText?.trim()
  if (!text || typeof view.matchMedia !== 'function') return true
  try { return view.matchMedia(text).matches } catch { return false }
}
function hasActiveScrollbarPseudo(container: CSSStyleSheet | CSSRule, el: Element, view: Window, parent: string | null = null): boolean {
  if ('disabled' in container && (container as CSSStyleSheet).disabled) return false
  if ('media' in container && !mediaActive((container as CSSMediaRule | CSSStyleSheet | CSSImportRule).media, view)) return false
  if ('conditionText' in container && !('media' in container)) {
    const cond = (container as CSSConditionRule).conditionText
    const ViewSupportsRule = (view as Window & { CSSSupportsRule?: typeof CSSSupportsRule }).CSSSupportsRule
    const isSupports = (typeof ViewSupportsRule === 'function' && container instanceof ViewSupportsRule)
      || (container as { type?: number }).type === 12
      || container.constructor?.name === 'CSSSupportsRule'
    if (!isSupports) return false
    const cssApi = (view as Window & { CSS?: { supports?: (cond: string) => boolean } }).CSS
    if (cond && typeof cssApi?.supports === 'function') {
      try { if (!cssApi.supports(cond)) return false } catch { return false }
    }
  }
  let rules: CSSRuleList | undefined
  try { rules = 'cssRules' in container ? (container as CSSStyleSheet | CSSGroupingRule).cssRules : undefined } catch { return false }
  for (const rule of rules ?? []) {
    const own = 'selectorText' in rule ? (rule as CSSStyleRule).selectorText : null
    const selector = own === null ? parent : parent === null ? own : nested(own, parent)
    if ('style' in rule && selector && selector.includes('-webkit-scrollbar')) {
      for (const item of splitList(selector)) {
        if (/::-webkit-scrollbar(?![\w-])/.test(item)) {
          try { if (el.matches(subject(item))) return true } catch { /* vendor/unsupported selector */ }
        }
      }
    }
    const imported = 'styleSheet' in rule ? (rule as CSSImportRule).styleSheet : null
    if (imported) {
      if (mediaActive((rule as CSSImportRule).media, view) && hasActiveScrollbarPseudo(imported, el, view, null)) return true
    } else if ('cssRules' in rule && hasActiveScrollbarPseudo(rule, el, view, selector)) {
      return true
    }
  }
  return false
}
function hasActiveBodySkinRule(doc: Document, body: Element, view: Window, ownSheet: CSSStyleSheet): boolean {
  for (const sheet of [...doc.styleSheets, ...doc.adoptedStyleSheets]) {
    if (sheet === ownSheet) continue
    if (hasActiveScrollbarPseudo(sheet, body, view)) return true
  }
  return false
}
function anyMatches(doc: Document, selectors: string[]): boolean {
  const root = doc.documentElement, body = doc.body
  for (const selector of selectors) {
    try { if (root?.matches(selector) || body?.matches(selector)) return true } catch { /* vendor/unsupported selector cannot match */ }
  }
  return false
}
function computeGutterKey(doc: Document, cached: SheetScan, includeBg: boolean): string | null {
  if (cached.hasUnparseable) return null
  const needVars = anyMatches(doc, cached.gutterVarSelectors) || (cached.hasSkinRule && anyMatches(doc, cached.displayVarSelectors)) || (includeBg && anyMatches(doc, cached.bgVarSelectors))
  const inline = inlineGutterKey(doc, cached.hasSkinRule, needVars, includeBg)
  const m1 = matches(doc, cached.gutterSelectors, false)
  const mDisp = cached.hasSkinRule ? matches(doc, cached.displaySelectors, false) : ''
  const mBg = includeBg ? matches(doc, cached.bgSelectors, false) : ''
  const m2 = (needVars || inline.hasVar) ? matches(doc, cached.varSelectors, false) : ''
  const rootDir = includeBg ? (doc.documentElement?.getAttribute?.('dir') ?? '') : ''
  let mMedia = ''
  if (cached.mediaQueries.length) {
    const view = doc.defaultView
    if (!view || typeof view.matchMedia !== 'function') return null
    for (let i = 0; i < cached.mediaQueries.length; i += 1) {
      try { mMedia += view.matchMedia(cached.mediaQueries[i]!).matches ? '1' : '0' } catch { mMedia += '0' }
    }
  }
  return `${m1}#${mDisp}#${mBg}#${m2}#${inline.key}#${rootDir}#${mMedia}`
}

const transparentBg = (bg: string | undefined): boolean =>
  !bg || bg === 'transparent' || /^(?:[^,]+,){3}\s*0(?:\.0+)?\s*\)$/.test(bg) || /\/\s*0(?:\.0+)?%?\s*\)$/.test(bg)
const clearGutterBgImage = (style: CSSStyleDeclaration): void => {
  if (style.backgroundImage) style.backgroundImage = ''
  if (style.backgroundPosition) style.backgroundPosition = ''
  if (style.backgroundSize) style.backgroundSize = ''
  if (style.backgroundRepeat) style.backgroundRepeat = ''
}
// An iframe's custom :root::-webkit-scrollbar gutter exposes the <iframe> element's own background
// instead of the document canvas. Keep the iframe's base color at the native canvas backdrop so
// translucent page backgrounds are never double-composited under the document, and paint the page's
// canvas background exclusively across the reserved gutter strip(s).
function syncFrameGutterBg(doc: Document, rootStyle: CSSStyleDeclaration | null, rootGutter: RootGutter, frame?: HTMLIFrameElement): void {
  if (!frame) return
  if (rootGutter === 'none' || !rootStyle) {
    if (frame.style.colorScheme) frame.style.colorScheme = ''
    clearGutterBgImage(frame.style)
    if (frame.style.backgroundColor !== 'white') frame.style.backgroundColor = 'white'
    return
  }
  const scheme = rootStyle.colorScheme ?? ''
  const darkOnly = /\bdark\b/.test(scheme) && !/\blight\b/.test(scheme)
  const targetScheme = darkOnly ? 'dark' : 'light'
  const base = darkOnly ? 'Canvas' : 'white'
  if (frame.style.colorScheme !== targetScheme) frame.style.colorScheme = targetScheme
  if (frame.style.backgroundColor !== base) frame.style.backgroundColor = base
  let bg = rootStyle.backgroundColor
  if (transparentBg(bg) && doc.body && doc.defaultView) bg = doc.defaultView.getComputedStyle(doc.body).backgroundColor
  if (transparentBg(bg)) {
    clearGutterBgImage(frame.style)
    return
  }
  const bothEdges = /\bboth-edges\b/.test(rootStyle.scrollbarGutter ?? '')
  let sidePx: number
  if (typeof rootGutter === 'number') sidePx = rootGutter
  else if (rootGutter === 'thin') sidePx = 10
  else if (rootGutter === 'classic') sidePx = 15
  else {
    const bar = doc.defaultView?.getComputedStyle(doc.documentElement, '::-webkit-scrollbar')
    const parsed = bar ? Number.parseFloat(bar.width) : Number.NaN
    sidePx = bar?.display === 'none' ? 0 : Number.isFinite(parsed) && parsed >= 0 ? parsed : 15
  }
  if (sidePx <= 0) { clearGutterBgImage(frame.style); return }
  const grad = `linear-gradient(${bg}, ${bg})`
  const size = `${sidePx}px 100%`
  const image = bothEdges ? `${grad}, ${grad}` : grad
  const position = bothEdges ? 'left top, right top' : rootStyle.direction === 'rtl' ? 'left top' : 'right top'
  const bgSize = bothEdges ? `${size}, ${size}` : size
  if (frame.style.backgroundImage !== image) frame.style.backgroundImage = image
  if (frame.style.backgroundPosition !== position) frame.style.backgroundPosition = position
  if (frame.style.backgroundSize !== bgSize) frame.style.backgroundSize = bgSize
  if (frame.style.backgroundRepeat !== 'no-repeat') frame.style.backgroundRepeat = 'no-repeat'
}

/** Gives a mirrored document's root the stable gutter it asks for; reads the root's computed style only when sheets or inline style can set scrollbar-gutter. Returns the document's
 * relational rules that can change it, or null when it has none. */
export function syncNativeScrollbarGutter(doc: Document, sheetsChanged = true, frame?: HTMLIFrameElement): RelationalGutter | null {
  const style = doc.head?.querySelector<HTMLStyleElement>('style[data-chariox-native-scrollbar]'), root = doc.documentElement
  if (!style?.sheet || !root) return null
  const cached = sheetsChanged || !sheetCache.has(doc) ? scanGutterSheets(doc, style.sheet) : sheetCache.get(doc)!
  const rootStyle = (root as HTMLElement).style
  const inlineGutter = Boolean(rootStyle?.getPropertyValue('scrollbar-gutter') || rootStyle?.getPropertyValue('all'))
  const inlineHide = Boolean(rootStyle?.getPropertyValue('scrollbar-width') || rootStyle?.getPropertyValue('all'))
  if (!cached.hasStableRule && !inlineGutter && !cached.hasHideRule && !inlineHide && style.textContent === nativeScrollbarStyle('none')) {
    hiddenScrollbars.delete(doc)
    syncFrameGutterBg(doc, null, 'none', frame)
    return cached.selectors.length ? RelationalGutter.from(doc, cached.selectors) : null
  }
  const includeBg = Boolean(frame && cached.appliedCss && cached.appliedCss !== nativeScrollbarStyle('none'))
  if (!sheetsChanged && cached.lastKey !== undefined && cached.lastKey !== null && cached.lastRoot === root && cached.lastBody === doc.body && cached.lastFrame === (frame ?? null) && style.textContent === cached.appliedCss) {
    const key = computeGutterKey(doc, cached, includeBg)
    if (key !== null && key === cached.lastKey) {
      return cached.selectors.length ? RelationalGutter.from(doc, cached.selectors) : null
    }
  }
  const view = doc.defaultView
  if (!view) return null
  const readHidden = cached.hasHideRule || inlineHide
  // Disable the mirror's override sheet while reading the page's own scrollbar-width, scrollbar-color and ::-webkit-scrollbar skin.
  const willDisable = readHidden || ((cached.hasStableRule || inlineGutter) && style.textContent !== nativeScrollbarStyle('skin'))
  if (willDisable) style.sheet.disabled = true
  let rootGutter: RootGutter = 'none'
  let hiddenX = false, hiddenY = false
  let rootComputed: CSSStyleDeclaration | null = null
  try {
    const computed = rootComputed = view.getComputedStyle(root)
    const stable = computed.scrollbarGutter.startsWith('stable')
    if (computed.scrollbarWidth === 'none') {
      hiddenX = true; hiddenY = true
    } else if (cached.hasSkinRule && computed.scrollbarWidth === 'auto' && computed.scrollbarColor === 'auto') {
      // Chromium selects an eligible body ::-webkit-scrollbar skin before the root's; choose the winning skin first.
      let effectiveSkin: CSSStyleDeclaration | null = null
      if (doc.body) {
        const bodyOwn = view.getComputedStyle(doc.body)
        if (bodyOwn.display !== 'contents' && bodyOwn.display !== 'none' && bodyOwn.scrollbarWidth === 'auto' && bodyOwn.scrollbarColor === 'auto') {
          const bodySkin = view.getComputedStyle(doc.body, '::-webkit-scrollbar')
          const bodyHasSkin = bodySkin.display === 'none' || bodySkin.width !== 'auto' || bodySkin.height !== 'auto'
            || (cached.hasUnparseable ? bodySkin.display !== 'inline' : hasActiveBodySkinRule(doc, doc.body, view, style.sheet))
          if (bodyHasSkin) effectiveSkin = bodySkin
        }
      }
      effectiveSkin ??= view.getComputedStyle(root, '::-webkit-scrollbar')
      hiddenX = effectiveSkin.display === 'none' || effectiveSkin.height === '0px'
      hiddenY = effectiveSkin.display === 'none' || effectiveSkin.width === '0px'
    }
    rootGutter = !stable || computed.scrollbarWidth === 'none' ? 'none' : computed.scrollbarWidth === 'thin' ? 'thin' : computed.scrollbarColor !== 'auto' ? 'classic' : bodySkinWidth(doc, style.sheet) ?? 'skin'
  } finally {
    if (willDisable) style.sheet.disabled = false
  }
  if (hiddenX || hiddenY) hiddenScrollbars.set(doc, { x: hiddenX, y: hiddenY })
  else hiddenScrollbars.delete(doc)
  const css = nativeScrollbarStyle(rootGutter)
  if (style.textContent !== css) style.textContent = css
  syncFrameGutterBg(doc, rootComputed, rootGutter, frame)
  cached.lastKey = computeGutterKey(doc, cached, Boolean(frame && rootGutter !== 'none'))
  cached.lastRoot = root
  cached.lastBody = doc.body
  cached.lastFrame = frame ?? null
  cached.appliedCss = css
  return cached.selectors.length ? RelationalGutter.from(doc, cached.selectors) : null
}

// c#768 review: `html:has(.compact){scrollbar-width:thin}` gives the root a thin bar when an element deep in the page takes a
// class; `:root:has(#menu:checked){--bar:#888}` changes the colour a scrollbar-color reads. Such a rule changes the gutter only
// when it starts or stops matching the root or the body, so after element changes the viewer asks matches() for each of them
// (no style recalc), and reads the gutter again only when an answer flipped. joinmarble.ai's own sheet has
// html:has(.hero-motion-section){scrollbar-color:...}: its scroll animations stay free of gutter reads. Rules that set a
// scrollbar property, display (the body's skin is ignored without a box), a custom property, a scrollbar skin, or a canvas
// gutter background input (background, background-color, color-scheme, direction) count; other :has() rules (`.card:has(img)`)
// do not. A selector matches() cannot answer makes every element change read the gutter again.
// A sheet the viewer cannot read (cssRules throws) gives no rules. A nested rule counts with the selector it applies with
// (`html:has(.compact){ & {scrollbar-width:thin} }`, or a declaration inside a nested @media).
export class RelationalGutter {
  private constructor(private readonly doc: Document, private readonly selectors: string[], private readonly matched: string | null) {}
  static of(doc: Document): RelationalGutter | null {
    const selectors: string[] = []
    const styleSheets = doc.styleSheets
    for (let i = 0; i < styleSheets.length; i += 1) collect(styleSheets[i]!, selectors)
    const adopted = doc.adoptedStyleSheets
    for (let i = 0; i < adopted.length; i += 1) collect(adopted[i]!, selectors)
    return selectors.length ? new RelationalGutter(doc, selectors, matches(doc, selectors)) : null
  }
  static from(doc: Document, selectors: string[]): RelationalGutter {
    return new RelationalGutter(doc, selectors, matches(doc, selectors))
  }
  /** Whether a rule now matches the root or the body differently than at the last gutter read. */
  changed(): boolean { const now = matches(this.doc, this.selectors); return now === null || now !== this.matched }
}
function matches(doc: Document, selectors: string[], failOnSyntax = true): string | null {
  const root = doc.documentElement, body = doc.body
  let out = ''
  for (const selector of selectors) {
    try { out += `${root?.matches(selector) ? 1 : 0}${body?.matches(selector) ? 1 : 0}` } catch { if (failOnSyntax) return null; out += '00' }
  }
  return out
}
type CollectState = { hasStableRule: boolean; hasHideRule: boolean; hasSkinRule: boolean; hasUnparseable: boolean; gutterSelectors: string[]; gutterVarSelectors: string[]; displaySelectors: string[]; displayVarSelectors: string[]; bgSelectors: string[]; bgVarSelectors: string[]; varSelectors: string[]; mediaQueries: Set<string> }
function collect(sheet: CSSStyleSheet | CSSRule, into: string[], parent: string | null = null, state?: CollectState, activeMedia: readonly string[] = []): void {
  let rules: CSSRuleList | undefined
  try { rules = 'cssRules' in sheet ? sheet.cssRules : undefined } catch { if (state) { state.hasStableRule = true; state.hasHideRule = true; state.hasSkinRule = true; state.hasUnparseable = true } return }
  if (!rules) return
  for (let r = 0; r < rules.length; r += 1) {
    const rule = rules[r]!
    // A style rule's selector, resolved against the rule it is nested in; nested declarations (no selector) apply with their parent's.
    const own = 'selectorText' in rule ? (rule as CSSStyleRule).selectorText : null
    const selector = own === null ? parent : parent === null ? own : nested(own, parent)
    if (state && 'style' in rule && rule.style && typeof (rule as CSSStyleRule).style.getPropertyValue === 'function') {
      const style = (rule as CSSStyleRule).style
      const sg = style.getPropertyValue('scrollbar-gutter'), sw = style.getPropertyValue('scrollbar-width'), all = style.getPropertyValue('all')
      if (sg || all) state.hasStableRule = true
      const skin = Boolean(selector && selector.includes('-webkit-scrollbar'))
      if (skin) state.hasSkinRule = true
      // Only `scrollbar-width: none` (or a value a custom property decides) hides the bar; thin and auto keep it.
      if (skin || sw.trim() === 'none' || sw.includes('var(') || all) state.hasHideRule = true
      let directGutter = skin || Boolean(sg || all)
      let gutterUsesVar = sg.includes('var(') || all.includes('var(')
      let setsDisplay = false
      let displayUsesVar = false
      let setsBg = Boolean(all)
      let bgUsesVar = all.includes('var(')
      let setsVar = false
      for (let i = 0; i < style.length; i++) {
        const name = stylePropertyName(style, i)
        if (!name) continue
        if (name.startsWith('scrollbar-') || name === 'all') {
          directGutter = true
          if (!gutterUsesVar && style.getPropertyValue(name).includes('var(')) gutterUsesVar = true
        } else if (name === 'display') {
          setsDisplay = true
          if (!displayUsesVar && style.getPropertyValue(name).includes('var(')) displayUsesVar = true
        } else if (name === 'background' || name === 'background-color' || name === 'color-scheme' || name === 'direction') {
          setsBg = true
          if (!bgUsesVar && style.getPropertyValue(name).includes('var(')) bgUsesVar = true
        } else if (skin && !gutterUsesVar && style.getPropertyValue(name).includes('var(')) {
          gutterUsesVar = true
        } else if (name.startsWith('--')) {
          setsVar = true
        }
      }
      if (directGutter) {
        if (selector) {
          const sub = subject(selector)
          state.gutterSelectors.push(sub)
          if (gutterUsesVar) state.gutterVarSelectors.push(sub)
        } else state.hasUnparseable = true
      }
      if (setsDisplay && selector) {
        const sub = subject(selector)
        state.displaySelectors.push(sub)
        if (displayUsesVar) state.displayVarSelectors.push(sub)
      }
      if (setsBg && selector) {
        const sub = subject(selector)
        state.bgSelectors.push(sub)
        if (bgUsesVar) state.bgVarSelectors.push(sub)
      }
      if (setsVar && selector) state.varSelectors.push(subject(selector))
      if (activeMedia.length && (directGutter || setsDisplay || setsBg || setsVar)) {
        for (let m = 0; m < activeMedia.length; m += 1) state.mediaQueries.add(activeMedia[m]!)
      }
    }
    // Rules that depend on state no element op carries: a descendant (:has()) or focus (:focus, :focus-within, :focus-visible).
    if ('style' in rule && rule.style && typeof (rule as CSSStyleRule).style.getPropertyValue === 'function' && selector && (selector.includes(':has(') || /:focus(?:-within|-visible)?(?![\w-])/.test(selector)) && gutterRule(selector, (rule as CSSStyleRule).style)) into.push(subject(selector))
    const ruleMedia = 'media' in rule ? ((rule as CSSMediaRule | CSSImportRule).media?.mediaText?.trim() ?? '') : ''
    const nextMedia = ruleMedia && ruleMedia.toLowerCase() !== 'all' ? [...activeMedia, ruleMedia] : activeMedia
    const imported = 'styleSheet' in rule ? (rule as CSSImportRule).styleSheet : null
    if (imported) collect(imported, into, null, state, nextMedia); else collect(rule, into, selector, state, nextMedia)
  }
}
// Chrome writes a nested selector with its `&` (`.x` inside `html` reads `& .x`); one without it is a descendant of its parent.
function nested(selector: string, parent: string): string {
  const is = `:is(${parent})`
  const items = splitList(selector)
  let out = ''
  for (let i = 0; i < items.length; i += 1) {
    const item = items[i]!
    const { out: substituted, replaced } = item.includes('&') ? replaceAmpersand(item, is) : { out: item, replaced: false }
    const part = replaced ? substituted : `${is} ${item}`
    out = i === 0 ? part : `${out}, ${part}`
  }
  return out
}
// A selector list's items: its commas outside strings, escapes, brackets and parentheses.
function splitList(selector: string): string[] {
  const out: string[] = []; let depth = 0, quote = '', start = 0
  for (let i = 0; i < selector.length; i++) {
    const c = selector[i]!
    if (quote) { if (c === '\\') i++; else if (c === quote) quote = ''; continue }
    if (c === '\\') { i++; continue }
    if (c === '"' || c === "'") quote = c; else if (c === '(' || c === '[') depth++; else if (c === ')' || c === ']') depth = Math.max(0, depth - 1)
    else if (c === ',' && depth === 0) { out.push(selector.slice(start, i).trim()); start = i + 1 }
  }
  out.push(selector.slice(start).trim())
  return out
}
function replaceAmpersand(selector: string, replacement: string): { out: string; replaced: boolean } {
  let out = '', quote = '', bracket = 0, replaced = false
  for (let i = 0; i < selector.length; i++) {
    const c = selector[i]!
    if (quote) { out += c; if (c === '\\') out += selector[++i] ?? ''; else if (c === quote) quote = ''; continue }
    if (c === '\\') { out += c + (selector[++i] ?? ''); continue }
    if (c === '"' || c === "'") quote = c; else if (c === '[') bracket++; else if (c === ']') bracket = Math.max(0, bracket - 1)
    if (c === '&' && bracket === 0) { out += replacement; replaced = true } else out += c
  }
  return { out, replaced }
}
// A skin rule's element is what matches() can answer: `body:has(.x)::-webkit-scrollbar:vertical` -> `body:has(.x)`,
// universal `::-webkit-scrollbar` -> `*`, and combinator-preceded `.dark > ::-webkit-scrollbar` -> `.dark > *`.
const SCROLLBAR_PSEUDO_TAIL = /::-webkit-scrollbar[\w-]*(?::[a-zA-Z-]+(?:\([^)]*\))?)*\s*$/
const subject = (selector: string): string => {
  if (!selector.includes('::-webkit-scrollbar')) return selector
  return splitList(selector).map(item => {
    if (!SCROLLBAR_PSEUDO_TAIL.test(item)) return item
    const stripped = item.replace(SCROLLBAR_PSEUDO_TAIL, '')
    const trimmed = stripped.trimEnd()
    if (!trimmed || /[>+~]$/.test(trimmed) || stripped.length > trimmed.length) return `${trimmed}${trimmed ? ' ' : ''}*`
    return trimmed
  }).join(', ')
}
function gutterRule(selector: string, style: CSSStyleDeclaration): boolean {
  if (selector.includes('-webkit-scrollbar')) return true
  // The `all` shorthand resets scrollbar-width, scrollbar-color and display too.
  if (style.getPropertyValue('all')) return true
  for (let i = 0; i < style.length; i++) {
    const name = stylePropertyName(style, i)
    if (name.startsWith('scrollbar-') || name.startsWith('--') || name === 'display' || name === 'all' || (INLINE_BG_PROPS as readonly string[]).includes(name)) return true
  }
  return false
}

// The width of the body's own ::-webkit-scrollbar skin when Chrome would take the viewport's bar from it, else null. The body's
// scrollbar-width and scrollbar-color are read as the page has them, without the mirror's own `none`. A body with no box
// (display contents or none, c#698) gives the viewport nothing: Chrome takes the bar from the root.
function bodySkinWidth(doc: Document, mirrorSheet: CSSStyleSheet): number | null {
  const body = doc.body, view = doc.defaultView
  if (!body || !view) return null
  const skin = view.getComputedStyle(body, '::-webkit-scrollbar'), width = skin.display === 'none' ? 0 : /^[\d.]+px$/.test(skin.width) ? parseFloat(skin.width) : null
  if (width === null) return null
  const disabled = mirrorSheet.disabled
  mirrorSheet.disabled = true
  const own = view.getComputedStyle(body), honoured = own.display !== 'contents' && own.display !== 'none' && own.scrollbarWidth === 'auto' && own.scrollbarColor === 'auto'
  mirrorSheet.disabled = disabled
  return honoured ? width : null
}
