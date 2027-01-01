// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { applyScrollbarRoom, nativeScrollbarStyle, NO_GUTTER, type Mirror2Gutter } from './browser-mirror2-scrollbar.js'
import { forwardsDrag, pageDragPoint, pointerFocusTarget, type MirrorPageDrag } from './browser-mirror2-drag.js'
import { needsCoveringCaret, resolveCaretPoint } from './browser-mirror2-caret.js'
import { mirror2AbsentFont, Mirror2FontStyle, patchMirror2FontSheet, mirror2RenderedFontReady, mirror2DocumentFontsReady, mirror2FontsHold, mirror2FontsWithin, mirror2HandoverOverdue } from './browser-mirror2-fonts.js'
import { Mirror2SheetCache } from './browser-mirror2-sheets.js'
import { Mirror2FontCache } from './browser-mirror2-font-cache.js'
import { Mirror2Retention } from './browser-mirror2-retention.js'
import { rememberMirror2Range, restoreMirror2Range, selectionOverlaps } from './browser-mirror2-selection.js'
// DOM mirror v2 renderer (local protocol 517). The page's own
// sanitized stylesheets and attributes are rebuilt in a script-free sandbox;
// deltas apply in place. No origin I/O: resources arrive as kernel bytes.
import { validateMirror2Packet, decodeMirror2Packet, resolveMirror2Sheets, mirror2SandboxCsp, validMirror2Sprite } from './browser-mirror2-security.js'
import { Mirror2RegionSlots } from './browser-mirror2-region-slots.js'
import { mirror2AnimationClock, syncMirror2Animations } from './browser-mirror2-animations.js'
import { newestCursor } from '../kernel-browser/page-cursor.js'
import { browserHistoryEvent, historyShortcut } from '../kernel-browser/history-shortcut.js'
import { mirrorChordKey, mirrorPageShortcut } from '../kernel-browser/page-shortcuts.js'
import { browserTabShortcut, browserTabShortcutEvent } from '../kernel-browser/tab-strip-keys.js'
import { supportsPointerCursor } from '../kernel-browser/mirror-policy.js'
import { focusBeyond, isPaneKey, leavePageByPaneKey, pageKeyExit } from '../kernel-browser/page-key-exit.js'
import { getCurrentMirrorKeyboardTarget, isPhoneFieldDictating, isPhoneKeyboardActive, notifyBrowserHardwareKey, notifyBrowserKeyboardContextChange, notifyBrowserKeyboardFocus, notifyBrowserKeyboardTap, type BrowserDictationKey, type BrowserKeyboardTarget } from '../kernel-browser/phone-keyboard-sink.js'
import { hideViewerControls, isRegionOverlay, keepRegionSurfaceLayout, raisePatches, releasePatch, syncFullscreenPatches } from './browser-mirror2-region-surface.js'
import { isTileInk, paddingOrigin, paintTileInk, tileOutsideBox } from './browser-mirror2-tile-ink.js'
import type { Mirror2RegionSend, Mirror2RegionSlot } from './browser-mirror2-regions.js'
import { isIndependentBodyScroller, Mirror2Wheel } from './browser-mirror2-wheel.js'
import { WheelScrollAccumulator } from '../screenshot/wheel-scroll.js'
import { Mirror2Navigation, documentModeOf, pressesMirrorLink, writeDocumentMode, type Mirror2HistorySave } from './browser-mirror2-navigation.js'
import { anchorShift, scrollAnchors, type ScrollAnchor } from './scroll-anchor.js'
import { kioskWindow } from '../terminal-os/kiosk-links.js'
import { browserPrefetchMinimumProtocol } from '@chariox/kernel-transport/multidomain-protocol'
import { browserChildSpliceProtocolVersion, browserLayoutDeltaProtocolVersion, webFeatureMinimumProtocolVersion } from '@chariox/kernel-transport/web-feature-protocol'
import { notePageFrame, notePageSite, pageOfFrame, samePageUrl, staysOnSite } from './mirror-input-page.js'
import { Mirror2InputStale, aimOf, reaim, staleMirrorInput, type Aim } from './browser-mirror2-reaim.js'
import type { HeldAction, NodeLocator, PagePoint, Pin } from './mirror-typing-hold.js'
import { findNode, locateNode } from './mirror-locator.js'
import { resolveMirror2ChildLists } from './browser-mirror2-child-lists.js'
import type { Mirror2Action, Mirror2ContextMenuInfo, Mirror2ContextMenuRequest, Mirror2Form, Mirror2Op, Mirror2Packet, Mirror2Record, Mirror2Resource, Mirror2State, Mirror2Tile, Mirror2WirePacket } from './browser-mirror2-types.js'
export * from './browser-mirror2-types.js'
export { mirror2SandboxCsp, validateMirror2Packet, decodeMirror2Packet } from './browser-mirror2-security.js'
/** protocol 550 versions the v2 wire (preview, fonts, sheets, flush, completion). */
export const browserMirror2MinimumProtocolVersion = 550
const HTML_NS = 'http://www.w3.org/1999/xhtml'
const NS = { svg: 'http://www.w3.org/2000/svg', math: 'http://www.w3.org/1998/Math/MathML' } as const
const percentDecodeUtf8 = (input: string): string => {
  if (!input.includes('%')) return input
  const bytes: number[] = []
  const encoder = new TextEncoder()
  let chunkStart = 0
  for (let i = 0; i < input.length; i++) {
    if (input[i] === '%' && i + 2 < input.length && /^[0-9a-fA-F]{2}$/.test(input.slice(i + 1, i + 3))) {
      if (i > chunkStart) for (const b of encoder.encode(input.slice(chunkStart, i))) bytes.push(b)
      bytes.push(parseInt(input.slice(i + 1, i + 3), 16))
      i += 2
      chunkStart = i + 1
    }
  }
  if (chunkStart < input.length) for (const b of encoder.encode(input.slice(chunkStart))) bytes.push(b)
  return new TextDecoder('utf-8', { ignoreBOM: true }).decode(new Uint8Array(bytes))
}
const findTargetElement = (doc: Document, name: string): Element | null =>
  doc.getElementById(name)
  ?? Array.from(doc.getElementsByName(name)).find(e => e.namespaceURI === HTML_NS && e.localName === 'a')
  ?? null
const resourcePattern = /url\("mr:(r[0-9]{1,9})"\)/g
const styledResourcePattern = /url\("mr:(r[0-9]{1,9})"\)(\s*(?:format\(\s*(?:"[^"]*"|'[^']*'|[^)]*)\s*\)\s*)?(?:tech\(\s*(?:"[^"]*"|'[^']*'|[^)]*)\s*\))?)?/g
// The mirror document runs no scripts, so `(scripting: none)` matches in it while the kernel page runs scripts: a
// page's no-JS variants (Tailwind `js-disabled:`) would show and its scripted ones hide. The viewer evaluates each
// scripting test as the kernel page does: none -> enabled (false here), enabled or bare -> none (true here).
const scriptingFeature = /\(\s*scripting\s*(?::\s*(none|enabled)\s*)?\)/gi
export function kernelScriptingMedia(media: string): string {
  return media.replace(scriptingFeature, (_match, value?: string) => value?.toLowerCase() === 'none' ? '(scripting: enabled)' : '(scripting: none)')
}
// CSS text from the kernel is CSSOM-serialized: a condition sits in an `@media ... {` prelude (imports and adopted media lists
// arrive wrapped as one); selectors and declarations are left alone.
// Quoted strings (content, attribute selector values) and comments are matched first and kept as they are, so @media-like
// text inside them is the page's text.
const mediaPreludes = /"(?:[^"\\]|\\[\s\S])*"|'(?:[^'\\]|\\[\s\S])*'|\/\*[\s\S]*?\*\/|@media\b[^{};"']*\{/g
export function kernelScriptingCss(css: string): string {
  return css.includes('scripting') ? css.replace(mediaPreludes, token => token.startsWith('@') && token.includes('scripting') ? kernelScriptingMedia(token) : token) : css
}
const attrValue = (element: Element, name: string, value: string): string => name === 'popover' ? 'manual' : name === 'media' && element.localName === 'style' ? kernelScriptingMedia(value) : value
// One packet answers one credit and the kernel waits for credits, so a page that changes every frame is limited to
// window / round trip packets a second: 4 credits over a 74 ms round trip were 54 a second (the drill's DOM mirror
// animated at 49 against Selkies' 60). Eight cover 60 a second up to 130 ms. The window shrinks to the old four
// while packets are big (a typical packet above CREDIT_BYTES / 8), so an input echo never queues behind many of them.
const CREDIT_WINDOW = 8 // credits in flight at most (attachBrowserMirror2)
const FOCUS_HOLD_MS = 200 // bounded reconcile window when a click/focus handler keeps kernel focus at hold.previous
// The same window once the kernel named the viewer's field as focused in its reply: only packets drained before that are late.
const CONFIRMED_FOCUS_HOLD_MS = 2000
const CREDIT_FLOOR = 4 // ...and at least, once packets are big
const CREDIT_BYTES = 96 * 1024 // wire bytes one window of typical packets may hold
const BULK_ACK_BYTES = 24 * 1024 // conservative threshold below the kernel's 32 KB bulk gate
const IMAGE_HOLD_MS = 3000 // resource-quiet time after which a missing visible image stops holding the handover
const FONT_HOLD_MS = 6000 // the same for fonts: a face that never materializes must not keep the native preview forever (MIRROR-ROBUST-ADOPT)
const FIRST_FONTS_MS = 1000 // with no picture of the page on screen, its text waits at most this long for the page's own fonts
const FONT_CHECK_MS = 3000 // one readiness check never waits longer than this on a face that is loading
function mirror2ElementInViewport(frame: HTMLIFrameElement, doc: Document, element: Element, allowUnsizedImg: boolean): boolean {
  if (typeof element.getBoundingClientRect !== 'function') return true
  if (element.isConnected === false) return false
  if (typeof element.checkVisibility === 'function' && !element.checkVisibility({ contentVisibilityAuto: true })) return false
  const box = element.getBoundingClientRect()
  const sized = box.width > 0 && box.height > 0
  // The pending image of an unsized <img> has no size yet: its bytes will give it one, so a rendered one holds too.
  const unsized = allowUnsizedImg && !sized && element.localName === 'img'
    && (typeof element.getClientRects !== 'function' || element.getClientRects().length > 0)
  if (!sized && !unsized) return false
  let left = box.left, top = box.top, right = box.right, bottom = box.bottom
  let current: Element | null = element, depth = 0
  while (current && depth++ < 16) {
    if (current !== element) {
      if (current.isConnected === false) return false
      if (typeof current.checkVisibility === 'function' && !current.checkVisibility({ contentVisibilityAuto: true })) return false
    }
    const owner: Document | null = current.ownerDocument
    const nestedFrame: Element | null = owner && owner !== doc ? owner.defaultView?.frameElement ?? null : null
    if (owner && owner !== doc && owner.nodeType === 9 && !nestedFrame) return false
    const viewWidth = nestedFrame ? (owner!.defaultView?.innerWidth || owner!.documentElement?.clientWidth || nestedFrame.clientWidth) : frame.clientWidth
    const viewHeight = nestedFrame ? (owner!.defaultView?.innerHeight || owner!.documentElement?.clientHeight || nestedFrame.clientHeight) : frame.clientHeight
    if (unsized) {
      if (right < 0 || bottom < 0 || left >= viewWidth || top >= viewHeight) return false
    } else {
      left = Math.max(left, 0); top = Math.max(top, 0)
      right = Math.min(right, viewWidth); bottom = Math.min(bottom, viewHeight)
      if (right <= left || bottom <= top) return false
    }
    if (!nestedFrame) return true
    if (typeof nestedFrame.getBoundingClientRect !== 'function') return true
    const fbox = nestedFrame.getBoundingClientRect()
    if (fbox.width <= 0 || fbox.height <= 0) return false
    const fstyle = nestedFrame.ownerDocument?.defaultView?.getComputedStyle(nestedFrame)
    const padL = parseFloat(fstyle?.paddingLeft ?? '0') || 0, padT = parseFloat(fstyle?.paddingTop ?? '0') || 0
    const padR = parseFloat(fstyle?.paddingRight ?? '0') || 0, padB = parseFloat(fstyle?.paddingBottom ?? '0') || 0
    const ow = (nestedFrame as HTMLElement).offsetWidth, oh = (nestedFrame as HTMLElement).offsetHeight
    const sx = ow > 0 ? fbox.width / ow : 1, sy = oh > 0 ? fbox.height / oh : 1
    const ox = fbox.left + (nestedFrame.clientLeft + padL) * sx
    const oy = fbox.top + (nestedFrame.clientTop + padT) * sy
    const cw = Math.max(0, nestedFrame.clientWidth - padL - padR) * sx
    const ch = Math.max(0, nestedFrame.clientHeight - padT - padB) * sy
    if (cw <= 0 || ch <= 0) return false
    left = ox + left * sx; right = ox + right * sx
    top = oy + top * sy; bottom = oy + bottom * sy
    if (unsized) {
      if (right < ox || bottom < oy || left >= ox + cw || top >= oy + ch) return false
    } else {
      left = Math.max(left, ox); top = Math.max(top, oy)
      right = Math.min(right, ox + cw); bottom = Math.min(bottom, oy + ch)
      if (right <= left || bottom <= top) return false
    }
    current = nestedFrame
  }
  return false
}
const TEXT_LIMIT = 16384 // UTF-8 bytes per text action, matching the Rust boundary
const DELETIONS: Record<string, string[]> = {
  deleteContentBackward: ['Backspace'], deleteContentForward: ['Delete'], deleteWordBackward: ['Ctrl+Backspace'], deleteWordForward: ['Ctrl+Delete'],
  deleteSoftLineBackward: ['Shift+Home', 'Backspace'], deleteHardLineBackward: ['Shift+Home', 'Backspace'], deleteSoftLineForward: ['Shift+End', 'Delete'], deleteHardLineForward: ['Shift+End', 'Delete'],
}
const SPECIAL_KEYS = ['Tab', 'Enter', 'Escape', 'Backspace', 'Delete', 'ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End']
const GRAPHEME_SEGMENTER = typeof Intl !== 'undefined' && typeof Intl.Segmenter === 'function'
  ? new Intl.Segmenter(undefined, { granularity: 'grapheme' })
  : null
const SCROLL_ANCHORING = typeof CSS !== 'undefined' && CSS.supports?.('overflow-anchor', 'auto') === true
const SHIFTED_KEYS = ['Enter', 'Tab', 'ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End']
const SCROLL_KEYS = new Set(['Home', 'End', 'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', ' '])
// Syncing kernel scroll positions must bypass page CSS `scroll-behavior: smooth` so the viewer
// does not start a smooth animation whose next-frame scroll event echoes back as user scroll.
function scrollInstantly(target: Window | Element, left: number, top: number): void {
  if (typeof target.scrollTo === 'function') target.scrollTo({ left, top, behavior: 'instant' as ScrollBehavior })
  else if ('scrollLeft' in target) { target.scrollLeft = left; target.scrollTop = top }
}
const EDITABLE_NAV_KEYS = new Set(['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End', 'PageUp', 'PageDown'])
const isEditableElement = (el: Element | null): boolean => {
  if (!el || ['input', 'textarea'].includes(el.localName)) return false
  const html = el as HTMLElement
  if (typeof html.isContentEditable === 'boolean') return html.isContentEditable
  const host = el.closest('[contenteditable]')
  return !!host && host.getAttribute('contenteditable') !== 'false'
}
const NON_TEXT_INPUT = new Set(['button', 'checkbox', 'color', 'file', 'hidden', 'image', 'radio', 'range', 'reset', 'submit'])
const isTextEditableTarget = (el: Element): boolean =>
  el.localName === 'textarea'
  || (el.localName === 'input' && !NON_TEXT_INPUT.has(((el as HTMLInputElement).type || 'text').toLowerCase()))
  || isEditableElement(el)
// A plain physical key as the kernel's native key; shift keeps its meaning where it has one: a line break where Enter sends, back-tab, extending a range.
type FocusBoundary = { refusedThrough: number; error?: unknown }
// Steps that can move the page's focus: their reply names where it is now.
const FOCUS_STEPS: readonly string[] = ['click', 'focus', 'selection']
const unaddressed = (action: Mirror2Input): boolean => action.kind === 'key' || action.kind === 'text' && !action.node_id
const keyAction = (key: string, shiftKey: boolean): Mirror2Action | null =>
  key === ' ' && shiftKey ? { kind: 'key', key: 'Shift+Space' } : /^[^\p{C}]$/u.test(key) ? { kind: 'key', key } : SPECIAL_KEYS.includes(key) ? { kind: 'key', key: shiftKey && SHIFTED_KEYS.includes(key) ? `Shift+${key}` : key } : null
// The keys the kernel takes with a Shift; with every other one Shift changes nothing.
const shiftedKey = (key: string): Mirror2Action => ({ kind: 'key', key: [...SHIFTED_KEYS, 'Space', 'PageUp', 'PageDown'].includes(key) ? `Shift+${key}` : key })
const touchFirst = (): boolean => globalThis.matchMedia?.('(pointer: coarse)').matches === true
// Cloud undo/redo go to the kernel's editor as its own (Linux Chromium) chords, Control=2 and Shift=8,
// as named mirror keys from protocol 530 (before: the document-bound display_input key with 517 modifiers).
type Chord = { kind: 'key'; key: string; modifiers: number }
type Mirror2Input = Mirror2Action | Chord | MirrorPageDrag
// The most one forwarded wheel step may move per axis (the kernel's input refuses larger steps).
const WHEEL_STEP_MAX = 10000
// B3: the pointer's own actions (a hover move, a leave): the newest replaces a queued one, and nothing waits for them.
// Row 2564: the viewer's scroll counts as at rest this long after its last step; below the kernel's own settling (80 ms).
const HOVER_SCROLL_REST_MS = 60
const pointerOnly = (action: Mirror2Input): boolean => action.kind === 'move' || action.kind === 'leave'
const HISTORY: Record<string, Chord> = { historyUndo: { kind: 'key', key: 'z', modifiers: 2 }, historyRedo: { kind: 'key', key: 'z', modifiers: 10 } }
// A key kept with its modifiers for the video, as this copy sends it. Null: the copy has no such combination.
const keptChord = ({ key, modifiers }: Chord): Mirror2Action | Chord | null => {
  if (!modifiers) return { kind: 'key', key }
  if (modifiers === 8) return shiftedKey(key)
  const shift = (modifiers & 8) > 0
  if (modifiers & 1) return null
  if (/^z$/i.test(key)) return HISTORY[shift ? 'historyRedo' : 'historyUndo']!
  if (shift) return null
  if (key === 'Backspace' || key === 'Delete') return { kind: 'key', key: `Ctrl+${key}` }
  return /^y$/i.test(key) ? HISTORY.historyRedo! : /^k$/i.test(key) ? { kind: 'key', key: 'k', modifiers: 2 } : key === 'Enter' ? { kind: 'key', key, modifiers: 2 } : null
}
// One letter is a key press, as when it is typed on the page: a page without a field of its own hears it too.
// A key kept with its Shift for the video goes by the name it has here.
const keptTyping = (action: Mirror2Action | Chord): Mirror2Action | Chord | null =>
  action.kind === 'text' ? keyAction(action.text, false) ?? action : 'modifiers' in action ? keptChord(action) : action
// Controls whose state the viewer's own UI commits (its popup or picker); protocol 492 `set` carries the result.
const PICKED = new Set('date time datetime-local month week color range'.split(' '))
const LIVE_PICKED = new Set(['range', 'color'])
const SEGMENTED_PICKED = new Set('date time datetime-local month week'.split(' '))
const picked = (el: Element): boolean => el.localName === 'select' || el.closest('select') !== null || el.localName === 'input' && PICKED.has(((el as HTMLInputElement).type || '').toLowerCase())
const livePicked = (el: Element): boolean => el.localName === 'input' && LIVE_PICKED.has((el as HTMLInputElement).type)
const segmentedPicked = (el: Element): boolean => el.localName === 'input' && SEGMENTED_PICKED.has(((el as HTMLInputElement).type || '').toLowerCase())
const isTextRangeField = (el: Element | null): el is HTMLInputElement => {
  if (!el || !['input', 'textarea'].includes(el.localName)) return false
  const field = el as HTMLInputElement
  return field.selectionStart !== null && field.selectionEnd !== null
}
const isInputRangeChord = (e: KeyboardEvent): boolean => {
  const { key, ctrlKey, metaKey, altKey } = e
  if (ctrlKey || metaKey || altKey) {
    if ((ctrlKey || metaKey) && !altKey && /^a$/i.test(key)) return true
    if (['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End', 'PageUp', 'PageDown'].includes(key)) return true
    if (ctrlKey && !metaKey && !altKey && /^[abefnp]$/i.test(key)) return true
    return false
  }
  return false
}
type AdoptedSheetSlot = { raw: string; rendered: string; sheet: CSSStyleSheet }
type Styled = { kind: 'css' | 'attr'; raw: string; node: Element; keys: string[]; fontStyle?: Mirror2FontStyle } | { kind: 'adopted'; raw: string[]; node: Document | ShadowRoot; keys: string[]; adopted?: AdoptedSheetSlot[] }
// The kernel's still for a canvas proven clear (kernel-browser-mirror2.mjs CLEAR_STILL: a 1x1 transparent PNG).
const CLEAR_STILL = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAC0lEQVR4nGNgAAIAAAUAAXpeqz8AAAAASUVORK5CYII='
const PENDING_IMAGE_START = 'data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22 '
const PENDING_IMAGE = `${PENDING_IMAGE_START}width=%220%22 height=%220%22/%3E`
const INTRINSIC_IMAGE_SIZE = /^(\d+(?:\.\d+)?)([x:])(\d+(?:\.\d+)?)$/
/** A well-formed `chariox-intrinsic` ("240x160" definite CSS px, or "150:150" aspect-ratio-only), or null. */
function intrinsicSize(intrinsic?: string): [number, number, boolean] | null {
  const match = intrinsic ? INTRINSIC_IMAGE_SIZE.exec(intrinsic) : null
  if (!match) return null
  const width = Number(match[1]), height = Number(match[3])
  return width >= 0.001 && height >= 0.001 && width <= 65536 && height <= 65536 ? [width, height, match[2] === ':'] : null
}
function pendingImageUrl(intrinsic?: string): string {
  const size = intrinsicSize(intrinsic)
  if (!size) return PENDING_IMAGE
  return size[2]
    ? `${PENDING_IMAGE_START}viewBox=%220 0 ${size[0]} ${size[1]}%22/%3E`
    : `${PENDING_IMAGE_START}width=%22${size[0]}%22 height=%22${size[1]}%22 viewBox=%220 0 ${size[0]} ${size[1]}%22/%3E`
}
/** The shown picture lays out like the pending one, to the pixel its own size was rounded to (a low-quality preview is tiny). */
function sameShape(image: HTMLImageElement, intrinsic?: string): boolean {
  const size = intrinsicSize(intrinsic), { naturalWidth, naturalHeight } = image
  if (!size) return true
  return Math.abs(naturalWidth - naturalHeight * size[0] / size[1]) <= 1 || Math.abs(naturalHeight - naturalWidth * size[1] / size[0]) <= 1
}

/** What a reply put on the wire: its deflated body and the base64 of the resources and tiles beside it. */
function wireBytes(packet: Mirror2WirePacket): number {
  let bytes = packet.packet?.byteLength ?? packet.packet_base64?.length ?? 0
  for (const media of [...packet.resources ?? [], ...packet.tiles ?? []]) bytes += media.data_base64.length
  return bytes
}
const nativeFromBase64 = (Uint8Array as Uint8ArrayConstructor & { fromBase64?: (input: string) => Uint8Array<ArrayBuffer> }).fromBase64
function bytesOf(data: string): Uint8Array<ArrayBuffer> {
  if (typeof nativeFromBase64 === 'function') return nativeFromBase64.call(Uint8Array, data)
  const raw = atob(data), out = new Uint8Array(raw.length)
  for (let i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i)
  return out
}
async function digest(bytes: Uint8Array): Promise<string> {
  return Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes as Uint8Array<ArrayBuffer>)), b => b.toString(16).padStart(2, '0')).join('')
}

export type Mirror2Timing = { stage: string; duration_ms: number; ended_ms: number }

const ANCHOR_SPACE = ['margin-top', 'margin-right', 'margin-bottom', 'margin-left', 'padding-top', 'padding-right', 'padding-bottom', 'padding-left']
const ANCHOR_PLACE = [...ANCHOR_SPACE, 'top', 'right', 'bottom', 'left', 'width', 'height', 'min-width', 'min-height', 'max-width', 'max-height', 'transform', 'translate', 'rotate', 'scale']

export class BrowserMirror2Renderer {
  private navigation: Mirror2Navigation
  get frame(): HTMLIFrameElement { return this.navigation.frame }
  get painted(): boolean { return this.navigation.painted }
  // Input is dropped while the interactive page is hidden, applying a packet or not yet painted.
  get acceptsInput(): boolean { return this.interactive && !this.applying && !this.disposed && !!this.documentId && this.navigation.painted }
  readonly timings: Mirror2Timing[] = []
  onTiming: ((sample: Mirror2Timing) => void) | undefined
  private doc: Document | null = null
  private navigationAt = performance.now()
  private paintFrame: HTMLIFrameElement | undefined
  private interactive = true
  private disposed = false
  private applying = false
  private dom = new Map<string, Node>()
  private records = new Map<string, Mirror2Record>()
  pressesLink(id: string): boolean { return pressesMirrorLink(this.records, id, this.dom.get(id)) }
  private ids = new WeakMap<Node, string>()
  private resources = new Map<string, string>()
  private sprites = new Map<string, string>() // protocol 501: validated sprite files as blob URLs ('' when refused)
  private slices = new Map<string, Mirror2Resource>() // resources still arriving in slices
  private styled = new Map<string, Styled>()
  // Protocol 629: deferred elements pinned to their native box until the snapshot completes.
  private kept = new Map<string, Element>()
  // Protocol 629: the subscription negotiated `visited_links` (an empty link href is drawn :visited).
  visitedLinks = false
  private tileUrls = new Map<string, string>()
  /** Row 488: the newest swap per tile; a swap's timer drops the retained layer only while its swap is still the newest. */
  private tileTurns = new Map<string, number>()
  /** Row 488 (c#842 review P2): swap tokens are unique for the renderer's lifetime, so a swap timer that outlives a forget or a
   * reset never matches the swap of a replacement tile that reuses the id. */
  private tileSwaps = 0
  /** Row 488: the shown still kept beneath a new one until that has painted; every repaint of the tile draws it. */
  private tileUnder = new Map<string, { url: string; box: Pick<Mirror2Tile, "x" | "y" | "width" | "height"> }>()
  private tileBoxes = new Map<string, Pick<Mirror2Tile, "x" | "y" | "width" | "height">>()
  // YM-C1: tiles whose still is the kernel's clear still (a canvas proven clear): present (no placeholder), nothing painted.
  private clearTiles = new Set<string>()
  private selects: Array<[Element, Mirror2Form]> = []
  private states: Element[] = [] // UA state to apply once this packet's DOM is attached
  private gutters = new Map<string, Mirror2Gutter>() // per document, the scrollbar room the kernel measured
  private guttersStale = false // a room was reported, or a document that has one was written again
  private targeted = new WeakMap<Document, Element>() // per document, the element its fragment names (`:target`)
  private frameDocuments = new Set<string>() // frame document records (protocol 503: each has its own fragment)
  private clocksUnread = 0; private clocksAt = 0 // animation clocks received and not yet applied, and when they came
  private shadowRoots = new Map<string, ShadowRoot>() // open shadow roots mirrored in this renderer
  private bound = new WeakSet<Document>() // a retired frame document is not kept alive by its binding
  /** Rows 497/489: called for the person's pointer or key in any document of this mirror. */
  activity?: () => void
  private placeholders = new Map<string, string>() // per document, an empty Blob URL for each resource whose bytes have not arrived
  private absentFont: string
  sequence = 0
  documentId = ''
  private currentUrl = ''
  private previewUrl: string | undefined
  private currentSize: [number, number] = [0, 0]
  private currentSettled = false
  private currentProtected = false
  private blobsHandedToHistory = false
  private regionSlots?: Mirror2RegionSlots
  private regionInput?: (id: string, action: Mirror2Action) => Mirror2RegionSend | false
  /** Protocol 920: the cursor the page shows at a page point, read by the kernel. A frame the mirror cannot mount (a
   * cross-origin iframe region) is only its pixels here; its own document decides the cursor over them. */
  frameCursor?: (x: number, y: number) => Promise<string>
  private cursorRegion: HTMLElement | null = null
  private cursorAsk?: ReturnType<typeof newestCursor>
  private clearFrameCursor(): void {
    this.cursorAsk?.clear()
    this.cursorRegion?.style.setProperty('cursor', 'inherit', 'important')
    this.cursorRegion = null
  }
  private pointFrameCursor(region: HTMLElement | null, doc: Document, event: PointerEvent): void {
    if (!this.frameCursor || event.pointerType === 'touch' || !event.isTrusted) return
    if (region !== this.cursorRegion) {
      this.cursorAsk?.clear()
      this.cursorRegion?.style.setProperty('cursor', 'inherit', 'important')
      this.cursorRegion = region
    }
    const at = region ? pageDragPoint(doc, this.frame, event.clientX, event.clientY) : null
    if (at) (this.cursorAsk ??= newestCursor(this.frameCursor, cursor => {
      if (this.cursorRegion?.isConnected) this.cursorRegion.style.setProperty('cursor', cursor || 'inherit', 'important')
    })).ask(at.x, at.y)
    else if (region) this.clearFrameCursor()
  }
  bindRegions(subscription: string, changed: (slots: Mirror2RegionSlot[]) => void, input: (id: string, action: Mirror2Action) => Mirror2RegionSend | false): void {
    this.regionInput = input
    this.regionSlots = new Mirror2RegionSlots(subscription, {
      owner: this.frame.ownerDocument, record: id => this.records.get(id), node: id => this.dom.get(id), id: node => this.ids.get(node),
      bind: (doc, canvas, id) => { this.bind(doc); this.ids.set(canvas, id); return () => { if (this.dom.get(id) !== canvas) this.ids.delete(canvas) } },
      scrollSyncPending: () => this.scrollSyncPending(),
    }, changed)
  }
  private counts = { tile: 0, mask: 0 } // public diagnostics on the frame element (data-mirror-*)
  private pendingInputs = 0
  // B3: a drain with pending input but no reply to wait on (a hover's write still landing) waits here for the queue to move.
  private progressWaiters: Array<() => void> = []
  private focusSent: string | null = null // the focus the kernel has (applied from it, or sent to it)
  private selectionSent = ''
  private selectionHold: { key: string; until: number; epoch: number } | null = null
  private selectionFailure = false
  private leavesPage = pageKeyExit()
  private pointerDown = false // a held viewer gesture owns its range, even between input receipts
  /** Where a primary press that is still down began in this page, for the view that replaces it before the button comes up. */
  pressedAt: { x: number; y: number; screenX: number; screenY: number; view: Window | null } | undefined
  private releasePointer = (event?: Event): void => {
    this.pointerDown = false
    // The press itself takes the focus from the viewer's window into the copy: that blur does not end it.
    if (event?.type !== 'blur') this.pressedAt = undefined
    for (const [id, hold] of [...this.pickedHold]) if (hold.pending === 0) this.schedulePickedHoldReconcile(id)
    this.settleFocus()
  }
  private arrestWheelOnThumb = (event: Event): void => {
    const target = event.target as Element | null
    if (!this.disposed && target?.classList?.contains?.('kernel-browser-scroll-thumb') && this.container.parentElement?.contains?.(target)) { this.cancelKernelScrollGlide(false); this.wheel.cancel() }
  }
  private pointerFocus: string | null = null // a focus taken by a pointer press: its click focuses in the kernel
  // After the kernel acknowledged a viewer focus, packets already in flight (one per credit) may have been drained
  // before it applied: those still naming the old kernel focus leave the viewer's alone until the kernel answers this
  // step (mirror_focused on the input reply, a packet changing focus, a reset, or the credit window).
  // A kernel before mirror_focused only says that the step was taken, so its hold stays short: a quiet refusal reconciles
  // after FOCUS_HOLD_MS. A confirmed focus may wait CONFIRMED_FOCUS_HOLD_MS for late packets.
  private focusHold: { id: string, previous: string | null, until: number, timer?: ReturnType<typeof setTimeout> } | null = null
  private kernelFocus: string | null = null // the latest packet's focus
  private kernelFocusVisible = false // whether the page draws a focus ring on it (it matches :focus-visible there)
  private pageWheel = false // Y3-C1a: the page's own script takes the wheel; every wheel over its document goes to the kernel's page
  private wheelRest = new WheelScrollAccumulator() // sub-pixel & deltaMode accumulator for forwarded tile/page/pageWheel steps
  private wheelRestTarget: string | null = null
  private focusWithheld: string | null | undefined // a packet's focus not taken while inputs were pending
  /** Row 662: invoked when a right-click was not consumed by the page's own contextmenu handler. */
  onContextMenu?: (request: Mirror2ContextMenuRequest) => void
  /** Protocol 1102: invoked when viewer needs all scroll-gated deferred subtrees materialized (search, select-all, cross-band selection). */
  onMaterialize?: () => void
  private materializeRequested = false
  private pendingSelectAll: { doc: Document; targetId?: string } | null = null
  private requestFullMirror(): void {
    if (this.disposed || !this.kept.size || this.materializeRequested) return
    this.materializeRequested = true
    this.onMaterialize?.()
  }
  private selectionNearDeferred(doc: Document): boolean {
    if (!this.kept.size) return false
    const sel = doc.getSelection?.()
    if (!sel || sel.isCollapsed || sel.rangeCount === 0) return false
    let rect: DOMRect
    try { rect = sel.getRangeAt(0).getBoundingClientRect() } catch { return false }
    if (!rect.width && !rect.height) return false
    const margin = Math.max(doc.defaultView?.innerHeight ?? 600, 320) * 1.5
    for (const el of this.kept.values()) {
      if (el.ownerDocument !== doc || !el.isConnected) continue
      const r = el.getBoundingClientRect()
      if (r.top <= rect.bottom + margin && r.bottom >= rect.top - margin) return true
    }
    return false
  }
  private selectionWithheld: { selection: Mirror2Packet['selection']; key: string } | undefined // a packet's selection withheld while inputs or focus hold were active
  private childLists: Map<string, readonly string[]> = new Map() // row 2007: the last long lists of children, as the machine remembers them
  private resetSerial = 0 // local only: IDs and cached focus never cross a snapshot
  private queue: Array<{ serial: number; resetSerial: number; action: Mirror2Input; epoch: { sequence: number; document_id: string }; aim?: Aim; region?: Mirror2RegionSend; localEchoId?: string; onReply?: (reply: unknown) => void; pickedHoldId?: string; optionHoldId?: string; checkedEchoIds?: string[] }> = []
  private localEcho: { id: string; baseValue: string; baseStart: number | null; baseEnd: number | null; expectedValue: string; expectedCaret: number; count: number; pending: number; superseded?: boolean; deadline?: number; timer: ReturnType<typeof setTimeout> | undefined } | null = null
  // c#1351: a single select's committed index, held across stale kernel form echoes while its `set` is in flight (value sets use pickedHold).
  private pickedHolds = new Map<string, { value?: string; selectedIndex?: number; pending: number; deadline?: number; timer: ReturnType<typeof setTimeout> | undefined }>()
  private optionHolds = new Map<string, { checked: boolean; pending: number; deadline?: number; timer: ReturnType<typeof setTimeout> | undefined }>()
  private composingId: string | null = null // the text control an IME composition is editing: kernel form echoes wait for its end
  private checkedHolds = new Map<string, { expected: boolean; pending: number; timer: ReturnType<typeof setTimeout> | undefined }>()
  private sending = false
  // Clicks, focus changes and ranges written without an outcome yet; edits after the latest one are dropped if it was refused.
  private focusOutcomes = new Map<Promise<void>, FocusBoundary>()
  private handoffOutcomes = new WeakMap<FocusBoundary, Promise<void>>()
  private focusBoundary: FocusBoundary | undefined // the newest edit queued when the latest of them was refused
  private enqueued = 0
  private inputReplies = new Set<Promise<void>>() // at most two written, unacknowledged inputs
  // Periodic local scroll_to syncs keep their own slot (1 while idle, 2 when handoff input follows) so they never block forwarded wheel/click/key inputs.
  private scrollToReplies = new Set<Promise<void>>()
  // B3: hover moves are not inputs a click, a key or the kernel's focus waits for: one unanswered move at a time, its own set.
  private moveReplies = new Set<Promise<void>>()
  private queueWake: (() => void) | undefined
  private leaveTimer: ReturnType<typeof setTimeout> | undefined
  private moveTimer: ReturnType<typeof setTimeout> | undefined
  private pendingMove: { doc: Document; x: number; y: number; move: Extract<Mirror2Action, { kind: 'move' }> | null } | null = null
  private phoneKeyboardTarget: BrowserKeyboardTarget | null = null
  private phoneKeyboardAttrs: { readonly dictationKey: BrowserDictationKey; readonly mode: 'alpha' | 'numeric' } | null = null
  private phoneKeyboardSuppressed = new Set<HTMLElement>()
  private editableMirrorControl(node: EventTarget | null): HTMLElement | null {
    if (!node || typeof (node as Element).localName !== 'string') return null
    const el = node as HTMLElement
    const tag = el.localName
    if (tag === 'textarea') return (el as HTMLTextAreaElement).disabled || (el as HTMLTextAreaElement).readOnly ? null : el
    if (tag === 'input') {
      const inp = el as HTMLInputElement
      if (inp.disabled || inp.readOnly) return null
      const type = (inp.type || 'text').toLowerCase()
      return ['', 'text', 'search', 'email', 'url', 'password', 'tel', 'number'].includes(type) ? el : null
    }
    if (el.isContentEditable) return el
    return null
  }
  private suppressMirrorSystemKeyboard(el: HTMLElement): void {
    if (!el.hasAttribute('data-chariox-orig-inputmode')) {
      el.setAttribute('data-chariox-orig-inputmode', el.getAttribute('inputmode') ?? '')
    }
    if (el.getAttribute('inputmode') !== 'none') el.setAttribute('inputmode', 'none')
    this.phoneKeyboardSuppressed.add(el)
  }
  private syncMirrorPhoneKeyboardContext(el: HTMLElement): void {
    const target = this.phoneKeyboardTarget
    if (!target || target.element !== el || this.active() !== el) return
    const nextCtx = target.readContext?.()
    if (!nextCtx) return
    const nextKey: BrowserDictationKey = nextCtx.dictationKey ?? 'dictate'
    const nextMode = nextCtx.mode
    if (!this.phoneKeyboardAttrs
      || this.phoneKeyboardAttrs.dictationKey !== nextKey
      || this.phoneKeyboardAttrs.mode !== nextMode) {
      this.phoneKeyboardAttrs = { dictationKey: nextKey, mode: nextMode }
      notifyBrowserKeyboardContextChange(target)
    }
  }
  private attachMirrorPhoneKeyboard(el: HTMLElement): void {
    this.suppressMirrorSystemKeyboard(el)
    if (this.phoneKeyboardTarget?.element === el) {
      this.syncMirrorPhoneKeyboardContext(el)
      if (!this.applying) notifyBrowserKeyboardFocus(this.phoneKeyboardTarget)
      return
    }
    const target: BrowserKeyboardTarget = {
      element: el,
      sendText: text => {
        if (this.disposed || !this.acceptsInput || !text) return
        const points = [...text]
        if (points.length === 1) {
          const ch = points[0]!
          this.syncRange()
          const echoed = this.applyLocalEcho(el, { kind: 'key', key: ch })
          const action: Mirror2Input = /^[\x20-\x7e]$/.test(ch) ? { kind: 'key', key: ch } : { kind: 'text', text: ch }
          this.enqueue(action, echoed)
          return
        }
        this.syncRange()
        const chunks = this.textChunks(text)
        const echoed = chunks.length ? this.applyLocalTextEcho(el, text, chunks.length) : undefined
        if (!echoed) this.supersedeLocalEcho()
        for (const chunk of chunks) this.enqueue({ kind: 'text', text: chunk }, echoed)
      },
      sendKey: key => {
        if (this.disposed || !this.acceptsInput || !key) return
        this.syncRange()
        const action: Mirror2Action = { kind: 'key', key }
        const echoed = key === 'Backspace' ? this.applyLocalEcho(el, action) : undefined
        this.enqueue(action, echoed)
      },
      readContext: () => {
        if (this.disposed || !el.isConnected) return null
        const tag = el.localName
        const isFormField = tag === 'input' || tag === 'textarea'
        const orig = (el.getAttribute('data-chariox-orig-inputmode') ?? el.getAttribute('inputmode') ?? '').toLowerCase()
        const type = tag === 'input' ? ((el as HTMLInputElement).type || 'text').toLowerCase() : ''
        const autocomplete = (el.getAttribute('autocomplete') ?? '').toLowerCase()
        // Mirror2 rewrites <input type="password"> to type="text" with inert chariox-password="1"
        // (never emitting type="password" to the viewer while preserving login input[type=text] CSS).
        const isPassword = type === 'password'
          || (tag === 'input' && el.getAttribute('chariox-password') === '1')
          || /(?:^|\s)(?:current-password|new-password|one-time-code)(?:\s|$)/.test(autocomplete)
        const sensitiveType = isPassword || type === 'email' || type === 'url' || type === 'number' || type === 'tel'
        const sensitiveMode = orig === 'email' || orig === 'url' || orig === 'numeric' || orig === 'decimal' || orig === 'tel'
        const smartTextDisabled = !isFormField || this.currentProtected || sensitiveType || sensitiveMode
          || el.getAttribute('autocorrect') === 'off' || el.getAttribute('spellcheck') === 'false'
        const mode: 'alpha' | 'numeric' = (orig === 'numeric' || orig === 'decimal' || orig === 'tel' || type === 'tel' || type === 'number') ? 'numeric' : 'alpha'
        const hint = (el.getAttribute('enterkeyhint') ?? '').toLowerCase()
        const enterLabel = hint === 'send' ? 'Send' : hint === 'search' || type === 'search' ? 'Go' : hint === 'done' ? 'Done' : hint === 'next' ? 'Next' : '↵'
        const field = el as HTMLInputElement | HTMLTextAreaElement
        const withholdDictationText = this.currentProtected || isPassword
        let rawValue = ''
        let rawCaret = 0
        let rawSelectionEnd = 0
        if (!withholdDictationText) {
          if (isFormField) {
            rawValue = field.value
            try {
              rawCaret = field.selectionStart ?? rawValue.length
              rawSelectionEnd = field.selectionEnd ?? rawCaret
            } catch {
              rawCaret = rawValue.length
              rawSelectionEnd = rawCaret
            }
          } else if (el.isContentEditable) {
            rawValue = el.textContent ?? ''
            rawCaret = rawValue.length
            rawSelectionEnd = rawCaret
            try {
              const sel = el.ownerDocument.getSelection()
              if (sel && sel.rangeCount > 0) {
                const range = sel.getRangeAt(0)
                if (el.contains(range.startContainer) && el.contains(range.endContainer)) {
                  const blockOf = (node: Node): HTMLElement => {
                    let cur: Node | null = node.nodeType === 1 ? node : node.parentNode
                    while (cur && cur !== el) {
                      if (cur.nodeType === 1 && /^(?:p|div|li|h[1-6]|blockquote|pre|tr|td|th|dt|dd|section|article|header|footer)$/.test((cur as Element).localName)) {
                        return cur as HTMLElement
                      }
                      cur = cur.parentNode
                    }
                    return el
                  }
                  const startBlock = blockOf(range.startContainer)
                  const endBlock = blockOf(range.endContainer)
                  const prefix = el.ownerDocument.createRange()
                  prefix.selectNodeContents(startBlock)
                  prefix.setEnd(range.startContainer, range.startOffset)
                  const before = prefix.toString()
                  const suffix = el.ownerDocument.createRange()
                  suffix.selectNodeContents(endBlock)
                  suffix.setStart(range.endContainer, range.endOffset)
                  const after = suffix.toString()
                  rawValue = `${before}${after}`
                  rawCaret = before.length
                  rawSelectionEnd = before.length
                }
              }
            } catch {
              rawCaret = rawValue.length
              rawSelectionEnd = rawCaret
            }
          }
        }
        const caret = (!smartTextDisabled && isFormField) ? rawCaret : 0
        const selectionEnd = (!smartTextDisabled && isFormField) ? rawSelectionEnd : 0
        const autoCap = (el.getAttribute('autocapitalize') ?? '').toLowerCase()
        const dictationKey = this.currentProtected || isPassword || type === 'email' || orig === 'email' ? 'at' : 'dictate'
        const dictationText = withholdDictationText
          ? null
          : { value: rawValue, caret: rawCaret, selectionEnd: rawSelectionEnd }
        return {
          value: smartTextDisabled ? '' : field.value,
          caret,
          selectionEnd,
          smartTextDisabled,
          mode,
          enterLabel,
          autocapitalizeOff: smartTextDisabled || autoCap === 'off' || autoCap === 'none',
          dictationKey,
          dictationText,
        }
      },
      isConnected: () => !this.disposed && el.isConnected,
      isFocused: () => !this.disposed && el.isConnected && this.phoneKeyboardTarget?.element === el && this.active() === el,
      dismiss: () => { el.blur?.() },
    }
    this.phoneKeyboardTarget = target
    const initialCtx = target.readContext?.()
    this.phoneKeyboardAttrs = initialCtx
      ? { dictationKey: initialCtx.dictationKey ?? 'dictate', mode: initialCtx.mode }
      : null
    notifyBrowserKeyboardFocus(target)
    try { el.scrollIntoView?.({ block: 'center', behavior: 'instant' as ScrollBehavior }) } catch { /* ignore */ }
  }
  private releaseMirrorPhoneKeyboard(restoreAll = false): void {
    const prev = this.phoneKeyboardTarget
    this.phoneKeyboardTarget = null
    this.phoneKeyboardAttrs = null
    if (prev && getCurrentMirrorKeyboardTarget() === prev) notifyBrowserKeyboardFocus(null)
    if (restoreAll) {
      for (const el of this.phoneKeyboardSuppressed) {
        const orig = el.getAttribute('data-chariox-orig-inputmode')
        if (orig !== null) {
          el.removeAttribute('data-chariox-orig-inputmode')
          if (orig) el.setAttribute('inputmode', orig)
          else el.removeAttribute('inputmode')
        }
      }
      this.phoneKeyboardSuppressed.clear()
    }
  }
  private cancelPendingMove(): void {
    if (this.moveTimer !== undefined) { clearTimeout(this.moveTimer); this.moveTimer = undefined }
    this.pendingMove = null
  }
  // Viewer-owned scroll (plan 4.1): kernel echoes wait per scroller until that scroller settles,
  // and deferred kernel positions auto-flush once the settle window ends so quiet pages never drift.
  private localScrollAt = -Infinity
  private localRootScrollAt = -Infinity
  private localScrollByTarget = new WeakMap<Node, number>()
  private scrollAnsweredByTarget = new WeakMap<Node, number>()
  private kernelOwnsByTarget = new WeakMap<Node, boolean>()
  private rootScrollReplies = new Set<{ epoch: { document_id: string }; resetSerial: number; serial: number }>()
  private scrollReplies = new Set<{epoch:{document_id:string}; action: Mirror2Input}>() // scroll_to inputs sent and not yet answered: the kernel's reports may predate them
  private scrollAnsweredAt = -Infinity
  private kernelOwnsScroll = true
  private applied = new WeakMap<Node, [number, number]>() // kernel-applied positions (their scroll events are not viewer input)
  private scrollSentByTarget = new WeakMap<Node, [number, number]>() // last viewer scroll position queued per scroller (dedups trailing async scroll event after synchronous wheel write)
  private deferred = new Map<Node, [number, number]>() // latest kernel position per scroller that arrived while that scroller scrolled
  private deferredRoot: [number, number] | null = null
  private lastKernelRootScroll: [number, number] | null = null
  // The kernel records a packet when a credit asks for it. Prefer the observer's exact scroll_ack count when present;
  // fall back to send-time rootScrollIncluded for older kernels or while a pre-reset root scroll_to is still in flight.
  private rootScrollExpected = 0 // the newest page scroll queued or sent (its queue serial); 0: none, or the kernel refused it
  rootScrollIncluded = 0 // the newest one answered: a packet asked for from now on includes it
  private kernelScrollAck: number | null = null
  private rootScrollAckExpected = 0
  private resetScrollAckUncertain = false
  private resetScrollAckSerial = 0
  private forwardedWheelAt = -Infinity
  private forwardedWheelDir: [number, number] = [0, 0]
  private lastKernelWheelScrollAt = -Infinity
  private kernelScrollGlide: { x: number; y: number; tx: number; ty: number; tau: number; last: number; frame: number } | null = null
  private outdatedRoot = false // the last packet's position was outdated and differs from the copy's
  private positionAskedFor = 0
  onPositionDue: (() => void) | undefined // the kernel's position after the viewer's newest scroll is still unknown: ask for it
  private deferredFlushTimer: ReturnType<typeof setTimeout> | undefined
  private atRestAnchor: { base: [number, number]; timer: ReturnType<typeof setTimeout> } | null = null
  private scrollCooldownSuppressed = false // after a click/key handoff: the in-flight scroll_to answer ends viewer ownership at once
  private wheel = new Mirror2Wheel(fn => requestAnimationFrame(fn), handle => cancelAnimationFrame(handle), doc => this.placeKept && doc === this.doc, el => this.wheelWritten(el))
  private scrollPendingForDoc(): boolean {
    return [...this.scrollReplies].some(q => q.epoch.document_id === this.documentId)
      || this.queue.some(q => q.action.kind === 'scroll_to' && q.epoch.document_id === this.documentId)
  }
  // a completed empty page can paint without another packet.
  onEmptyPaint: (() => void) | undefined
  constructor(private container: HTMLElement, private send: (action: Mirror2Input, epoch: { sequence: number; document_id: string }, onWritten?: () => void, retried?: boolean) => Promise<unknown>, _failure?: (error: unknown) => void, private retention?: Mirror2Retention) {
    this.sheetCache = retention?.sheets ?? new Mirror2SheetCache(); this.fontCache = retention?.fonts ?? new Mirror2FontCache()
    this.absentFont = URL.createObjectURL(mirror2AbsentFont())
    this.navigation = new Mirror2Navigation(container, () => { if (!this.disposed) { this.navigationPaint(); this.onEmptyPaint?.() } })
    const owner = container.ownerDocument
    owner.addEventListener('keydown', this.holdKeys, true)
    owner.addEventListener('pointerdown', this.arrestWheelOnThumb, { capture: true, passive: true })
    owner.addEventListener('pointerup', this.releasePointer, { capture: true, passive: true })
    owner.addEventListener('pointercancel', this.releasePointer, { capture: true, passive: true })
    try { owner.defaultView?.addEventListener('blur', this.releasePointer) } catch { /* detached or cross-origin owner window */ }
  }
  async ready(): Promise<void> {
    await this.navigation.loaded
    if (this.disposed) throw Error('mirror closed')
    this.doc = this.frame.contentDocument
    if (!this.doc) throw Error('mirror sandbox unavailable')
    this.bind(this.doc)
  }
  private timed(stage: string, at: number): void {
    const now = performance.now(), sample = { stage, duration_ms: now - at, ended_ms: performance.timeOrigin + now }
    this.timings.push(sample); if (this.timings.length > 2048) this.timings.splice(0, 1024)
    try { this.onTiming?.(sample) } catch { /* diagnostic observers cannot interrupt paint */ }
  }
  // Keys typed while a navigation holds the previous page (inert, or waiting for the next one: nothing takes them) wait
  // for the new copy and go to its focus in order, as typing ahead of a page load does natively.
  private typeAhead: Array<{ action: Mirror2Action | Chord; at: number; page: string | undefined }> = []
  private paintedAt = -Infinity
  private typedAhead(event: KeyboardEvent): boolean {
    if (this.disposed || event.ctrlKey || event.metaKey || event.altKey || event.isComposing) return false
    // Just handed over, the new copy is not focused yet: a key landing on the viewer's body (or its Browser) is for it too.
    const body = this.outerKey(event.target) && performance.now() - this.paintedAt < 2000
    if (!(this.navigation.replacing || this.navigation.holding || body) || this.acceptsInput && !body) return false
    const action = keyAction(event.key, event.shiftKey)
    if (!action) return false
    event.preventDefault()
    if (this.typeAhead.length < 64) this.typeAhead.push({ action, at: performance.now(), page: this.seenDocument ? this.seenDocument() : this.shownDocument })
    this.flushTypeAhead()
    return true
  }
  // The keys that landed on the viewer's body (the held frame lost its focus), or on the Room Browser that holds this copy: Enter
  // in its address gives it the focus until the new page takes it (c#786 review).
  private holdKeys = (event: KeyboardEvent): void => {
    if (!this.disposed && this.interactive && (event.key === 'F3' || (event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && /^f$/i.test(event.key))) {
      this.requestFullMirror()
    }
    if (this.outerKey(event.target)) this.typedAhead(event)
  }
  private outerKey(target: EventTarget | null): boolean {
    if (target === this.frame.ownerDocument.body) return true
    const element = target as Element | null
    return element?.matches?.('[data-room-browser]') === true && element.contains?.(this.frame) === true
  }
  /** The document this copy has on screen. */
  get shownDocument(): string | undefined { return pageOfFrame(this.navigation.shownFrame) }
  /** Something else can cover this copy (the video, a held copy): its host names the document the person sees. */
  seenDocument?: () => string | undefined
  /** A click kept on the previous page goes to the new copy first: the keys typed after it wait until it is replayed or dropped. */
  typeAheadGate?: () => boolean
  /** Typing for this document from before it was on screen: goes to its focus ahead of what is typed on it. */
  typeFor(document_id: string, action: Mirror2Action | Chord): void {
    const named = keptTyping(action)
    // The copy has no name for this combination: sent as it is, it would arrive as an undo.
    if (!named) { this.onInputDropped?.('chord'); return }
    this.typeAhead.push({ action: named, at: performance.now(), page: document_id })
    this.flushTypeAhead()
  }
  releaseTypeAhead(): void { if (this.typeAhead.length) this.flushTypeAhead() }
  /** The page stays a video and gets no copy: what waited for this copy leaves with the page it was typed on, in order. */
  takeTypeAhead(): Array<{ action: Mirror2Action | Chord; page: string | undefined }> { return this.typeAhead.splice(0) }
  private flushTypeAhead(): void {
    const now = performance.now()
    const fresh = this.typeAhead.filter(key => now - key.at < 15_000)
    if (fresh.length < this.typeAhead.length) this.onInputDropped?.('typeahead_expired')
    this.typeAhead = fresh
    if (!this.acceptsInput || this.typeAheadGate?.()) return
    this.typeAhead = []
    for (const key of fresh) if (!key.page || staysOnSite(key.page, this.documentId)) this.enqueue(key.action); else this.onInputDropped?.('other_site')
  }
  // first visible navigation paint, after a paint opportunity.
  // Keep identity local; diagnostics contain only the fixed stage and durations.
  private navigationPaint(): void {
    const frame = this.frame
    if (this.typeAhead.length) this.flushTypeAhead()
    if (!this.painted || this.paintFrame === frame || typeof requestAnimationFrame !== 'function') return
    this.paintFrame = frame; this.paintedAt = performance.now()
    const started = this.navigationAt
    requestAnimationFrame(() => requestAnimationFrame(() => {
      if (!this.disposed && this.frame === frame && this.painted) this.timed('mirror_navigation_paint', started)
    }))
  }
  // ---- input: node-addressed, the kernel re-validates everything live.
  private clearLocalEcho(reconcile = false): void {
    const echo = this.localEcho
    if (!echo) return
    this.localEcho = null
    if (echo.timer !== undefined) clearTimeout(echo.timer)
    if (!reconcile || this.disposed) return
    const element = this.dom.get(echo.id)
    const form = this.records.get(echo.id)?.form
    if (element?.nodeType === 1 && form) {
      const prev = this.applying
      this.applying = true
      try { this.form(element as Element, form) } finally { this.applying = prev }
    }
  }
  private scheduleLocalEchoReconcile(ms: number, reset = false): void {
    const echo = this.localEcho
    if (!echo) return
    const target = performance.now() + ms
    // Once echoed keys have settled, later non-echoed keys or repeated mismatching forms may shorten
    // the reconciliation deadline, never postpone it.
    if (!reset && echo.deadline !== undefined && echo.deadline <= target) return
    echo.deadline = target
    if (echo.timer !== undefined) clearTimeout(echo.timer)
    echo.timer = setTimeout(() => {
      if (this.localEcho === echo) this.clearLocalEcho(true)
    }, Math.max(0, target - performance.now()))
  }
  // The control a composition edits (no selection needed: the IME owns it until compositionend).
  private editableEchoField(active: Element | null): { id: string; field: HTMLInputElement | HTMLTextAreaElement } | null {
    if (!this.acceptsInput || !active || this.currentProtected) return null
    const id = this.ids.get(active)
    if (!id || this.records.get(id)?.kind !== 'element') return null
    const local = active.localName
    if (local !== 'textarea' && local !== 'input') return null
    const field = active as HTMLInputElement | HTMLTextAreaElement
    if (field.readOnly || field.disabled) return null
    if (local === 'input') {
      const type = ((field as HTMLInputElement).type || 'text').toLowerCase()
      if (!['text', 'search', 'url', 'email', 'tel'].includes(type)) return null
    }
    return { id, field }
  }
  // Holds the value the viewer already shows (a committed composition) until the kernel's echo of its `chunks` text inputs.
  private holdLocalEcho(id: string, field: HTMLInputElement | HTMLTextAreaElement, expectedValue: string, chunks = 1): string {
    if (this.localEcho && this.localEcho.id !== id) this.clearLocalEcho(true)
    const same = this.localEcho?.id === id, recordForm = this.records.get(id)?.form
    const baseValue = same ? this.localEcho!.baseValue : (recordForm?.value ?? field.value)
    const baseStart = same ? this.localEcho!.baseStart : (recordForm?.selection_start ?? field.selectionStart)
    const baseEnd = same ? this.localEcho!.baseEnd : (recordForm?.selection_end ?? field.selectionEnd)
    const count = (same ? this.localEcho!.count : 0) + chunks
    const pending = (same ? this.localEcho!.pending : 0) + chunks
    if (this.localEcho?.timer !== undefined) clearTimeout(this.localEcho.timer)
    this.localEcho = { id, baseValue, baseStart, baseEnd, expectedValue, expectedCaret: field.selectionEnd ?? expectedValue.length, count, pending, deadline: undefined, timer: undefined }
    return id
  }
  // An undo, word delete, composition or unechoed text the kernel applies itself: the local echo no longer predicts the value.
  private supersedeLocalEcho(): void {
    if (!this.localEcho) return
    // Reconcile rather than drop: the record holds the newest kernel form, which may be a held op or the
    // value the page kept after rejecting the echoed text. While replies are in flight, echo stays off for
    // the field, so keys typed then show the unechoed latency.
    if (this.localEcho.pending === 0) this.clearLocalEcho(true)
    else this.localEcho.superseded = true
  }
  private echoField(active: Element | null): { id: string; field: HTMLInputElement | HTMLTextAreaElement; local: 'input' | 'textarea'; start: number; end: number } | null {
    if (!this.acceptsInput || !active || this.currentProtected) return null
    const id = this.ids.get(active)
    if (!id || this.records.get(id)?.kind !== 'element') return null
    if (this.localEcho?.id === id && this.localEcho.superseded) return null
    const local = active.localName
    if (local !== 'textarea' && local !== 'input') return null
    const field = active as HTMLInputElement | HTMLTextAreaElement
    if (field.readOnly || field.disabled) return null
    if (local === 'input') {
      const type = ((field as HTMLInputElement).type || 'text').toLowerCase()
      if (!['text', 'search', 'url', 'email', 'tel'].includes(type)) return null
    }
    const start = field.selectionStart, end = field.selectionEnd
    if (typeof start !== 'number' || typeof end !== 'number') return null
    return { id, field, local, start, end }
  }
  private applyLocalEcho(active: Element | null, action: Mirror2Action): string | undefined {
    if (action.kind !== 'key') return undefined
    const target = this.echoField(active)
    if (!target) return undefined
    const { id, field, local, start, end } = target
    const char = action.key === 'Space' || action.key === 'Shift+Space' ? ' ' : (action.key === 'Enter' || action.key === 'Shift+Enter') && local === 'textarea' ? '\n' : /^[^\p{C}]$/u.test(action.key) ? action.key : null
    const key = action.key
    const isDelete = key === 'Backspace' || key === 'Delete'
    const isCaret = key === 'ArrowLeft' || key === 'ArrowRight' || (local === 'input' && (key === 'Home' || key === 'End'))
    if (char === null && !isDelete && !isCaret) return undefined
    const current = field.value
    const prevStep = (idx: number): number => idx >= 2 && current.charCodeAt(idx - 1) >= 0xdc00 && current.charCodeAt(idx - 1) <= 0xdfff && current.charCodeAt(idx - 2) >= 0xd800 && current.charCodeAt(idx - 2) <= 0xdbff ? 2 : 1
    const prevGrapheme = (idx: number): number | null => {
      if (idx <= 0) return null
      if (current.charCodeAt(idx - 1) < 0x80 && current.charCodeAt(idx - 1) !== 0x0a && (idx >= current.length || current.charCodeAt(idx) < 0x80)) return idx - 1
      if (!GRAPHEME_SEGMENTER || current.length > 4096) return null
      let lastStart = 0
      for (const seg of GRAPHEME_SEGMENTER.segment(current)) {
        if (seg.index >= idx) break
        lastStart = seg.index
      }
      return lastStart
    }
    const nextGrapheme = (idx: number): number | null => {
      if (idx >= current.length) return null
      if (current.charCodeAt(idx) < 0x80 && current.charCodeAt(idx) !== 0x0d && (idx + 1 >= current.length || current.charCodeAt(idx + 1) < 0x80)) return idx + 1
      if (!GRAPHEME_SEGMENTER || current.length > 4096) return null
      for (const seg of GRAPHEME_SEGMENTER.segment(current)) {
        const segEnd = seg.index + seg.segment.length
        if (segEnd > idx) return segEnd
      }
      return current.length
    }
    let nextValue = current, nextCaret = start
    if (char !== null) {
      nextValue = current.slice(0, start) + char + current.slice(end)
      if (field.maxLength >= 0 && nextValue.length > field.maxLength) return undefined
      nextCaret = start + char.length
    } else if (key === 'Backspace') {
      if (start !== end) { nextValue = current.slice(0, start) + current.slice(end); nextCaret = start }
      else if (start > 0) { const step = prevStep(start); nextValue = current.slice(0, start - step) + current.slice(end); nextCaret = start - step }
      else return undefined
    } else if (key === 'Delete') {
      if (start !== end) { nextValue = current.slice(0, start) + current.slice(end); nextCaret = start }
      else if (start < current.length) {
        const nextIdx = nextGrapheme(start)
        if (nextIdx === null) return undefined
        nextValue = current.slice(0, start) + current.slice(nextIdx)
        nextCaret = start
      }
      else return undefined
    } else {
      const dir = (field.ownerDocument.defaultView?.getComputedStyle(field).direction || field.dir || 'ltr').toLowerCase()
      if (dir === 'rtl' || /[\u0590-\u08FF\uFB1D-\uFDFF\uFE70-\uFEFC]/.test(current)) return undefined
      if (key === 'ArrowLeft') {
        if (start !== end) nextCaret = start
        else {
          const prevIdx = prevGrapheme(start)
          if (prevIdx === null) return undefined
          nextCaret = prevIdx
        }
      } else if (key === 'ArrowRight') {
        if (start !== end) nextCaret = end
        else {
          const nextIdx = nextGrapheme(end)
          if (nextIdx === null) return undefined
          nextCaret = nextIdx
        }
      } else if (key === 'Home') {
        if (start === 0 && end === 0) return undefined
        nextCaret = 0
      } else {
        if (start === current.length && end === current.length) return undefined
        nextCaret = current.length
      }
    }
    return this.commitLocalEcho(id, field, current, start, end, nextValue, nextCaret)
  }
  // A paste, typed text or ranged cut echoed at once in a plain text control (line breaks folded as the control
  // would: Chromium's single-line field drops trailing breaks and turns each inner one into a space).
  private applyLocalTextEcho(active: Element | null, replacement: string, chunks = 1): string | undefined {
    const target = this.echoField(active)
    if (!target) return undefined
    const { id, field, local, start, end } = target
    const normalized = local === 'input' ? replacement.replace(/[\r\n]+$/, '').replace(/\r\n|\r|\n/g, ' ') : replacement.replace(/\r\n?/g, '\n')
    if (normalized === '' && start === end) return undefined
    const current = field.value
    const nextValue = current.slice(0, start) + normalized + current.slice(end)
    if (normalized !== '' && field.maxLength >= 0 && nextValue.length > field.maxLength) return undefined
    return this.commitLocalEcho(id, field, current, start, end, nextValue, start + normalized.length, chunks)
  }
  private commitLocalEcho(id: string, field: HTMLInputElement | HTMLTextAreaElement, current: string, start: number, end: number, nextValue: string, nextCaret: number, pendingDelta = 1): string {
    if (this.localEcho && this.localEcho.id !== id) this.clearLocalEcho(true)
    const recordForm = this.records.get(id)?.form
    const baseValue = this.localEcho?.id === id ? this.localEcho.baseValue : (recordForm?.value ?? current)
    const baseStart = this.localEcho?.id === id ? this.localEcho.baseStart : (recordForm?.selection_start ?? start)
    const baseEnd = this.localEcho?.id === id ? this.localEcho.baseEnd : (recordForm?.selection_end ?? end)
    const count = (this.localEcho?.id === id ? this.localEcho.count : 0) + 1
    const prev = this.applying
    this.applying = true
    try {
      if (nextValue !== current) field.value = nextValue
      try { field.setSelectionRange(nextCaret, nextCaret) } catch { /* caret range unsupported */ }
      this.ranges.set(field, this.rangeOf(field as HTMLInputElement))
    } finally { this.applying = prev }
    const pending = (this.localEcho?.id === id ? this.localEcho.pending : 0) + pendingDelta
    if (this.localEcho?.timer !== undefined) clearTimeout(this.localEcho.timer)
    this.localEcho = { id, baseValue, baseStart, baseEnd, expectedValue: nextValue, expectedCaret: nextCaret, count, pending, deadline: undefined, timer: undefined }
    this.scheduleLocalEchoReconcile(500, true)
    return id
  }
  private clearPickedHold(id: string, reconcile = false): void {
    const hold = this.pickedHolds.get(id)
    if (!hold) return
    this.pickedHolds.delete(id)
    if (hold.timer !== undefined) clearTimeout(hold.timer)
    if (!reconcile || this.disposed) return
    const element = this.dom.get(id)
    const form = this.records.get(id)?.form
    if (element?.nodeType === 1 && form) {
      const prev = this.applying
      this.applying = true
      try { this.form(element as Element, form) } finally { this.applying = prev }
    }
  }
  private clearPickedIndexHolds(): void {
    for (const hold of this.pickedHolds.values()) if (hold.timer !== undefined) clearTimeout(hold.timer)
    this.pickedHolds.clear()
  }
  private schedulePickedReconcile(id: string, ms: number, reset = false): void {
    const hold = this.pickedHolds.get(id)
    if (!hold || hold.pending > 0) return
    const target = performance.now() + ms
    if (!reset && hold.deadline !== undefined && hold.deadline <= target) return
    hold.deadline = target
    if (hold.timer !== undefined) clearTimeout(hold.timer)
    hold.timer = setTimeout(() => {
      if (this.pickedHolds.get(id) === hold && hold.pending === 0) this.clearPickedHold(id, true)
    }, Math.max(0, target - performance.now()))
  }
  private recordPickedHold(id: string, next: { value?: string; selectedIndex?: number }): void {
    const prev = this.pickedHolds.get(id)
    if (prev?.timer !== undefined) clearTimeout(prev.timer)
    this.pickedHolds.set(id, { ...next, pending: (prev?.pending ?? 0) + 1, deadline: undefined, timer: undefined })
  }
  private clearOptionHold(id: string, reconcile = false): void {
    const hold = this.optionHolds.get(id)
    if (!hold) return
    this.optionHolds.delete(id)
    if (hold.timer !== undefined) clearTimeout(hold.timer)
    if (!reconcile || this.disposed) return
    const element = this.dom.get(id)
    const form = this.records.get(id)?.form
    if (element?.nodeType === 1 && form) {
      const prev = this.applying
      this.applying = true
      try { this.form(element as Element, form) } finally { this.applying = prev }
    }
  }
  private clearOptionHolds(): void {
    for (const hold of this.optionHolds.values()) if (hold.timer !== undefined) clearTimeout(hold.timer)
    this.optionHolds.clear()
  }
  private scheduleOptionReconcile(id: string, ms: number, reset = false): void {
    const hold = this.optionHolds.get(id)
    if (!hold || hold.pending > 0) return
    const target = performance.now() + ms
    if (!reset && hold.deadline !== undefined && hold.deadline <= target) return
    hold.deadline = target
    if (hold.timer !== undefined) clearTimeout(hold.timer)
    hold.timer = setTimeout(() => {
      if (this.optionHolds.get(id) === hold && hold.pending === 0) this.clearOptionHold(id, true)
    }, Math.max(0, target - performance.now()))
  }
  private recordOptionHold(id: string, checked: boolean): void {
    const prev = this.optionHolds.get(id)
    if (prev?.timer !== undefined) clearTimeout(prev.timer)
    this.optionHolds.set(id, { checked, pending: (prev?.pending ?? 0) + 1, deadline: undefined, timer: undefined })
  }
  private clearCheckedHold(id: string, reconcile = false): void {
    const hold = this.checkedHolds.get(id)
    if (!hold) return
    this.checkedHolds.delete(id)
    if (hold.timer !== undefined) clearTimeout(hold.timer)
    if (!reconcile || this.disposed) return
    const element = this.dom.get(id)
    const form = this.records.get(id)?.form
    if (element?.nodeType === 1 && form) {
      const prev = this.applying
      this.applying = true
      try { this.form(element as Element, form) } finally { this.applying = prev }
    }
  }
  private clearAllCheckedHolds(): void {
    for (const hold of this.checkedHolds.values()) if (hold.timer !== undefined) clearTimeout(hold.timer)
    this.checkedHolds.clear()
  }
  private toggleInputOf(el: Element, fromLabel = true): { id: string; input: HTMLInputElement; type: 'checkbox' | 'radio' } | null {
    if (!this.acceptsInput || this.currentProtected) return null
    const check = (candidate: Element | null | undefined): { id: string; input: HTMLInputElement; type: 'checkbox' | 'radio' } | null => {
      if (!candidate || candidate.localName !== 'input') return null
      const input = candidate as HTMLInputElement
      const type = (input.type || '').toLowerCase()
      if ((type !== 'checkbox' && type !== 'radio') || input.disabled) return null
      const id = this.ids.get(input)
      return id && this.records.get(id)?.kind === 'element' ? { id, input, type } : null
    }
    const direct = check(el)
    if (direct) return direct
    if (!fromLabel) return null
    for (let cur: Element | null = el, depth = 0; cur && depth < 128; cur = this.composedParent(cur), depth++) {
      const tag = cur.localName
      if (tag === 'label') return check((cur as HTMLLabelElement).control)
      if ((tag === 'a' && cur.hasAttribute?.('href')) || tag === 'button' || tag === 'input' || tag === 'select' || tag === 'textarea' || tag === 'summary') return null
    }
    return null
  }
  private applyCheckedEcho(el: Element | null, fromLabel = true, nativeActivated = false): string[] | undefined {
    const target = el ? this.toggleInputOf(el, fromLabel) : null
    if (!target) return undefined
    const { id, input, type } = target
    const prevChecked = this.checkedHolds.get(id)?.expected ?? this.records.get(id)?.form?.checked ?? (nativeActivated ? !input.checked : input.checked)
    const touched: Array<{ id: string; input: HTMLInputElement; expected: boolean }> = []
    if (type === 'checkbox') {
      touched.push({ id, input, expected: nativeActivated ? input.checked : !prevChecked })
    } else {
      if (prevChecked) return undefined
      touched.push({ id, input, expected: true })
      if (input.name) {
        const scope = input.getRootNode() as ParentNode | null
        if (scope && 'querySelectorAll' in scope) {
          for (const candidate of Array.from(scope.querySelectorAll('input[type="radio"]'))) {
            const other = candidate as HTMLInputElement
            if (other === input || other.name !== input.name || other.form !== input.form) continue
            const otherId = this.ids.get(other)
            if (!otherId || this.records.get(otherId)?.kind !== 'element') continue
            const otherWasChecked = this.checkedHolds.get(otherId)?.expected ?? this.records.get(otherId)?.form?.checked ?? other.checked
            if (otherWasChecked || other.checked) touched.push({ id: otherId, input: other, expected: false })
          }
        }
      }
    }
    const prev = this.applying
    this.applying = true
    try {
      for (const item of touched) {
        if (item.input.checked !== item.expected) item.input.checked = item.expected
        const existing = this.checkedHolds.get(item.id)
        if (existing?.timer !== undefined) clearTimeout(existing.timer)
        this.checkedHolds.set(item.id, { expected: item.expected, pending: (existing?.pending ?? 0) + 1, timer: undefined })
      }
    } finally { this.applying = prev }
    return touched.map(item => item.id)
  }
  private composedParent(el: Element): Element | null {
    return el.assignedSlot ?? el.parentElement ?? ((el.getRootNode?.() as ShadowRoot | undefined)?.host ?? null)
  }
  private hasComposedLinkAncestor(el: Element): boolean {
    for (let cur: Element | null = el, depth = 0; cur && depth < 128; cur = this.composedParent(cur), depth++) {
      if (cur.localName === 'a' && cur.hasAttribute?.('href')) return true
    }
    return false
  }
  private focusLabeledControl(el: Element): void {
    if (!this.acceptsInput) return
    let label: HTMLLabelElement | null = null
    for (let cur: Element | null = el, depth = 0; cur && depth < 128; cur = this.composedParent(cur), depth++) {
      const tag = cur.localName
      if (tag === 'label') { label = cur as HTMLLabelElement; break }
      if (tag === 'a' && cur.hasAttribute?.('href')) return
      if (tag === 'button' || tag === 'input' || tag === 'select' || tag === 'textarea' || tag === 'summary') return
      const ce = cur.getAttribute?.('contenteditable')?.trim().toLowerCase()
      if ((cur as HTMLElement).isContentEditable || ce === '' || ce === 'true' || ce === 'plaintext-only') return
    }
    if (!label || this.hasComposedLinkAncestor(label)) return
    const control = label.control as (HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement) | null | undefined
    if (!control || !control.isConnected || control.disabled) return
    const id = this.ids.get(control)
    if (!id || this.records.get(id)?.kind !== 'element') return
    const tag = control.localName
    if (tag === 'input') {
      const type = ((control as HTMLInputElement).type || 'text').toLowerCase()
      if (['button', 'submit', 'reset', 'checkbox', 'radio', 'file', 'image', 'hidden'].includes(type)) return
    } else if (tag !== 'textarea' && tag !== 'select') {
      return
    }
    const prev = this.applying
    this.applying = true
    try {
      control.focus({ preventScroll: true })
      if (tag === 'input' || tag === 'textarea') this.ranges.set(control, this.rangeOf(control as HTMLInputElement))
    } finally { this.applying = prev }
  }
  private enqueue(action: Mirror2Input, localEchoId?: string, onReply?: (reply: unknown) => void, pickedHoldId?: string, optionHoldId?: string, checkedEchoIds?: string[]): void {
    if (!this.acceptsInput) return
    const region = action.kind === 'click' && !action.button || action.kind === 'scroll' ? this.regionInput?.(action.node_id, action) || undefined : undefined
    const epoch = { sequence: this.sequence, document_id: this.documentId }
    // Coalesce pointer-only actions and same-scroller scroll_to across the trailing non-barrier run
    // so interleaved scroll + hover never pile up stale positions or stall later clicks/keys.
    if (pointerOnly(action)) {
      for (let i = this.queue.length - 1; i >= 0; i--) {
        const entry = this.queue[i]!
        if (pointerOnly(entry.action)) {
          if (i === this.queue.length - 1) { entry.action = action; entry.epoch = epoch; entry.resetSerial = this.resetSerial; return }
          this.queue.splice(i, 1)
          break
        }
        if (entry.action.kind !== 'scroll_to') break
      }
    } else if (action.kind === 'scroll_to') {
      for (let i = this.queue.length - 1; i >= 0; i--) {
        const entry = this.queue[i]!
        if (entry.action.kind === 'scroll_to' && entry.action.node_id === action.node_id) {
          entry.action = action; entry.epoch = epoch; entry.resetSerial = this.resetSerial
          if (action.node_id === null) this.rootScrollExpected = Math.max(this.rootScrollExpected, entry.serial)
          return
        }
        if (entry.action.kind !== 'scroll_to' && !pointerOnly(entry.action)) break
      }
    }
    const last = this.queue.at(-1)
    if (action.kind === 'set' && action.value !== undefined && last?.action.kind === 'set' && last.action.value !== undefined && last.action.node_id === action.node_id) { last.action = action; last.epoch = epoch; last.resetSerial = this.resetSerial; const hold = this.pickedHold.get(action.node_id); if (hold) { if (hold.timer !== undefined) { clearTimeout(hold.timer); hold.timer = undefined } hold.value = action.value; hold.confirmed = false; hold.withheld = undefined } return }
    if (action.kind === 'set' && action.value !== undefined) { const hold = this.pickedHold.get(action.node_id); if (hold?.timer !== undefined) clearTimeout(hold.timer); this.pickedHold.set(action.node_id, { value: action.value, pending: (hold?.pending ?? 0) + 1, confirmed: false }) }
    // Wheel steps for the kernel's page waiting behind a reply add up into one step at the newest point, up to the most the
    // kernel takes in one step; past that the new step queues as the next one.
    if (action.kind === 'scroll' && !region && last?.action.kind === 'scroll' && !last.region && last.action.node_id === action.node_id) {
      const delta_x = last.action.delta_x + action.delta_x, delta_y = last.action.delta_y + action.delta_y
      if (Math.abs(delta_x) <= WHEEL_STEP_MAX && Math.abs(delta_y) <= WHEEL_STEP_MAX) { last.action = { ...action, delta_x, delta_y }; last.epoch = epoch; last.resetSerial = this.resetSerial; return }
    }
    if (action.kind === 'selection' && this.records.get(action.anchor_id)?.kind === 'text') { this.selectionSent = JSON.stringify(action); this.selectionHold = { key: this.selectionSent, until: Infinity, epoch: epoch.sequence }; this.selectionFailure = false; this.selectionWithheld = undefined }
    if (['click', 'focus', 'blur'].includes(action.kind)) this.clearFocusHold()
    const target = 'node_id' in action && action.node_id ? this.dom.get(action.node_id) : undefined
    this.queue.push({ action, epoch, serial: ++this.enqueued, resetSerial: this.resetSerial, ...(region ? { region } : {}), ...(localEchoId ? { localEchoId } : {}), ...(onReply ? { onReply } : {}), ...(pickedHoldId ? { pickedHoldId } : {}), ...(optionHoldId ? { optionHoldId } : {}), ...(checkedEchoIds?.length ? { checkedEchoIds } : {}), ...(target?.nodeType === 1 && ['click', 'focus', 'blur', 'set', 'text'].includes(action.kind) ? { aim: aimOf(target as Element, action.kind === 'click' ? this.pressed : undefined, this.doc) } : {}) }); this.pressed = undefined; if (!pointerOnly(action)) this.pendingInputs++
    if (action.kind === 'scroll_to' && action.node_id === null) this.rootScrollExpected = this.enqueued
    this.queueWake?.(); void this.pump()
  }
  private editingHostOf(node: Node | null | undefined): HTMLElement | null {
    const editableAttr = (el: Element): boolean => {
      const ce = el.getAttribute?.('contenteditable')
      if (ce == null) return false
      const v = ce.trim().toLowerCase()
      return v === '' || v === 'true' || v === 'plaintext-only'
    }
    const editableSlot = (slot: HTMLSlotElement | null | undefined): Element | null =>
      slot && ((slot as HTMLElement).isContentEditable || editableAttr(slot)) ? slot : null
    let cur: Element | null = node?.nodeType === 1
      ? node as Element
      : editableSlot((node as Text | null)?.assignedSlot) ?? node?.parentElement ?? null
    let host: HTMLElement | null = null
    for (let depth = 0; cur && depth < 128; depth++) {
      const ce = cur.getAttribute?.('contenteditable')?.trim().toLowerCase()
      if ((cur as HTMLElement).isContentEditable || ce === '' || ce === 'true' || ce === 'plaintext-only') host = cur as HTMLElement
      else if (ce === 'false' || host) break
      cur = editableSlot(cur.assignedSlot) ?? cur.parentElement
    }
    return host
  }
  private syncContextEditSelection(targetNodeId?: string): void {
    const target = targetNodeId ? this.dom.get(targetNodeId) as Element | undefined : undefined
    const active = this.active()
    if (target && (target.localName === 'input' || target.localName === 'textarea')) {
      if (active === target) this.syncRange()
      return
    }
    if (active && (active.localName === 'input' || active.localName === 'textarea')) {
      this.syncRange()
      return
    }
    const selDoc = (target ?? active)?.ownerDocument ?? this.selectionDoc ?? this.doc
    if (target) {
      const targetHost = this.editingHostOf(target)
      const sel = selDoc?.getSelection() as (Selection & { getComposedRanges?: (opts?: { shadowRoots?: ShadowRoot[] }) => Array<{ startContainer: Node; endContainer: Node; collapsed: boolean }> }) | null
      if (!targetHost || !sel) return
      let a: Node | null = sel.anchorNode, b: Node | null = sel.focusNode
      if (sel.isCollapsed && typeof sel.getComposedRanges === 'function') {
        const shadowRoots = this.openShadowRoots(selDoc)
        const r = shadowRoots.length ? sel.getComposedRanges({ shadowRoots })[0] : undefined
        if (!r || r.collapsed) return
        a = r.startContainer; b = r.endContainer
      }
      if (this.editingHostOf(a) !== targetHost || this.editingHostOf(b) !== targetHost) return
    }
    this.syncSelection(selDoc, true)
  }
  /** Row 662: insert text from the Room Browser context menu Paste action, focusing the target control if needed. */
  pasteText(text: string, targetNodeId?: string): void {
    if (this.disposed || !text) return
    const target = targetNodeId ? this.dom.get(targetNodeId) : undefined
    const wasActive = target?.nodeType === 1 && this.active() === target
    if (target?.nodeType === 1 && targetNodeId && this.records.get(targetNodeId)?.kind === 'element') {
      if (!wasActive) (target as HTMLElement).focus?.({ preventScroll: true })
      if (this.focusSent !== targetNodeId) {
        this.focusSent = targetNodeId
        this.enqueue({ kind: 'focus', node_id: targetNodeId })
      }
      const field = target as HTMLInputElement
      if (wasActive || (typeof field.selectionStart === 'number' && typeof field.selectionEnd === 'number' && field.selectionStart !== field.selectionEnd)) {
        this.syncRange(true, field)
      } else if (typeof field.selectionStart === 'number' && typeof field.selectionEnd === 'number') {
        this.ranges.set(field, this.rangeOf(field))
      }
    } else {
      this.syncRange()
    }
    this.syncContextEditSelection(targetNodeId)
    // The pasted text shows at once in the control it goes to (c#1369), one pending reply per chunk.
    const chunks = this.textChunks(text), active = this.active()
    const pasteTarget = targetNodeId ? this.dom.get(targetNodeId) : active
    const echoed = pasteTarget && pasteTarget === active && chunks.length ? this.applyLocalTextEcho(active, text, chunks.length) : undefined
    if (!echoed) this.supersedeLocalEcho()
    for (const chunk of chunks) this.enqueue({ kind: 'text', text: chunk }, echoed)
  }
  /** Row 662: delete the active selection for the Room Browser context menu Cut action. */
  deleteSelection(): void {
    if (this.disposed) return
    this.syncContextEditSelection()
    const echoed = this.applyLocalTextEcho(this.active(), '')
    if (!echoed) this.supersedeLocalEcho()
    this.enqueue({ kind: 'key', key: 'Delete' }, echoed)
  }
  /** Row 662: select all text in the right-clicked or active text control/editing host, else the clicked document, and sync the range to the kernel. */
  selectAll(targetNodeId?: string): void {
    if (this.disposed || !this.doc) return
    const selectableTextControl = (node: Node | null | undefined): HTMLInputElement | HTMLTextAreaElement | null => {
      if (!node || node.nodeType !== 1) return null
      const el = node as Element
      if (el.localName === 'textarea') return el as HTMLTextAreaElement
      if (el.localName === 'input') {
        const input = el as HTMLInputElement
        const type = (input.type || 'text').toLowerCase()
        if (['text', 'search', 'url', 'email', 'tel', 'password'].includes(type) && typeof input.select === 'function') return input
      }
      return null
    }
    const editingHostOf = (node: Node | null | undefined): HTMLElement | null => {
      let cur: Element | null = node?.nodeType === 1 ? node as Element : node?.parentElement ?? null
      let host: HTMLElement | null = null
      for (let depth = 0; cur && depth < 512; depth++) {
        const attr = cur.getAttribute?.('contenteditable')
        if (attr !== null && attr !== undefined && attr.trim().toLowerCase() === 'false') return host
        const html = cur as HTMLElement
        const editable = html.isContentEditable || (attr !== null && attr !== undefined && attr.trim().toLowerCase() !== 'false')
        if (editable) host = html
        else if (host) break
        cur = cur.assignedSlot ?? cur.parentElement ?? ((cur.getRootNode?.() as ShadowRoot | undefined)?.host ?? null)
      }
      return host
    }
    const focusTarget = (el: HTMLElement, explicitId?: string) => {
      if (this.active() !== el) {
        el.focus({ preventScroll: true })
      }
      const id = explicitId ?? this.ids.get(el)
      if (id && this.focusSent !== id && this.records.get(id)?.kind === 'element') {
        this.focusSent = id
        this.enqueue({ kind: 'focus', node_id: id })
      }
    }
    const collectTexts = (root: Node, out: Array<{ id: string; node: Text }>, depth = 0): void => {
      if (depth > 512) return
      if (root.nodeType === 1) {
        const el = root as Element
        const id = this.ids.get(el)
        if (id && this.records.get(id)?.kind === 'mask') return
        if (el.localName === 'style' || el.localName === 'script') return
        if (el.shadowRoot && this.ids.has(el.shadowRoot)) { collectTexts(el.shadowRoot, out, depth + 1); return }
        if (el.localName === 'slot') {
          const assigned = (el as HTMLSlotElement).assignedNodes?.()
          if (assigned && assigned.length) { for (const child of assigned) collectTexts(child, out, depth + 1); return }
        }
      } else if (root.nodeType === 3) {
        const id = this.ids.get(root)
        if (id && this.records.get(id)?.kind === 'text' && (root as Text).data.length > 0) out.push({ id, node: root as Text })
        return
      }
      for (const child of Array.from(root.childNodes)) collectTexts(child, out, depth + 1)
    }
    const selectContainer = (target: Node, doc: Document): void => {
      const selection = doc.getSelection?.()
      if (!selection) return
      const texts: Array<{ id: string; node: Text }> = []
      collectTexts(target, texts)
      const inShadow = (target.getRootNode?.() as Node | undefined)?.nodeType === 11
      if (inShadow && texts.length > 0 && typeof selection.setBaseAndExtent === 'function') {
        try { selection.setBaseAndExtent(texts[0]!.node, 0, texts.at(-1)!.node, texts.at(-1)!.node.length) } catch { /* shadow selection unsupported */ }
      } else {
        const range = doc.createRange()
        range.selectNodeContents(target)
        selection.removeAllRanges()
        selection.addRange(range)
      }
      if (!inShadow && this.selectedText(doc)) {
        this.selectionSent = ''
        this.syncSelection(doc)
        return
      }
      if (texts.length > 0) {
        const first = texts[0]!, last = texts.at(-1)!
        const action: Mirror2Input = { kind: 'selection', anchor_id: first.id, anchor_offset: 0, focus_id: last.id, focus_offset: last.node.length }
        this.selectionDoc = doc
        this.enqueue(action)
      }
    }
    // Chrome focuses a text control or editing host on right-click, so its "Select all" selects that target's text.
    const clicked = targetNodeId ? this.dom.get(targetNodeId) : undefined
    const clickedField = selectableTextControl(clicked)
    if (clickedField) {
      focusTarget(clickedField, targetNodeId)
      clickedField.select()
      this.syncRange(true, clickedField as HTMLInputElement, false, true)
      return
    }
    const clickedHost = editingHostOf(clicked)
    if (clickedHost) {
      focusTarget(clickedHost, this.ids.get(clickedHost) ?? targetNodeId)
      selectContainer(clickedHost, clickedHost.ownerDocument ?? this.doc)
      return
    }
    const active = this.active()
    const activeField = !clicked ? selectableTextControl(active) : null
    if (activeField) {
      activeField.select()
      this.syncRange(true, activeField as HTMLInputElement, false, true)
      return
    }
    const doc = clicked?.ownerDocument ?? this.selectionDoc ?? this.doc
    const activeHost = !clicked ? editingHostOf(active) : null
    const target = activeHost ?? doc.body
    if (target) {
      if (!activeHost && this.kept.size > 0) {
        this.pendingSelectAll = { doc, targetId: targetNodeId }
        this.requestFullMirror()
      }
      selectContainer(target, doc)
    }
  }
  // Rust bounds UTF-8 bytes; never split a code point across ordered actions.
  private textChunks(text: string): string[] {
    const chunks: string[] = []
    let at = 0, end = 0, bytes = 0
    for (const point of text) {
      const code = point.codePointAt(0)!
      const size = code <= 0x7f ? 1 : code <= 0x7ff ? 2 : code <= 0xffff ? 3 : 4
      if (bytes + size > TEXT_LIMIT) { chunks.push(text.slice(at, end)); at = end; bytes = 0 }
      end += point.length; bytes += size
    }
    if (end > at) chunks.push(text.slice(at, end))
    return chunks
  }
  private enqueueText(text: string, localEchoId?: string): void {
    for (const chunk of this.textChunks(text)) this.enqueue({ kind: 'text', text: chunk }, localEchoId)
  }
  private async pump(): Promise<void> {
    if (this.sending) return
    this.sending = true
    try {
      while (this.queue.length && !this.disposed) {
        const move = this.queue[0] !== undefined && pointerOnly(this.queue[0].action)
        const isScrollTo = this.queue[0]?.action.kind === 'scroll_to'
        // B3: a move waits for the previous move's reply only while nothing follows it; an input queued behind it sends it at once.
        if (move && this.moveReplies.size && this.queue.length === 1) { await Promise.race([...this.moveReplies, new Promise<void>(resolve => { this.queueWake = resolve })]); this.queueWake = undefined; continue }
        // Periodic local scroll_to syncs keep at most 1 in flight so a handoff scroll_to + wheel/click/key behind it dispatches immediately.
        if (isScrollTo) {
          const urgent = this.queue.some(entry => entry.action.kind !== 'scroll_to' && !pointerOnly(entry.action))
          if (!urgent && this.scrollToReplies.size >= 1) { await Promise.race([...this.scrollToReplies, new Promise<void>(resolve => { this.queueWake = resolve })]); this.queueWake = undefined; continue }
          if (urgent && this.scrollToReplies.size >= 2) { await Promise.race(this.scrollToReplies); continue }
        }
        if (!move && !isScrollTo && this.inputReplies.size >= 2) { await Promise.race(this.inputReplies); continue }
        const head = this.queue[0]
        // An edit without a target goes to whatever the kernel has focused, so it waits for the outcome of the click, focus
        // or range written before it (the queue may change meanwhile: look again).
        if (head && unaddressed(head.action) && this.focusOutcomes.size) { await Promise.all(this.focusOutcomes.keys()); continue }
        // A drag uses direct viewport coordinates (`op: 'input'`), outside `mirror_input` ordering: wait for any
        // in-flight `scroll_to` to finish on the kernel so the dragged widget stands at the expected viewport point.
        if (head?.action.kind === 'drag' && this.scrollToReplies.size) { await Promise.all(this.scrollToReplies); continue }
        const next = this.queue.shift(); if (!next || this.disposed) break
        // A scroll has no dependents: it leaves behind the writes before it (a position the viewer settled is not taken back
        // by a step it preceded) and does not wait for its reply; its refusal is the region's own failure.
        if (next.region && next.action.kind === 'scroll') { void next.region().catch(() => {}); this.pendingInputs = Math.max(0, this.pendingInputs - 1); this.progressed(); continue }
        if (unaddressed(next.action) && this.focusBoundary && next.serial <= this.focusBoundary.refusedThrough) {
          if (next.localEchoId && this.localEcho?.id === next.localEchoId) this.clearLocalEcho(true)
          if (next.checkedEchoIds) for (const cid of next.checkedEchoIds) this.clearCheckedHold(cid, true)
          this.pendingInputs = Math.max(0, this.pendingInputs - 1); this.onInputDropped?.('focus_refused'); this.settleFocus(); this.progressed(); continue
        }
        const before = this.kernelFocus
        const boundary: FocusBoundary | undefined = FOCUS_STEPS.includes(next.action.kind) ? this.focusBoundary = { refusedThrough: 0 } : undefined
        let countedRootScrollAck = false
        if (next.action.kind === 'scroll_to') {
          this.scrollReplies.add(next)
          if (next.action.node_id === null) {
            this.rootScrollReplies.add(next)
            if (next.resetSerial === this.resetSerial && this.kernelScrollAck !== null) {
              this.rootScrollAckExpected = Math.max(this.rootScrollAckExpected, this.kernelScrollAck) + 1
              countedRootScrollAck = true
            }
          }
        }
        let written = () => {}
        const sent = new Promise<void>(resolve => { written = resolve })
        // preserve actual write order, including asynchronous
        // encryption/admission. The kernel has ordered this viewer's input since
        // protocol516 (v2 requires517). Legacy transports release only on reply.
        let echoFailed = false
        const replied:Promise<void> = Promise.resolve().then(() => {
          if (!this.disposed) return this.deliver(next, written)
        }).then(reply => { if (!this.disposed && next.resetSerial === this.resetSerial) { this.holdFocus(next.action, before, this.focusBoundary !== boundary || this.queue.some(later => FOCUS_STEPS.includes(later.action.kind)) ? undefined : reply); if (next.action.kind === 'selection' && this.selectionHold?.key === JSON.stringify(next.action) && this.selectionHold.epoch === next.epoch.sequence && next.epoch.document_id === this.documentId) this.selectionHold.until = this.sequence + CREDIT_WINDOW; next.onReply?.(reply) } })
          .catch(error => { echoFailed = true; if (next.resetSerial === this.resetSerial && next.action.kind === 'selection' && this.selectionHold?.key === JSON.stringify(next.action) && this.selectionHold.epoch === next.epoch.sequence && next.epoch.document_id === this.documentId) { this.selectionFailure = true; this.selectionHold = null; this.selectionSent = '' } if (boundary) { boundary.refusedThrough = this.enqueued; boundary.error = error } if (!this.disposed) this.frame.dataset.mirrorRefusals = String(Number(this.frame.dataset.mirrorRefusals ?? 0) + 1) })
          .finally(() => {
            if (next.localEchoId && this.localEcho?.id === next.localEchoId) {
              if (echoFailed) this.clearLocalEcho(true)
              else {
                this.localEcho.pending = Math.max(0, this.localEcho.pending - 1)
                if (this.localEcho.pending === 0) {
                  if (this.localEcho.superseded) this.clearLocalEcho(true)
                  else this.scheduleLocalEchoReconcile(180)
                }
              }
            }
            if (next.checkedEchoIds) {
              for (const cid of next.checkedEchoIds) {
                const hold = this.checkedHolds.get(cid)
                if (!hold) continue
                if (echoFailed) this.clearCheckedHold(cid, true)
                else {
                  hold.pending = Math.max(0, hold.pending - 1)
                  if (hold.pending === 0) {
                    if (this.records.get(cid)?.form?.checked === hold.expected) this.clearCheckedHold(cid, false)
                    else {
                      if (hold.timer !== undefined) clearTimeout(hold.timer)
                      hold.timer = setTimeout(() => { if (this.checkedHolds.get(cid) === hold) this.clearCheckedHold(cid, true) }, 180)
                    }
                  }
                }
              }
            }
            if (next.optionHoldId && next.resetSerial === this.resetSerial) {
              const hold = this.optionHolds.get(next.optionHoldId)
              if (hold) {
                hold.pending = Math.max(0, hold.pending - 1)
                if (echoFailed && hold.pending === 0) this.clearOptionHold(next.optionHoldId, true)
                else if (hold.pending === 0) this.scheduleOptionReconcile(next.optionHoldId, 180)
              }
            }
            if (next.pickedHoldId && next.resetSerial === this.resetSerial) {
              const hold = this.pickedHolds.get(next.pickedHoldId)
              if (hold) {
                hold.pending = Math.max(0, hold.pending - 1)
                if (echoFailed && hold.pending === 0) this.clearPickedHold(next.pickedHoldId, true)
                else if (hold.pending === 0) this.schedulePickedReconcile(next.pickedHoldId, 180)
              }
            }
            if (next.resetSerial === this.resetSerial && next.action.kind === 'set' && next.action.value !== undefined) {
              // c#1351: a refused set goes back to the kernel's authoritative form at once.
              if (echoFailed) this.refusePickedHold(next.action.node_id)
              else this.settlePickedHold(next.action.node_id)
            }
            this.inputReplies.delete(replied); this.scrollToReplies.delete(replied); this.moveReplies.delete(replied); this.focusOutcomes.delete(replied); this.rootScrollReplies.delete(next)
            const scrollDone = this.scrollReplies.delete(next)
            if (next.action.kind === 'scroll_to') {
              const target = next.action.node_id === null ? this.doc : this.dom.get(next.action.node_id)
              if (echoFailed && target) this.scrollSentByTarget.delete(target)
            }
            if (next.action.kind === 'scroll_to' && next.action.node_id === null) {
              if (!echoFailed) this.rootScrollIncluded = Math.max(this.rootScrollIncluded, next.serial)
              else {
                if (next.serial === this.rootScrollExpected) this.rootScrollExpected = 0 // it never arrives: the kernel's position counts
                if (next.serial === this.resetScrollAckSerial) {
                  let remaining = this.rootScrollIncluded
                  for (const q of this.rootScrollReplies) if (q.resetSerial !== this.resetSerial) remaining = Math.max(remaining, q.serial)
                  for (const q of this.queue) if (q.action.kind === 'scroll_to' && q.action.node_id === null && q.resetSerial !== this.resetSerial) remaining = Math.max(remaining, q.serial)
                  this.resetScrollAckSerial = remaining
                }
                if (countedRootScrollAck && next.resetSerial === this.resetSerial) this.rootScrollAckExpected = Math.max(this.kernelScrollAck ?? 0, this.rootScrollAckExpected - 1)
              }
            }
            if (scrollDone && next.epoch.document_id === this.documentId && this.scrollCooldownSuppressed) {
              if (!this.scrollPendingForDoc()) { this.clearScrollOwnership(); this.flushDeferredScrolls() }
            } else if (scrollDone && next.epoch.document_id === this.documentId) {
              const now = performance.now()
              this.scrollAnsweredAt = now
              if (next.action.kind === 'scroll_to') {
                const target = next.action.node_id === null ? this.doc : this.dom.get(next.action.node_id)
                if (target) this.scrollAnsweredByTarget.set(target, now)
              }
              this.scheduleDeferredScrollFlush()
            }
            if (!move) this.pendingInputs = Math.max(0, this.pendingInputs - 1)
            written(); this.settleFocus(); this.progressed(); if (scrollDone && !this.scrollSyncPending()) this.regionSlots?.scrollSynced?.()
          })
        ;(move ? this.moveReplies : next.action.kind === 'scroll_to' ? this.scrollToReplies : this.inputReplies).add(replied); this.progressed()
        if (boundary) this.focusOutcomes.set(replied, boundary)
        await (next.action.kind === 'drag' ? replied : sent)
      }
    } finally { this.sending = false; this.settleFocus() }
  }
  // A stale refusal waits for the copy to move on (a newer applied packet), then sends once more to the re-aimed target.
  // Later inputs wait behind it, so typed keys keep their order. Wheel and selection are not worth a late repeat.
  onInputDropped: ((why: string) => void) | undefined
  private pressed: readonly [number, number] | undefined // the screen point of the click being queued
  private retrying: Promise<unknown> = Promise.resolve()
  private staleWaitMs = 10_000 // how long a refused input waits for the copy of the kernel's newer document
  private appliedWaiters = new Set<() => void>()
  // Retryable inputs between their write and their outcome (a stale refusal may still come back and send them again).
  private flight = new Set<{ resetSerial: number; settled: Promise<unknown> }>()
  private async deliver(next: { resetSerial: number; action: Mirror2Input; epoch: { sequence: number; document_id: string }; aim?: Aim; region?: Mirror2RegionSend }, written: () => void): Promise<unknown> {
    // A region click is the display transport's own input: its receipt orders the edits behind it, and a refusal is final.
    if (next.region) { const sent = next.region(); written(); return sent }
    // An input written under the newer copy never overtakes one of the older copy that may still be refused and sent again.
    while (true) {
      const older = [...this.flight].filter(entry => entry.resetSerial < next.resetSerial)
      if (!older.length) break
      await Promise.all(older.map(entry => entry.settled))
    }
    await this.retrying
    const retryable = ['click', 'focus', 'blur', 'set', 'text', 'key'].includes(next.action.kind), entry = { resetSerial: next.resetSerial, settled: undefined as unknown as Promise<unknown> }
    const run = this.attempt(next, written)
    if (retryable) { entry.settled = run.catch(() => {}); this.flight.add(entry); void entry.settled.then(() => this.flight.delete(entry)) }
    return run
  }
  private async attempt(next: { resetSerial: number; action: Mirror2Input; epoch: { sequence: number; document_id: string }; aim?: Aim }, written: () => void): Promise<unknown> {
    try { return await this.send(next.action, next.epoch, written, false) } catch (error) {
      if (!(error instanceof Mirror2InputStale) || this.disposed) throw error
      const again = this.retrying.then(async () => {
        if (!['click', 'focus', 'blur', 'set', 'text', 'key'].includes(next.action.kind)) throw error
        let seenSeq = next.epoch.sequence
        let lastError: unknown = error
        const maxRetries = 4
        for (let attempt = 1; attempt <= maxRetries; attempt++) {
          await new Promise<void>(resolve => { const done = () => { clearTimeout(timer); this.appliedWaiters.delete(done); resolve() }, timer = setTimeout(done, this.staleWaitMs); this.appliedWaiters.add(done); if (this.sequence > seenSeq) done() })
          if (this.disposed) throw lastError
          // Nothing newer was applied (the kernel's copy is not on its way): a repeat would be refused the same way.
          if (this.sequence <= seenSeq) { this.onInputDropped?.('no_newer_copy'); throw lastError }
          const epoch = { sequence: this.sequence, document_id: this.documentId }
          seenSeq = epoch.sequence
          let action = next.action
          if (!staysOnSite(next.epoch.document_id, epoch.document_id)) { this.onInputDropped?.('other_site'); throw lastError }
          // A click is aimed at what the person saw: nothing proves a look-alike in another document is that link,
          // except when the new document is a reload/re-open of the exact same page URL (Row 1840) and the target was unique in both documents.
          // When a click on a text field waited across a same-site page change, focus that field without pressing it so typing behind it still lands there.
          const sameDoc = next.epoch.document_id === epoch.document_id
          const sameUrlReload = !sameDoc && samePageUrl(next.epoch.document_id, epoch.document_id)
          const crossDocumentClick = Boolean(next.aim && next.action.kind === 'click' && !sameDoc && !sameUrlReload)
          if (next.aim) {
            const target = this.doc ? reaim(this.doc, next.aim, action.kind === 'click', sameUrlReload && action.kind === 'click') : 'gone', id = typeof target === 'string' ? undefined : this.ids.get(target.element)
            if (crossDocumentClick) {
              if (typeof target === 'string' || !id || !isTextEditableTarget(target.element)) { this.onInputDropped?.('document'); throw lastError }
              action = { kind: 'focus', node_id: id }
            } else {
              if (typeof target === 'string' || !id) { this.onInputDropped?.(`${typeof target === 'string' ? target : 'unmapped'}_${next.aim.tag.replace(/[^a-z]/g, '')}${next.aim.anchor ? '_in_' + next.aim.anchor.tag.replace(/[^a-z]/g, '') : ''}`); throw lastError } // the target is gone or ambiguous: the input ends here, unreported
              action = { ...action, node_id: id, ...(target.x === undefined ? {} : { x: target.x, y: target.y }) } as Mirror2Input
            }
          } // a key or text without a target goes to the focus of the document the kernel has now, as typing ahead of a reload does natively
          try { return await this.send(action, epoch, undefined, attempt === maxRetries) } catch (retryError) {
            if (!(retryError instanceof Mirror2InputStale) || this.disposed) throw retryError
            lastError = retryError
          }
        }
        throw lastError
      })
      this.retrying = again.catch(() => {})
      return again
    }
  }
  private progressed(): void { for (const wake of this.progressWaiters.splice(0)) wake() }
  // Notes captures the kernel's range after every released
  // selection input has replied, including work still waiting in the write queue.
  async settleInput(): Promise<void> {
    const documentId=this.documentId
    // selectionchange is asynchronous: Notes can be clicked before the final
    // release endpoint has emitted its event. Sample it before awaiting receipts.
    this.syncSelection(this.selectionDoc ?? this.doc)
    while (this.pendingInputs && !this.disposed) await (this.inputReplies.size || this.scrollToReplies.size ? Promise.all([...this.inputReplies, ...this.scrollToReplies]) : new Promise<void>(resolve => this.progressWaiters.push(resolve)))
    if (this.disposed) throw Error('mirror closed')
    if(this.documentId!==documentId)throw Error('mirror document changed')
    if (!this.selectedText(this.selectionDoc ?? this.doc)) this.selectionFailure = false
    if(this.selectionFailure)throw Error('mirror selection refused')
  }
  private clearFocusHold(): void {
    if (this.focusHold?.timer !== undefined) clearTimeout(this.focusHold.timer)
    this.focusHold = null
  }
  private applySelection(s: Mirror2Packet['selection'], selectionKey: string): void {
    const a = s && this.dom.get(s.anchor_id), b = s && this.dom.get(s.focus_id)
    const valid = Boolean(s && a && b && a.isConnected && b.isConnected && a.ownerDocument === b.ownerDocument
      && (a.nodeType !== 3 || s.anchor_offset >= 0 && s.anchor_offset <= (a as Text).length)
      && (b.nodeType !== 3 || s.focus_offset >= 0 && s.focus_offset <= (b as Text).length))
    const doc = valid ? a!.ownerDocument : null
    const wasApplying = this.applying
    this.applying = true
    try {
      // Once the local hold expires, the kernel's selection is authoritative,
      // including a cleared range. A focused editing control keeps its own
      // range because removeAllRanges would collapse its active selection.
      if (this.selectionDoc && this.selectionDoc !== doc && !this.editing(this.selectionDoc)) this.selectionDoc.getSelection()?.removeAllRanges()
      this.selectionSent = selectionKey
      if (doc) doc.getSelection()?.setBaseAndExtent(a!, s!.anchor_offset, b!, s!.focus_offset)
      this.selectionDoc = doc
    } finally { this.applying = wasApplying }
  }
  private settleFocus(): void {
    if (this.pendingInputs || this.disposed || this.pointerDown || this.pointerFocus || this.focusHold) return
    const withheldFocus = this.focusWithheld; this.focusWithheld = undefined
    const withheldSelection = this.selectionWithheld; this.selectionWithheld = undefined
    if (withheldFocus !== undefined) this.takeFocus(withheldFocus)
    if (withheldSelection !== undefined && !this.selectionHold) this.applySelection(withheldSelection.selection, withheldSelection.key)
  }
  /** `reply` is the kernel's answer to the viewer's newest focus step; undefined when a newer one is on its way, whose
   *  answer is the one that says where the focus is. */
  private holdFocus(action: Mirror2Input, before: string | null, reply?: unknown): void {
    if (!FOCUS_STEPS.includes(action.kind)) return
    const active = this.active(), id = active && active !== active.ownerDocument.body && active !== active.ownerDocument.documentElement ? this.ids.get(active) : undefined
    const answered = !!reply && typeof reply === 'object' && Object.hasOwn(reply, 'mirror_focused')
    if (answered) {
      // The kernel named the page's focused node after this step. When focus moved on or stayed elsewhere (a button returning
      // focus, a form refusing it), the viewer follows at once instead of waiting for a timer.
      const raw = (reply as { mirror_focused?: unknown }).mirror_focused
      const actual = typeof raw === 'string' ? raw : null
      if (actual !== (id ?? null)) {
        this.clearFocusHold()
        this.kernelFocus = actual
        this.focusWithheld = actual
        return
      }
      // An older packet's focus: the kernel just confirmed the viewer's. A packet that already names this field is taken as
      // before, with its focus ring and caret; without it the caret would travel once more before the next text.
      if (this.focusWithheld !== actual) this.focusWithheld = undefined
    } else if (this.kernelFocus !== before) return // a packet since the input was sent already moved the kernel's focus: nothing to hold
    if (id && id !== this.kernelFocus && this.records.get(id)?.kind === 'element') {
      this.clearFocusHold()
      const hold: { id: string; previous: string | null; until: number; timer?: ReturnType<typeof setTimeout> } = {
        id,
        previous: this.kernelFocus,
        until: this.sequence + CREDIT_WINDOW,
      }
      hold.timer = setTimeout(() => {
        if (this.disposed || this.focusHold !== hold) return
        this.focusHold = null
        if (this.focusWithheld === undefined) this.focusWithheld = this.kernelFocus
        this.settleFocus()
      }, answered ? CONFIRMED_FOCUS_HOLD_MS : FOCUS_HOLD_MS)
      this.focusHold = hold
    }
  }
  // The kernel's focus in the viewer: the viewer page's own control outside the mirror keeps its focus.
  private syncGutters(): void {
    this.guttersStale = false
    for (const doc of [this.doc, ...[...this.frameDocuments].map(id => this.dom.get(id) as Document | undefined)]) {
      if (doc?.nodeType === 9) applyScrollbarRoom(doc, this.gutters.get(this.ids.get(doc) ?? '') ?? NO_GUTTER, doc === this.doc ? this.frame : undefined)
    }
  }
  private takeFocus(id: string | null): void {
    if (!this.interactive) return
    this.focusElement(id)
  }
  private focusElement(id: string | null): void {
    const parentDoc = this.frame.ownerDocument
    const outside = parentDoc?.activeElement
    const promptDictating = typeof parentDoc?.querySelector === 'function' && Boolean(parentDoc.querySelector('[data-prompt-bar][data-dictating="true"]'))
    const elsewhere = promptDictating || (!!outside && outside !== this.frame && outside !== parentDoc?.body)
    const focused = id && !elsewhere ? this.dom.get(id) as HTMLElement | undefined : undefined, active = this.active() as HTMLElement | null
    this.focusSent = id
    // The copy draws a focus ring only where the page does: a script focus() alone would draw one after a mouse press.
    // Focusing the focused element again changes nothing, so a ring that turns on or off takes a blur first.
    // (TypeScript's DOM types do not name FocusOptions.focusVisible yet; Chrome, Firefox and Safari take it.)
    const ring = this.kernelFocusVisible
    if (focused && active === focused && focused.matches(':focus-visible') !== ring) focused.blur()
    // A control built while detached could not take its caret: restore it once focused.
    if (focused && this.active() !== focused) { focused.focus?.({ preventScroll: true, focusVisible: ring } as FocusOptions); const form = this.records.get(id!)?.form; if (form) this.caret(focused as HTMLInputElement, form) }
    // The kernel's focus left (blur, a protected field): the viewer's control blurs too.
    else if (!id && !elsewhere && active && this.ids.has(active) && active !== active.ownerDocument.body && active !== active.ownerDocument.documentElement) active.blur()
  }
  // A text control's own range (select-all, a drag inside it) reaches the kernel
  // before the key or text that replaces it; ranges it already has are not resent.
  private ranges = new WeakMap<Element, string>()
  private editableCaretDoc: Document | null = null
  private editableCaretTimer: ReturnType<typeof setTimeout> | undefined
  private clearEditableCaret(): void {
    this.editableCaretDoc = null
    if (this.editableCaretTimer !== undefined) { clearTimeout(this.editableCaretTimer); this.editableCaretTimer = undefined }
  }
  private markEditableCaret(doc: Document): void {
    this.editableCaretDoc = doc
    if (this.editableCaretTimer !== undefined) clearTimeout(this.editableCaretTimer)
    this.editableCaretTimer = setTimeout(() => {
      this.editableCaretTimer = undefined
      const pending = this.editableCaretDoc; this.editableCaretDoc = null
      if (pending && !this.disposed) this.syncEditableCaret(pending)
    }, 0)
  }
  private flushEditableCaret(): void {
    const pending = this.editableCaretDoc
    this.clearEditableCaret()
    if (pending && !this.disposed) this.syncEditableCaret(pending)
  }
  private rangeSyncTimer: ReturnType<typeof setTimeout> | undefined
  private rangeSyncField: HTMLInputElement | null = null
  private rangeHold: { id: string; expectedStart: number; expectedEnd: number; stale: Set<string>; until: number } | null = null
  // Row 1331: mobile Chrome's touch-selection controller synthesizes a contextmenu event (button -1, pointerType "mouse")
  // synchronously inside Ctrl+A / Meta+A's default action when the focused field was tapped via touch.
  private selectAllContextMenuTimer: ReturnType<typeof setTimeout> | undefined
  private suppressSelectAllContextMenu = false
  private clearSelectAllContextMenuSuppression(): void {
    this.suppressSelectAllContextMenu = false
    if (this.selectAllContextMenuTimer !== undefined) { clearTimeout(this.selectAllContextMenuTimer); this.selectAllContextMenuTimer = undefined }
  }
  private markSelectAllContextMenuSuppression(): void {
    this.suppressSelectAllContextMenu = true
    if (this.selectAllContextMenuTimer !== undefined) clearTimeout(this.selectAllContextMenuTimer)
    this.selectAllContextMenuTimer = setTimeout(() => { this.selectAllContextMenuTimer = undefined; this.suppressSelectAllContextMenu = false }, 0)
  }
  private rangeOf(field: HTMLInputElement): string { return `${field.selectionStart},${field.selectionEnd},${field.selectionDirection}` }
  private clearRangeSync(): void {
    if (this.rangeSyncTimer !== undefined) { clearTimeout(this.rangeSyncTimer); this.rangeSyncTimer = undefined }
    this.rangeSyncField = null
    this.rangeHold = null
  }
  private markRangeSync(field: HTMLInputElement): void {
    const id = this.ids.get(field)
    if (!id || this.records.get(id)?.kind !== 'element') return
    this.rangeSyncField = field
    if (this.rangeSyncTimer !== undefined) clearTimeout(this.rangeSyncTimer)
    this.rangeSyncTimer = setTimeout(() => { this.rangeSyncTimer = undefined; this.flushRangeSync() }, 0)
  }
  private flushRangeSync(): void {
    if (this.rangeSyncTimer !== undefined) { clearTimeout(this.rangeSyncTimer); this.rangeSyncTimer = undefined }
    const field = this.rangeSyncField
    this.rangeSyncField = null
    if (!field || this.disposed || !field.isConnected) return
    this.syncRange(true, field, true)
  }
  // `force` resends a range the kernel already has (a context-menu Select all must reach it even when unchanged).
  private syncRange(send = true, target?: HTMLInputElement | null, hold = false, force = false): void {
    if (this.editableCaretDoc) { if (send) this.flushEditableCaret(); else this.clearEditableCaret() }
    const field = target ?? (this.active() as HTMLInputElement | null), id = field ? this.ids.get(field) : undefined
    if (!field || !id || this.records.get(id)?.kind !== 'element' || !['input', 'textarea'].includes(field.localName) || field.selectionStart === null || field.selectionEnd === null || (!force && this.ranges.get(field) === this.rangeOf(field))) return
    const prev = this.ranges.get(field)
    const hadRange = prev !== undefined
    this.ranges.set(field, this.rangeOf(field))
    // An empty control has only one possible caret position (0,0); skip the extra round trip before the first keystroke.
    if (!send || (!force && !hadRange && field.value === '' && field.selectionStart === 0 && field.selectionEnd === 0)) return
    const [anchor, focus] = field.selectionDirection === 'backward' ? [field.selectionEnd, field.selectionStart] : [field.selectionStart, field.selectionEnd]
    if (hold && prev) {
      const [ps, pe] = prev.split(',')
      const prevStart = Number(ps), prevEnd = Number(pe)
      if (Number.isInteger(prevStart) && Number.isInteger(prevEnd)) {
        const stale = this.rangeHold?.id === id ? this.rangeHold.stale : new Set<string>()
        stale.add(`${prevStart},${prevEnd}`)
        if (this.rangeHold?.id === id) stale.add(`${this.rangeHold.expectedStart},${this.rangeHold.expectedEnd}`)
        stale.delete(`${field.selectionStart},${field.selectionEnd}`)
        this.rangeHold = { id, expectedStart: field.selectionStart, expectedEnd: field.selectionEnd, stale, until: this.sequence + CREDIT_WINDOW }
      }
    }
    this.enqueue({ kind: 'selection', anchor_id: id, anchor_offset: anchor, focus_id: id, focus_offset: focus })
  }
  // Open shadow roots of a document: those the renderer attached (shadowRoots) and any other mirrored root (c#1294, c#1365).
  private docShadowRoots(doc: Document): ShadowRoot[] {
    const roots = new Set<ShadowRoot>(this.openShadowRoots(doc))
    for (const root of this.shadowRoots?.values() ?? []) if (root.ownerDocument === doc && root.host?.isConnected) roots.add(root)
    return [...roots]
  }
  private editableCaretAction(doc: Document | null): Mirror2Input | null {
    if (!doc) return null
    const active = this.active()
    if (!active || active.ownerDocument !== doc || !isEditableElement(active)) return null
    const selection = doc.getSelection()
    if (!selection || !selection.isCollapsed) return null
    let anchorNode: Node | null = selection.anchorNode, anchorOffset = selection.anchorOffset
    const root = active.getRootNode()
    const composedSelection = selection as Selection & { getComposedRanges?: (opts: { shadowRoots: ShadowRoot[] }) => Array<{ startContainer: Node; startOffset: number; endContainer: Node; endOffset: number }> }
    if (root.nodeType === 11 && typeof composedSelection.getComposedRanges === 'function') {
      const shadowRoots: ShadowRoot[] = []
      for (let r: Node | null = root; r?.nodeType === 11; r = (r as ShadowRoot).host?.getRootNode() ?? null) shadowRoots.push(r as ShadowRoot)
      const composed = composedSelection.getComposedRanges({ shadowRoots })[0]
      if (!composed || composed.startContainer !== composed.endContainer || composed.startOffset !== composed.endOffset) return null
      anchorNode = composed.startContainer; anchorOffset = composed.startOffset
    }
    if (!anchorNode?.isConnected || !active.contains(anchorNode)) return null
    const anchorEl = anchorNode.nodeType === 1 ? anchorNode as Element : anchorNode.parentElement
    if (!isEditableElement(anchorEl)) return null
    for (let cur: Node | null = anchorNode, depth = 0; cur && depth < 512; depth++) {
      const id = this.ids.get(cur)
      if (id && this.records.get(id)?.kind === 'mask') return null
      cur = (cur as Element | Text).assignedSlot ?? cur.parentNode ?? (cur.nodeType === 11 ? (cur as ShadowRoot).host : null)
    }
    if (anchorNode.nodeType === 3) {
      const id = this.ids.get(anchorNode)
      if (!id || this.records.get(id)?.kind !== 'text' || anchorOffset < 0 || anchorOffset > (anchorNode as Text).length) return null
      return { kind: 'selection', anchor_id: id, anchor_offset: anchorOffset, focus_id: id, focus_offset: anchorOffset }
    }
    if (anchorNode.nodeType !== 1) return null
    type FindTextResult = { id: string; node: Text } | 'stop' | null
    const findText = (node: Node, fromEnd: boolean): FindTextResult => {
      const id = this.ids.get(node)
      if (id && this.records.get(id)?.kind === 'mask') return 'stop'
      if (node.nodeType === 3) return id && this.records.get(id)?.kind === 'text' ? { id, node: node as Text } : null
      if (node.nodeType === 1) {
        const el = node as Element
        if (el.localName === 'br' || el.getAttribute('contenteditable')?.toLowerCase() === 'false') return 'stop'
      }
      const children = node.childNodes
      if (fromEnd) {
        for (let i = children.length - 1; i >= 0; i--) { const found = findText(children[i]!, true); if (found) return found }
      } else {
        for (let i = 0; i < children.length; i++) { const found = findText(children[i]!, false); if (found) return found }
      }
      return null
    }
    const children = anchorNode.childNodes, idx = Math.max(0, Math.min(anchorOffset, children.length))
    for (let i = idx; i < children.length; i++) {
      const found = findText(children[i]!, false)
      if (found === 'stop') break
      if (found) return { kind: 'selection', anchor_id: found.id, anchor_offset: 0, focus_id: found.id, focus_offset: 0 }
    }
    for (let i = idx - 1; i >= 0; i--) {
      const found = findText(children[i]!, true)
      if (found === 'stop') break
      if (found) return { kind: 'selection', anchor_id: found.id, anchor_offset: found.node.length, focus_id: found.id, focus_offset: found.node.length }
    }
    return null
  }
  private syncEditableCaret(doc: Document | null): void {
    const action = this.editableCaretAction(doc)
    if (!action) return
    this.selectionDoc = doc
    if (JSON.stringify(action) !== this.selectionSent) this.enqueue(action)
  }
  private selectedText(doc: Document | null): Mirror2Input | null {
    const selection = doc?.getSelection()
    if (!selection || !doc) return null
    const roots = this.docShadowRoots(doc)
    const composed = roots.length
      ? (selection as Selection & { getComposedRanges?: (opts?: { shadowRoots?: ShadowRoot[] }) => StaticRange[] }).getComposedRanges?.({ shadowRoots: roots })?.[0]
      : undefined
    if (composed && !composed.collapsed && composed.startContainer.isConnected && composed.endContainer.isConnected) {
      const startId = this.ids.get(composed.startContainer), endId = this.ids.get(composed.endContainer)
      if (startId && endId && this.records.get(startId)?.kind === 'text' && this.records.get(endId)?.kind === 'text') {
        return selection.direction === 'backward'
          ? { kind: 'selection', anchor_id: endId, anchor_offset: composed.endOffset, focus_id: startId, focus_offset: composed.startOffset }
          : { kind: 'selection', anchor_id: startId, anchor_offset: composed.startOffset, focus_id: endId, focus_offset: composed.endOffset }
      }
      return this.elementBoundSelection(doc, composed, selection.direction)
    }
    if (selection.isCollapsed || !selection.anchorNode?.isConnected || !selection.focusNode?.isConnected) return null
    const a = this.ids.get(selection.anchorNode), b = this.ids.get(selection.focusNode)
    if (!a || !b || this.records.get(a)?.kind !== 'text' || this.records.get(b)?.kind !== 'text') {
      return selection.rangeCount ? this.elementBoundSelection(doc, selection.getRangeAt(0), selection.direction) : null
    }
    return { kind: 'selection', anchor_id: a, anchor_offset: selection.anchorOffset, focus_id: b, focus_offset: selection.focusOffset }
  }
  // A triple click or Ctrl+A can end on an element boundary (in light or open shadow DOM): snap both ends to the text they enclose.
  private elementBoundSelection(doc: Document, range: AbstractRange, direction?: string): Mirror2Input | null {
    const root: Node | null = doc.documentElement ?? doc.body
    if (!root) return null
    const texts: Array<{ id: string; node: Text }> = []
    let state: 0 | 1 | 2 = 0
    const isMirroredHost = (node: Node): node is Element =>
      node.nodeType === 1 && !!(node as Element).shadowRoot && this.ids.has((node as Element).shadowRoot!)
    let partialHost: Element | null = null, includedHostChildren: Set<Node> | null = null, excludedHostChildren: Set<Node> | null = null
    if (isMirroredHost(range.startContainer) && range.startContainer === range.endContainer) {
      const len = range.startContainer.childNodes.length
      if (range.startOffset > 0 || range.endOffset < len) {
        partialHost = range.startContainer
        includedHostChildren = new Set(Array.from(partialHost.childNodes).slice(range.startOffset, range.endOffset))
      }
    } else {
      if (isMirroredHost(range.startContainer) && range.startOffset > 0 && range.startOffset < range.startContainer.childNodes.length) {
        partialHost = range.startContainer
        includedHostChildren = new Set(Array.from(partialHost.childNodes).slice(range.startOffset))
      }
      if (isMirroredHost(range.endContainer) && range.endOffset > 0 && range.endOffset < range.endContainer.childNodes.length) {
        excludedHostChildren = new Set(Array.from(range.endContainer.childNodes).slice(range.endOffset))
      }
    }
    const visit = (node: Node, depth: number): void => {
      if (state === 2 || depth > 512) return
      if (node === doc.head && !doc.head.contains(range.startContainer) && !doc.head.contains(range.endContainer)) return
      if (excludedHostChildren?.has(node)) return
      if (state === 0 && includedHostChildren?.has(node)) {
        state = 1
        visit(node, depth)
        if (state < 2) state = 0
        return
      }
      if (node.nodeType === 3) {
        const text = node as Text
        const isStart = text === range.startContainer, isEnd = text === range.endContainer
        if (isStart) state = 1
        if (state === 1) {
          const startOff = isStart ? range.startOffset : 0
          const endOff = isEnd ? range.endOffset : text.length
          const id = this.ids.get(text)
          if (id && this.records.get(id)?.kind === 'text' && text.data.trim() && endOff > startOff) texts.push({ id, node: text })
        }
        if (isEnd) state = 2
        return
      }
      if (node.nodeType === 1) {
        const id = this.ids.get(node)
        if (id && this.records.get(id)?.kind === 'mask') return
      }
      const isStart = node === range.startContainer, isEnd = node === range.endContainer
      if (isEnd && range.endOffset === 0) { state = 2; return }
      const shadow = node.nodeType === 1 ? (node as Element).shadowRoot : null
      if (shadow && this.ids.has(shadow)) {
        if (isStart && range.startOffset === 0 && node !== partialHost) state = 1
        visit(shadow, depth + 1)
        if (isStart && state === 0) state = 1
        if (isEnd) state = 2
        return
      }
      if (node.nodeType === 1 && (node as Element).localName === 'slot') {
        const assigned = (node as HTMLSlotElement).assignedNodes?.()
        if (assigned && assigned.length) {
          if (isStart && range.startOffset === 0) state = 1
          for (let i = 0; i < assigned.length && state < 2; i++) visit(assigned[i]!, depth + 1)
          if (isStart && range.startOffset > 0) state = 1
          if (isEnd) state = 2
          return
        }
      }
      const children = node.childNodes
      for (let i = 0; i < children.length && state < 2; i++) {
        if (isStart && i === range.startOffset) state = 1
        if (isEnd && i === range.endOffset) { state = 2; return }
        visit(children[i]!, depth + 1)
      }
      if (isStart && range.startOffset >= children.length) state = 1
      if (isEnd && range.endOffset >= children.length) state = 2
    }
    visit(root, 0)
    const first = texts[0], last = texts.at(-1)
    if (!first || !last) return null
    const start = first.node === range.startContainer ? range.startOffset : 0
    const end = last.node === range.endContainer ? range.endOffset : last.node.length
    if (first === last && start === end) return null
    return direction === 'backward'
      ? { kind: 'selection', anchor_id: last.id, anchor_offset: end, focus_id: first.id, focus_offset: start }
      : { kind: 'selection', anchor_id: first.id, anchor_offset: start, focus_id: last.id, focus_offset: end }
  }
  private caretPointAt(doc: Document, x: number, y: number): { node: Node; offset: number } | null {
    return resolveCaretPoint(doc, x, y, this.docShadowRoots(doc), node => this.isMaskedNode(node))
  }
  private needsCoveringTextCaret(doc: Document, x: number, y: number): boolean {
    return needsCoveringCaret(doc, x, y, this.docShadowRoots(doc), node => this.isMaskedNode(node))
  }
  private syncSelection(doc: Document | null, force = false): void {
    if (doc && this.kept.size > 0 && !this.materializeRequested && this.selectionNearDeferred(doc)) this.requestFullMirror()
    const action = this.selectedText(doc)
    if (!action) { this.selectionFailure = false; return }
    this.selectionDoc = doc
    if (force || JSON.stringify(action) !== this.selectionSent) {
      // Row 2925: flush pending local scroll in place (no jump) ahead of selection so the kernel captures the visible box.
      if (this.scrollTargets.size > 0 || this.wheel.hasActive()) this.arrestLocalScroll()
      this.enqueue(action)
    }
  }
  private isMaskedNode(node: Node | null | undefined): boolean {
    for (let cur: Node | null | undefined = node, depth = 0; cur && depth < 512; depth++) {
      const id = this.ids.get(cur)
      if (id && this.records.get(id)?.kind === 'mask') return true
      if (cur.nodeType === 1 && (cur as Element).localName === 'input' && (((cur as HTMLInputElement).type || '').toLowerCase() === 'password' || (cur as Element).getAttribute('chariox-password') === '1')) return true
      cur = (cur as Element | Text).assignedSlot ?? cur.parentNode ?? (cur.nodeType === 11 ? (cur as ShadowRoot).host ?? null : null)
    }
    return false
  }
  private openShadowRoots(doc: Document | null | undefined): ShadowRoot[] {
    if (!doc) return []
    const roots: ShadowRoot[] = []
    for (const node of this.dom.values()) if (node.nodeType === 11 && node.ownerDocument === doc && (node as ShadowRoot).host?.isConnected) roots.push(node as ShadowRoot)
    return roots
  }
  private rangeIntersectsMask(range: Range, root: Node): boolean {
    for (const [id, record] of this.records) {
      if (record.kind !== 'mask') continue
      let node: Node | null = this.dom.get(id) ?? null
      if (!node || !node.isConnected) continue
      for (let depth = 0; node && node.getRootNode() !== root && depth < 512; depth++) {
        node = (node as Element | Text).assignedSlot
          ?? node.parentNode
          ?? (node.nodeType === 11 ? (node as ShadowRoot).host ?? null : null)
      }
      if (!node || node.getRootNode() !== root) continue
      try { if (range.intersectsNode(node)) return true } catch { /* detached or cross-root */ }
    }
    return false
  }
  private composedStaticRangeText(doc: Document, r: { startContainer: Node; startOffset: number; endContainer: Node; endOffset: number }): string {
    if (!r.startContainer?.isConnected || !r.endContainer?.isConnected) return ''
    if (this.isMaskedNode(r.startContainer) || this.isMaskedNode(r.endContainer)) return ''
    if (r.startContainer === r.endContainer && r.startContainer.nodeType === 3) {
      const data = (r.startContainer as Text).data
      return data.slice(Math.min(r.startOffset, data.length), Math.min(r.endOffset, data.length)).slice(0, 65536)
    }
    const nonRendered = new Set(['style', 'script', 'noscript', 'template', 'title'])
    const parts: string[] = []
    let total = 0, started = false, ended = false, masked = false
    const walk = (node: Node, depth: number): void => {
      if (ended || masked || depth > 256) return
      if (started && this.isMaskedNode(node)) { masked = true; return }
      if (node.nodeType === 3) {
        const data = (node as Text).data
        const isStart = node === r.startContainer, isEnd = node === r.endContainer
        if (isStart) started = true
        if (started) {
          if (this.isMaskedNode(node)) { masked = true; return }
          const from = isStart ? Math.min(r.startOffset, data.length) : 0
          const to = isEnd ? Math.min(r.endOffset, data.length) : data.length
          if (to > from && total < 65536) {
            const chunk = data.slice(from, Math.min(to, from + (65536 - total)))
            parts.push(chunk); total += chunk.length
          }
        }
        if (isEnd) ended = true
        return
      }
      if (node.nodeType === 1 && nonRendered.has((node as Element).localName)) return
      const isStart = node === r.startContainer, isEnd = node === r.endContainer
      if (node.nodeType === 1 && (node as Element).shadowRoot) {
        if (isEnd && r.endOffset === 0) { ended = true; return }
        if (isStart && r.startOffset === 0) started = true
        walk((node as Element).shadowRoot!, depth + 1)
        if (isStart && r.startOffset > 0) started = true
        if (isEnd) ended = true
        return
      }
      let kids: Node[]
      if (node.nodeType === 1 && (node as Element).localName === 'slot') {
        const assigned = (node as HTMLSlotElement).assignedNodes?.({ flatten: true })
        kids = assigned && assigned.length ? assigned : Array.from(node.childNodes)
      } else {
        kids = Array.from(node.childNodes)
      }
      for (let i = 0; i < kids.length && !ended && !masked; i++) {
        if (isStart && i === r.startOffset) started = true
        if (isEnd && i === r.endOffset) { ended = true; break }
        walk(kids[i]!, depth + 1)
      }
      if (isStart && r.startOffset >= kids.length) started = true
      if (isEnd && r.endOffset >= kids.length) ended = true
    }
    const startRoot = r.startContainer.getRootNode()
    const root = startRoot === r.endContainer.getRootNode() ? startRoot : (doc.body ?? doc.documentElement)
    if (root) walk(root, 0)
    return masked ? '' : parts.join('')
  }
  private contextSelectionText(doc: Document, el: Element): string {
    if (this.isMaskedNode(el)) return ''
    if (el.localName === 'input' || el.localName === 'textarea') {
      const field = el as HTMLInputElement | HTMLTextAreaElement
      if (typeof field.selectionStart === 'number' && typeof field.selectionEnd === 'number' && field.selectionEnd > field.selectionStart) {
        return String(field.value ?? '').slice(field.selectionStart, field.selectionEnd).slice(0, 65536)
      }
    }
    const sel = doc.getSelection() as (Selection & { getComposedRanges?: (opts?: { shadowRoots?: ShadowRoot[] }) => Array<{ startContainer: Node; startOffset: number; endContainer: Node; endOffset: number; collapsed: boolean }> }) | null
    if (!sel) return ''
    if (!sel.isCollapsed && sel.rangeCount) {
      if (this.isMaskedNode(sel.anchorNode) || this.isMaskedNode(sel.focusNode)) return ''
      for (let i = 0; i < sel.rangeCount; i++) {
        const range = sel.getRangeAt(i)
        if (this.rangeIntersectsMask(range, range.startContainer.getRootNode())) return ''
      }
      const text = sel.toString()
      if (text) return text.slice(0, 65536)
    }
    if (typeof sel.getComposedRanges === 'function') {
      const shadowRoots = this.openShadowRoots(doc)
      if (shadowRoots.length) {
        try {
          const r = sel.getComposedRanges({ shadowRoots })[0]
          if (r && !r.collapsed) return this.composedStaticRangeText(doc, r)
        } catch { /* unsupported or detached shadow root */ }
      }
    }
    return ''
  }
  private scrollSyncPending(): boolean { return this.scrollFrame !== 0 || this.scrollTargets.size > 0 || [...this.scrollReplies].some(q => q.epoch.document_id === this.documentId) || this.queue.some(q => q.action.kind === 'scroll_to' && q.epoch.document_id === this.documentId) }
  // While the viewer owns a scroller, kernel reports for that scroller may predate its scroll_to.
  // Ownership is tracked per scroller so scrolling one container never stalls another's kernel scroll.
  private scrollTargetKey(target: Node): string | null | undefined {
    return target === this.doc ? null : this.ids.get(target)
  }
  private targetScrollPending(target: Node): boolean {
    if (this.scrollTargets.has(target) || this.wheel.active(target)) return true
    const key = this.scrollTargetKey(target)
    if (key === undefined) return false
    return [...this.scrollReplies].some(q => q.epoch.document_id === this.documentId && q.action.kind === 'scroll_to' && q.action.node_id === key)
      || this.queue.some(q => q.action.kind === 'scroll_to' && q.action.node_id === key && q.epoch.document_id === this.documentId)
  }
  private targetScrollRemainingMs(target: Node, now = performance.now()): number {
    if (this.wheel.active(target)) return 500
    const localAt = this.localScrollByTarget.get(target) ?? (target === this.doc ? this.localRootScrollAt : -Infinity)
    let remaining = localAt + 500 - now
    if (this.kernelOwnsByTarget.get(target) === false) {
      if (this.targetScrollPending(target)) return Math.max(remaining, 500)
      const answeredAt = this.scrollAnsweredByTarget.get(target) ?? -Infinity
      remaining = Math.max(remaining, answeredAt + 500 - now)
    }
    return remaining > 0 ? remaining : 0
  }
  private targetScrolling(target: Node): boolean { return this.targetScrollRemainingMs(target) > 0 }
  private rootScrolling(): boolean { return this.doc ? this.targetScrolling(this.doc) : performance.now() - this.localRootScrollAt < 500 || !this.kernelOwnsScroll && ([...this.rootScrollReplies].some(q => q.epoch.document_id === this.documentId) || this.queue.some(q => q.action.kind === 'scroll_to' && q.action.node_id === null && q.epoch.document_id === this.documentId)) }
  // While the viewer owns root scroll, what is in view stays where it is when something above it changes (an ad), by
  // Chrome's own rules: Chrome does it (scroll anchoring) while `placeKept`. At rest the kernel's position holds, and a late
  // picture or font must not turn into user input.
  private placeKept = false
  private refusesAnchoring(html: Element): boolean {
    const id = this.ids.get(html), authored = id ? this.styled.get(`${id}#style`) : undefined
    return authored?.kind === 'attr' && /\boverflow-anchor\s*:\s*none\b/i.test(authored.raw)
  }
  private scrollAnchoring(doc: Document): void {
    const html = doc.documentElement
    if (doc === this.doc && this.placeKept && !this.refusesAnchoring(html)) html.style.removeProperty('overflow-anchor')
    else html.style.setProperty('overflow-anchor', 'none', 'important')
  }
  private keepPlace(on: boolean): void {
    if (!this.doc || this.placeKept === on) return
    this.placeKept = on; this.scrollAnchoring(this.doc)
  }
  private placeTimer: ReturnType<typeof setTimeout> | undefined
  // On while the viewer's root scroll leads, off by itself once it has come to rest.
  private keepPlaceWhileScrolling(): void {
    clearTimeout(this.placeTimer); this.placeTimer = undefined
    const left = SCROLL_ANCHORING && this.doc && !this.disposed ? this.targetScrollRemainingMs(this.doc) : 0
    this.keepPlace(left > 0)
    if (left > 0) this.placeTimer = setTimeout(() => this.keepPlaceWhileScrolling(), Math.ceil(left))
  }
  // A browser without scroll anchoring (Safari): the anchors Chrome would choose, before DOM/CSS deltas are applied.
  private pickScrollAnchors(doc: Document, packetOps?: readonly Mirror2Op[]): readonly ScrollAnchor[] {
    const view = doc.defaultView, html = doc.documentElement, body = doc.body
    if (!view || !html || !body || view.scrollY <= 0) return []
    if (this.refusesAnchoring(html)) return []
    const packetScrollTargets = new Set<Element>()
    for (const op of packetOps ?? []) {
      if (op.op === 'scroll') {
        const node = this.dom.get(op.id)
        if (node?.nodeType === 1) packetScrollTargets.add(node as Element)
      }
    }
    // A box that scrolls on its own is an anchor only as a whole: a scroll inside it is no shift of the page.
    const scrollsItself = (node: Element, st: CSSStyleDeclaration): boolean => {
      if (node === body && !isIndependentBodyScroller(body)) return false
      if (this.deferred.has(node) || packetScrollTargets.has(node)) return true
      const oy = st.overflowY
      if (oy === 'scroll') return true
      if ((oy === 'auto' || oy === 'overlay') && (node.scrollTop !== 0 || node.scrollHeight > node.clientHeight + 1)) return true
      return oy === 'hidden' && node.scrollTop !== 0
    }
    html.style.removeProperty('overflow-anchor')
    try {
      return view.getComputedStyle(html).overflowAnchor === 'none' ? [] : scrollAnchors(doc, scrollsItself)
    } finally {
      html.style.setProperty('overflow-anchor', 'none', 'important')
    }
  }
  // For a browser without scroll anchoring (Safari). Chrome follows a height change above the text only while nothing between the
  // text and the page got another place or size of its own, and no box above it left or entered the flow (a header that becomes
  // fixed): CSS Scroll Anchoring, suppression triggers.
  // Reads the state before the packet; the result tells for an anchor whether the packet changed it.
  private anchorSuppression(anchors: readonly ScrollAnchor[], ops: readonly Mirror2Op[] | undefined): (anchor: ScrollAnchor['node']) => boolean {
    if (!anchors.length || !ops?.some(op => op.op === 'attr' || op.op === 'css' || op.op === 'adopted')) return () => false
    const styleOf = (el: Element) => el.ownerDocument.defaultView!.getComputedStyle(el)
    // The computed value, not the used one: a box of automatic height grows with its content and has not changed itself.
    const place = (el: Element): string => {
      const map = el.computedStyleMap?.()
      if (map) return ANCHOR_PLACE.map(name => String(map.get(name) ?? '')).join('|')
      const style = styleOf(el)
      return ANCHOR_SPACE.map(name => style.getPropertyValue(name)).join('|')
    }
    const outOfFlow = (el: Element): boolean => { const { position } = styleOf(el); return position === 'absolute' || position === 'fixed' }
    const above = (node: Node): Element | null => node.parentElement ?? (node.getRootNode() as ShadowRoot).host ?? null
    const path = (node: Element | Text): Element[] => { const out: Element[] = []; for (let cur = node.nodeType === 1 ? node as Element : above(node); cur && out.length < 64; cur = above(cur)) out.push(cur); return out }
    const places = new Map<Element, string>(), flow = new Map<Element, boolean>()
    for (const { node } of anchors) for (const cur of path(node)) if (!places.has(cur)) places.set(cur, place(cur))
    // The boxes before the text, the page's own first: a header stands there, seldom deep.
    let level: Element[] = []
    for (const cur of path(anchors[0]!.node).reverse()) for (let before = cur.parentElement?.firstElementChild; before && before !== cur && level.length < 100; before = before.nextElementSibling) level.push(before)
    for (let depth = 0; depth < 4 && level.length && flow.size < 200; depth++) {
      const next: Element[] = []
      for (const el of level) {
        if (flow.size >= 200) break
        flow.set(el, outOfFlow(el))
        for (let child = el.firstElementChild; child && next.length < 200; child = child.nextElementSibling) next.push(child)
      }
      level = next
    }
    return anchor => path(anchor).some(cur => places.has(cur) && places.get(cur) !== place(cur)) || [...flow].some(([el, was]) => el.isConnected && outOfFlow(el) !== was)
  }
  private clearDeferredScrollFlush(): void {
    if (this.deferredFlushTimer !== undefined) { clearTimeout(this.deferredFlushTimer); this.deferredFlushTimer = undefined }
  }
  private composedWheelParent(el: Element, rootDoc: Document | null): Element | null {
    const inDoc = el.assignedSlot ?? el.parentElement ?? ((el.getRootNode() as ShadowRoot).host ?? null)
    if (inDoc) return inDoc
    if (!rootDoc || el.ownerDocument === rootDoc) return null
    const frame = el.ownerDocument.defaultView?.frameElement as Element | null
    return frame && frame.ownerDocument !== el.ownerDocument ? frame : null
  }
  private clearAtRestAnchor(): void {
    if (this.atRestAnchor) { clearTimeout(this.atRestAnchor.timer); this.atRestAnchor = null }
  }
  private holdAtRestAnchor(base: [number, number]): void {
    this.clearAtRestAnchor()
    const timer = setTimeout(() => {
      if (!this.atRestAnchor || this.atRestAnchor.timer !== timer) return
      this.atRestAnchor = null
      if (this.disposed || !this.doc || this.targetScrolling(this.doc) || !this.lastKernelRootScroll) return
      const view = this.frame.contentWindow
      if (!view) return
      const [kx, ky] = this.lastKernelRootScroll
      if (Math.abs(view.scrollX - kx) >= 1 || Math.abs(view.scrollY - ky) >= 1) {
        const prev = this.applying; this.applying = true
        try { scrollInstantly(view, kx, ky); this.applied.set(this.doc, [view.scrollX, view.scrollY]); this.scrollSentByTarget.delete(this.doc) }
        finally { this.applying = prev }
      }
    }, 180)
    this.atRestAnchor = { base: [base[0], base[1]], timer }
  }
  private wheelOwner(hitTarget: Element | null, doc: Document, dx: number, dy: number): Element | null {
    const view = doc.defaultView
    if (!hitTarget || !view) return null
    const canMove = (el: Element, axis: 'x' | 'y', delta: number): boolean => {
      if (!delta) return false
      const pos = axis === 'x' ? el.scrollLeft : el.scrollTop
      const max = axis === 'x' ? el.scrollWidth - el.clientWidth : el.scrollHeight - el.clientHeight
      return delta > 0 ? pos < max - 0.5 : pos > 0.5
    }
    const scrollable = (ov: string): boolean => ov === 'auto' || ov === 'scroll' || ov === 'overlay'
    for (let el: Element | null = hitTarget, depth = 0; el && depth < 512; el = this.composedWheelParent(el, this.doc), depth++) {
      const curDoc = el.ownerDocument, curView = curDoc.defaultView
      if (!curView) continue
      if (el === curDoc.scrollingElement || el === curDoc.documentElement || (el === curDoc.body && !isIndependentBodyScroller(el))) {
        if (el === curDoc.documentElement && curDoc !== this.doc) {
          const frameScrolling = curView.frameElement?.getAttribute?.('scrolling')?.trim() ?? ''
          if (!/^(?:no|noscroll|off)$/i.test(frameScrolling)) {
            const curTop = curDoc.scrollingElement ?? curDoc.documentElement
            if (curTop && (canMove(curTop, 'x', dx) || canMove(curTop, 'y', dy))) return curTop
            const rootOverscroll = curView.getComputedStyle(curDoc.documentElement).overscrollBehavior
            if (rootOverscroll !== 'auto auto' && rootOverscroll !== 'auto') return curTop
          }
        }
        continue
      }
      const style = curView.getComputedStyle(el)
      const sx = scrollable(style.overflowX) && el.scrollWidth > el.clientWidth
      const sy = scrollable(style.overflowY) && el.scrollHeight > el.clientHeight
      if (!sx && !sy) continue
      if (sx && canMove(el, 'x', dx) || sy && canMove(el, 'y', dy)) return el
      if (style.overscrollBehavior !== 'auto auto' && style.overscrollBehavior !== 'auto') return el
    }
    const topDoc = this.doc ?? doc
    const top = topDoc.scrollingElement ?? topDoc.documentElement
    return top && (canMove(top, 'x', dx) || canMove(top, 'y', dy)) ? top : null
  }
  private clearScrollOwnership(): void {
    this.localScrollAt = this.localRootScrollAt = this.scrollAnsweredAt = -Infinity
    this.kernelOwnsScroll = true
    this.localScrollByTarget = new WeakMap()
    this.scrollAnsweredByTarget = new WeakMap()
    this.kernelOwnsByTarget = new WeakMap()
    this.scrollSentByTarget = new WeakMap()
    this.deferredRoot = null
    this.clearDeferredScrollFlush()
    this.scrollCooldownSuppressed = false
    this.keepPlaceWhileScrolling()
  }
  private applyElementScroll(element: Element, x: number, y: number): void {
    const doc = (element as Node).nodeType === 9 ? element as unknown as Document : element === element.ownerDocument.documentElement ? element.ownerDocument : null
    if (doc) {
      const view = doc.defaultView
      if (view) {
        scrollInstantly(view, x, y)
        this.applied.set(doc, [view.scrollX, view.scrollY])
        this.scrollSentByTarget.delete(doc)
      }
      return
    }
    if (element.scrollLeft !== x || element.scrollTop !== y) scrollInstantly(element, x, y)
    this.applied.set(element, [element.scrollLeft, element.scrollTop])
    this.scrollSentByTarget.delete(element)
  }
  private applyDeferredScrolls(force: boolean): void {
    for (const [element, [x, y]] of [...this.deferred.entries()] as Array<[Element, [number, number]]>) {
      if (!element.isConnected) { this.deferred.delete(element); continue }
      const doc = (element as Node).nodeType === 9 ? element as unknown as Document : element === element.ownerDocument.documentElement ? element.ownerDocument : null
      const target: Node = doc ?? element
      if (force || !this.targetScrolling(target)) {
        this.deferred.delete(element)
        this.applyElementScroll(element, x, y)
      }
    }
  }
  private scheduleDeferredScrollFlush(): void {
    this.clearDeferredScrollFlush()
    if (this.disposed || this.navigation.holding || (!this.deferred.size && !this.deferredRoot && !this.positionDue())) return
    const now = performance.now()
    let minWait = Infinity
    for (const element of this.deferred.keys()) {
      const doc = (element as Node).nodeType === 9 ? element as unknown as Document : element === element.ownerDocument?.documentElement ? element.ownerDocument : null
      minWait = Math.min(minWait, this.targetScrollRemainingMs(doc ?? element, now))
    }
    if ((this.deferredRoot || this.positionDue()) && this.doc) minWait = Math.min(minWait, this.targetScrollRemainingMs(this.doc, now))
    if (!Number.isFinite(minWait)) return
    this.deferredFlushTimer = setTimeout(() => {
      this.deferredFlushTimer = undefined
      this.flushDeferredScrolls()
    }, Math.max(16, Math.ceil(minWait) + 10))
  }
  private cancelKernelScrollGlide(snap = false): void {
    const glide = this.kernelScrollGlide
    if (!glide) return
    this.kernelScrollGlide = null
    if (glide.frame) cancelAnimationFrame(glide.frame)
    if (snap && !this.disposed && this.doc?.defaultView) {
      const view = this.doc.defaultView
      const prev = this.applying
      this.applying = true
      try {
        scrollInstantly(view, glide.tx, glide.ty)
        this.applied.set(this.doc, [view.scrollX, view.scrollY])
      } finally { this.applying = prev }
    }
  }
  // Stop a forwarded-wheel glide right where the viewer sees the page (no jump away from the pointer)
  // and align the kernel's root scroll to that visible position ahead of the pointer gesture.
  private arrestKernelScrollGlide(): void {
    const glide = this.kernelScrollGlide
    if (!glide) return
    this.cancelKernelScrollGlide(false)
    this.forwardedWheelAt = -Infinity
    this.deferredRoot = null
    if (this.disposed || !this.doc?.defaultView) return
    const view = this.doc.defaultView
    if (view.scrollX === glide.tx && view.scrollY === glide.ty) return
    this.applied.set(this.doc, [view.scrollX, view.scrollY])
    this.sendScrollPosition(this.doc)
    if (this.scrollPendingForDoc()) {
      this.kernelOwnsByTarget.set(this.doc, false)
      this.scrollCooldownSuppressed = true
    }
  }
  private stepKernelScrollGlide(now: number): void {
    const glide = this.kernelScrollGlide
    if (!glide) return
    glide.frame = 0
    if (this.disposed || !this.doc?.defaultView || this.targetScrolling(this.doc)) {
      this.kernelScrollGlide = null
      return
    }
    const view = this.doc.defaultView
    if (Math.abs(view.scrollX - glide.x) >= 1 || Math.abs(view.scrollY - glide.y) >= 1) {
      this.kernelScrollGlide = null
      return
    }
    const dt = Math.min(48, Math.max(1, now - glide.last))
    glide.last = now
    const prevX = glide.x, prevY = glide.y
    const rx = glide.tx - prevX, ry = glide.ty - prevY
    const alpha = 1 - Math.exp(-dt / glide.tau)
    const done = Math.hypot(rx * (1 - alpha), ry * (1 - alpha)) < 0.75
    const stepAxis = (prev: number, rem: number, target: number): number => {
      if (done || Math.abs(rem) <= 1) return target
      const step = rem * alpha
      return prev + (Math.abs(step) < 1 ? Math.sign(rem) : step)
    }
    const nextX = stepAxis(prevX, rx, glide.tx)
    const nextY = stepAxis(prevY, ry, glide.ty)
    const prev = this.applying
    this.applying = true
    try {
      scrollInstantly(view, nextX, nextY)
      glide.x = view.scrollX; glide.y = view.scrollY
      this.applied.set(this.doc, [glide.x, glide.y])
    } finally { this.applying = prev }
    const stuck = glide.x === prevX && glide.y === prevY
    if (done || stuck || (Math.abs(glide.tx - glide.x) < 0.75 && Math.abs(glide.ty - glide.y) < 0.75)) {
      if (!stuck && (glide.x !== glide.tx || glide.y !== glide.ty)) {
        const p2 = this.applying
        this.applying = true
        try {
          scrollInstantly(view, glide.tx, glide.ty)
          this.applied.set(this.doc, [view.scrollX, view.scrollY])
        } finally { this.applying = p2 }
      }
      this.kernelScrollGlide = null
      return
    }
    glide.frame = requestAnimationFrame(() => this.stepKernelScrollGlide(performance.now()))
  }
  private startOrUpdateKernelScrollGlide(view: Window, tx: number, ty: number): boolean {
    if (typeof requestAnimationFrame !== 'function') return false
    const now = performance.now()
    if (now - this.forwardedWheelAt > 300) return false
    const curX = view.scrollX, curY = view.scrollY
    const dx = tx - curX, dy = ty - curY
    if (!dx && !dy) return false
    if (Math.abs(dx) > 400 || Math.abs(dy) > 400) return false
    if ((dx !== 0 && Math.sign(dx) !== this.forwardedWheelDir[0]) || (dy !== 0 && Math.sign(dy) !== this.forwardedWheelDir[1])) return false
    const interval = Math.min(90, Math.max(32, now - this.lastKernelWheelScrollAt))
    this.lastKernelWheelScrollAt = now
    const tau = Math.min(55, Math.max(24, interval * 0.55))
    const existing = this.kernelScrollGlide
    if (existing) {
      if (existing.frame) { cancelAnimationFrame(existing.frame); existing.frame = 0 }
      existing.x = curX; existing.y = curY; existing.tx = tx; existing.ty = ty; existing.tau = tau
      existing.last = now - 16
    } else {
      this.kernelScrollGlide = { x: curX, y: curY, tx, ty, tau, last: now - 16, frame: 0 }
    }
    this.stepKernelScrollGlide(now)
    return true
  }
  private positionDue(): boolean {
    if (!this.outdatedRoot) return false
    if (this.kernelScrollAck !== null && !this.resetScrollAckUncertain) {
      return this.rootScrollReplies.size === 0
        && !this.queue.some(q => q.resetSerial === this.resetSerial && q.action.kind === 'scroll_to' && q.action.node_id === null)
        && this.positionAskedFor !== this.rootScrollAckExpected
    }
    const expected = Math.max(this.rootScrollExpected, this.resetScrollAckSerial)
    return this.rootScrollIncluded >= expected && this.positionAskedFor !== expected
  }
  private flushDeferredScrolls(): void {
    if (this.disposed || this.applying || this.navigation.holding || !this.doc) return
    const view = this.frame.contentWindow
    if (!view) return
    this.applying = true
    try {
      this.applyDeferredScrolls(false)
      if (this.deferredRoot && !this.targetScrolling(this.doc)) {
        const [x, y] = this.deferredRoot
        this.deferredRoot = null
        this.cancelKernelScrollGlide(false)
        view.scrollTo({ left: x, top: y, behavior: 'instant' as ScrollBehavior })
        this.applied.set(this.doc, [view.scrollX, view.scrollY])
        this.scrollSentByTarget.delete(this.doc)
      }
      if (this.positionDue() && !this.targetScrolling(this.doc)) {
        this.positionAskedFor = this.kernelScrollAck !== null && !this.resetScrollAckUncertain ? this.rootScrollAckExpected : Math.max(this.rootScrollExpected, this.resetScrollAckSerial)
        this.onPositionDue?.()
      }
    } finally { this.applying = false }
    this.scheduleDeferredScrollFlush()
  }
  private idOf(node: Node | null | undefined): string | undefined {
    for (let n: Node | null | undefined = node, depth = 0; n && depth < 512; depth++) { const id = this.ids.get(n); if (id) return id; n = n.parentNode ?? (n as ShadowRoot).host }
    return undefined
  }
  private bind(doc: Document): void {
    if (this.bound.has(doc)) return
    this.bound.add(doc)
    // Rows 497/489: the person's own pointer or key in any mirrored document, nested frames too (foreground claim). Not focus:
    // the renderer itself moves focus when a packet does (takeFocus), and that event is trusted too.
    for (const type of ['pointerdown', 'keydown']) doc.addEventListener(type, event => { if (event.isTrusted && !this.disposed) this.activity?.() }, true)
    // A held (inert) frame can retain native keyboard focus, which `on` below ignores: its keys are typed ahead.
    doc.addEventListener('keydown', event => { this.typedAhead(event as KeyboardEvent) }, true)
    const on = (type: string, fn: (event: Event) => void): void => doc.addEventListener(type, event => {
      if (this.disposed || !this.navigation.painted) return
      // A held/retired iframe can retain native keyboard focus. Its event may
      // never acquire the new document's epoch, including root key actions.
      let frame = doc.defaultView?.frameElement
      for (let depth = 0; frame && depth < 512; depth++) {
        if (frame === this.frame) { fn(event); return }
        frame = frame.ownerDocument.defaultView?.frameElement
      }
    }, { capture: true, passive: false })
    const nextComposed = (cur: Element): Element | null => {
      const slot = cur.assignedSlot
      if (slot) return slot
      if (cur.parentElement) return cur.parentElement
      return (cur.getRootNode?.() as ShadowRoot | undefined)?.host ?? null
    }
    const composedClosest = (el: Element | null, selector: string): Element | null => {
      for (let cur: Element | null = el, depth = 0; cur && depth < 512; cur = nextComposed(cur), depth++) {
        if (cur.matches?.(selector)) return cur
      }
      return null
    }
    const composedContains = (ancestor: Element, desc: Element | null): boolean => {
      for (let cur: Element | null = desc, depth = 0; cur && depth < 512; cur = nextComposed(cur), depth++) {
        if (cur === ancestor) return true
      }
      return false
    }
    const target = (event: Event): Element | null => { const node = event.composedPath()[0] as Node; return node?.nodeType === 1 ? node as Element : node?.parentElement ?? null }
    const element = (event: Event): { id: string; el: Element } | null => {
      let found: { id: string; el: Element } | null = null
      for (let el = target(event), depth = 0; el && depth < 512; el = nextComposed(el), depth++) {
        const id = this.ids.get(el)
        if (!id) continue
        const kind = this.records.get(id)?.kind
        if (kind === 'mask') return null
        if (!found && kind !== 'text') found = { id, el }
      }
      return found
    }
    const offset = (el: Element, event: MouseEvent, r: DOMRect = el.getBoundingClientRect()): { x: number; y: number } => ({ x: event.clientX - r.left, y: event.clientY - r.top })
    // A click that ends a text drag selects; it is not forwarded as a click.
    // its target's box is read at the press, while layout is clean from the press's hit test; read at
    // the click it forces the style and layout the press dirtied (focus, :active; 5-6 ms on a large page) ahead of the input.
    let origin: { x: number; y: number } | null = null, dragged = false, pressed: { el: Element; box: DOMRect; interactive: Element | null } | null = null, nativePress: { x: number; y: number } | null = null, activePointerId: number | null = null, linkDragAnchor: { node: Node; offset: number } | null = null
    let mousePress = false, mousePressTimer: ReturnType<typeof setTimeout> | undefined
    const clearMousePress = (): void => { if (mousePressTimer !== undefined) { clearTimeout(mousePressTimer); mousePressTimer = undefined }; mousePress = false }
    const flushPointerFocus = (): void => { const id = this.pointerFocus; this.pointerFocus = null; if (id && !this.disposed) { this.focusSent = id; this.enqueue({ kind: 'focus', node_id: id }) } else if (!this.disposed) this.settleFocus() }
    const interactiveOf = (el: Element): Element | null => composedClosest(el, 'button,a[href],label,[role="button"],[role="link"],summary')
    // Touch scrolling runs natively on the compositor unless the target or its composed ancestors disallow touch panning (canvas, draggable, or effective touch-action blocking both axes).
    const touchDrags = (el: Element): boolean => {
      for (let cur: Element | null = el, depth = 0; cur && depth < 512; cur = nextComposed(cur), depth++) {
        if (['input', 'textarea', 'select'].includes(cur.localName)) return false
        const ce = cur.getAttribute?.('contenteditable') ?? null
        if (ce !== null) {
          if (ce.toLowerCase() === 'false') break
          return false
        }
      }
      let panX = true, panY = true
      for (let cur: Element | null = el, depth = 0; cur && depth < 512; cur = nextComposed(cur), depth++) {
        if (cur.localName === 'canvas' || cur.getAttribute?.('draggable') === 'true') return true
        if (!panX && !panY) continue
        const ta = (doc.defaultView?.getComputedStyle(cur).touchAction ?? '').trim().toLowerCase()
        if (!ta || ta === 'auto' || ta === 'manipulation') continue
        const tokens = ta.split(/\s+/)
        if (!tokens.some(t => t === 'pan-x' || t === 'pan-left' || t === 'pan-right')) panX = false
        if (!tokens.some(t => t === 'pan-y' || t === 'pan-up' || t === 'pan-down')) panY = false
      }
      return !panX && !panY
    }
    const dragSlop = (e: PointerEvent): number => e.pointerType === 'touch' ? 12 : 4
    const extendLinkDragSelection = (e: PointerEvent): void => {
      if (!linkDragAnchor) return
      const cur = this.caretPointAt(doc, e.clientX, e.clientY)
      if (!cur || !linkDragAnchor.node.isConnected) return
      try { doc.getSelection()?.setBaseAndExtent(linkDragAnchor.node, linkDragAnchor.offset, cur.node, cur.offset) } catch { /* detached/cross-doc */ }
    }
    const finishPrimary = (e: PointerEvent): void => {
      activePointerId = null
      const from = nativePress; nativePress = null
      if (from && origin && Math.hypot(e.clientX - origin.x, e.clientY - origin.y) > dragSlop(e)) {
        const to = pageDragPoint(doc, this.frame, e.clientX, e.clientY)
        e.preventDefault(); dragged = true; pressed = null; this.pointerFocus = null; linkDragAnchor = null; this.releasePointer(); origin = null
        setTimeout(() => { dragged = false }, 0)
        if (to) this.enqueue({ kind: 'drag', x: from.x, y: from.y, to_x: to.x, to_y: to.y })
        return
      }
      if (linkDragAnchor && origin && Math.hypot(e.clientX - origin.x, e.clientY - origin.y) > dragSlop(e)) {
        dragged = true
        extendLinkDragSelection(e)
      }
      linkDragAnchor = null
      this.syncSelection(doc); this.syncRange(); this.releasePointer(); origin = null
      setTimeout(() => { dragged = false; if (!mousePress) flushPointerFocus() }, 0)
    }
    on('pointerdown', event => {
      this.arrestKernelScrollGlide()
      this.clearSelectAllContextMenuSuppression()
      this.pendingSelectAll = null
      const e = event as PointerEvent, pid = e.pointerId ?? 0
      if (isPhoneKeyboardActive()) { const ed = this.editableMirrorControl(target(event)); if (ed) { this.suppressMirrorSystemKeyboard(ed); notifyBrowserKeyboardTap(this.phoneKeyboardTarget?.element === ed ? this.phoneKeyboardTarget : null) } }
      if (e.pointerType === 'touch') this.wheel.cancel()
      this.cancelPendingMove()
      if (this.queue.length) this.queue = this.queue.filter(entry => !pointerOnly(entry.action))
      // A secondary or middle press never starts or ends the tracked primary gesture.
      if (e.button !== 0) {
        if (activePointerId === null) { const hit = element(event); pressed = hit ? { el: hit.el, box: hit.el.getBoundingClientRect(), interactive: interactiveOf(hit.el) } : null }
        return
      }
      if (activePointerId !== null && pid !== activePointerId && e.pointerType !== 'mouse') return
      clearMousePress()
      this.pointerDown = true; activePointerId = pid; origin = { x: e.clientX, y: e.clientY }; dragged = false; this.pointerFocus = null
      const hit = element(event)
      if (this.rangeSyncField) { if (hit && hit.el === this.rangeSyncField) this.clearRangeSync(); else this.flushRangeSync() } else if (hit && this.rangeHold?.id === hit.id) { this.rangeHold = null } if (this.editableCaretDoc) { const active = this.active(); if (hit && active && active.contains(hit.el)) this.clearEditableCaret(); else this.flushEditableCaret() }
      pressed = hit ? { el: hit.el, box: hit.el.getBoundingClientRect(), interactive: interactiveOf(hit.el) } : null
      const wantsDrag = hit && (e.pointerType === 'touch' ? touchDrags(hit.el) : forwardsDrag(doc, hit.el, e.clientX, e.clientY))
      nativePress = wantsDrag ? pageDragPoint(doc, this.frame, e.clientX, e.clientY) : null
      // Row 2925: Chromium blocks native text selection on mousedown inside <a href> even with user-drag: none;
      // remember the caret anchor so drags > dragSlop across a link select text while 0-3px clicks still open it.
      linkDragAnchor = !nativePress && e.pointerType === 'mouse' && !e.shiftKey && hit
        && composedClosest(hit.el, 'a[href]')
        && !composedClosest(hit.el, 'input,textarea,select,button,[contenteditable]:not([contenteditable="false"])')
        && doc.defaultView?.getComputedStyle(hit.el).userSelect !== 'none'
        ? this.caretPointAt(doc, e.clientX, e.clientY)
        : null
      if (!nativePress && this.wheel.hasActive()) this.arrestLocalScroll()
      const place = e.pointerType === 'touch' || e.ctrlKey || e.metaKey || e.altKey || e.shiftKey ? null : pageDragPoint(doc, this.frame, e.clientX, e.clientY)
      this.pressedAt = place ? { ...place, screenX: e.screenX, screenY: e.screenY, view: doc.defaultView } : undefined
      // Row 1448: the button is down and a click may follow. The kernel's page gets the pointer's place now, as an ordinary
      // hover, so the place is looked up and the page's hover is drawn before the release. Nothing is pressed here.
      // Buttons too: a press on one may become a drag, which is sent at the release.
      if (hit && e.pointerType === 'mouse') { this.pointerReported = true; this.enqueue({ kind: 'move', node_id: hit.id, ...offset(hit.el, e) }) }
      if (nativePress) {
        e.preventDefault()
        this.arrestLocalScroll()
        // Preventing pointerdown suppresses Chrome's native press focus/blur transition; mirror it locally so immediate PageDown/Ctrl+End targets the right scroller.
        const focusTarget = pointerFocusTarget(target(event) ?? hit!.el)
        const active = this.active() as HTMLElement | null
        const wasApplying = this.applying
        this.applying = true
        try {
          if (focusTarget) {
            if (active !== focusTarget || !doc.hasFocus()) focusTarget.focus?.({ preventScroll: true, focusVisible: false } as FocusOptions)
          } else {
            if (active && active !== active.ownerDocument.body && active !== active.ownerDocument.documentElement) active.blur?.()
            doc.defaultView?.focus()
          }
        } finally {
          this.applying = wasApplying
        }
        ;(hit!.el as HTMLElement).setPointerCapture?.(e.pointerId)
      }
    })
    // A press whose gesture forwards no click (a drag, a select or picker, a release elsewhere) sends its focus now.
    on('pointerup', event => {
      const e = event as PointerEvent, pid = e.pointerId ?? 0
      if (activePointerId === null || pid !== activePointerId || (e.buttons & 1) !== 0) return
      finishPrimary(e)
    })
    on('pointercancel', event => {
      const e = event as PointerEvent, pid = e.pointerId ?? 0
      if (activePointerId !== null && pid !== activePointerId) return
      clearMousePress()
      activePointerId = null; this.releasePointer(); origin = null; nativePress = null; this.pointerFocus = null; pressed = null; dragged = false; linkDragAnchor = null
    })
    const frameCursor = (e: PointerEvent, hit: ReturnType<typeof element>): void => {
      if (this.frameCursor) this.pointFrameCursor(hit && this.records.get(hit.id)?.tag === 'iframe' ? hit.el as HTMLElement : null, doc, e)
    }
    const hover = (e: PointerEvent, hit: ReturnType<typeof element>): void => {
      // B3: a pointer with no button held hovers the kernel's page where the viewer's pointer is.
      // Briefly coalesce hover moves so a click that follows immediately is not serialized behind a hover move on the kernel.
      if (e.pointerType === 'touch') return
      if (this.leaveTimer !== undefined) { clearTimeout(this.leaveTimer); this.leaveTimer = undefined }
      if (!e.buttons && (hit || this.pendingMove)) this.queueHoverMove(doc, e.clientX, e.clientY, hit)
    }
    on('pointermove', event => {
      const e = event as PointerEvent, pid = e.pointerId ?? 0, hit = element(event)
      frameCursor(e, hit)
      // Mouse button chord: releasing the primary button while another button stays held emits pointermove with buttons & 1 === 0.
      if (activePointerId !== null && pid === activePointerId && e.pointerType !== 'touch' && (e.buttons & 1) === 0) { finishPrimary(e); return }
      if (activePointerId !== null && pid === activePointerId && origin && (e.buttons & 1) && Math.hypot(e.clientX - origin.x, e.clientY - origin.y) > dragSlop(e)) {
        dragged = true
        if (!linkDragAnchor && !nativePress && e.pointerType === 'mouse' && !e.shiftKey && hit
          && composedClosest(hit.el, 'a[href]')
          && !composedClosest(hit.el, 'input,textarea,select,button,[contenteditable]:not([contenteditable="false"])')
          && this.needsCoveringTextCaret(doc, e.clientX, e.clientY)) {
          const sel = doc.getSelection()
          linkDragAnchor = sel?.anchorNode?.nodeType === 3 && sel.anchorNode.isConnected && !this.isMaskedNode(sel.anchorNode)
            ? { node: sel.anchorNode, offset: sel.anchorOffset }
            : this.caretPointAt(doc, origin.x, origin.y)
        }
        if (linkDragAnchor) extendLinkDragSelection(e)
      }
      hover(e, hit)
    })
    // Row 2564: when the page changes under a resting pointer outside active local wheel scrolling, Chrome reports
    // pointerover without pointermove. Ignore the synthetic pointerover Chrome fires when a new document first
    // appears under a resting cursor before any pointer or scroll input on this document.
    on('pointerover', event => {
      const e = event as PointerEvent, hit = element(event)
      frameCursor(e, hit)
      if (!this.pointerReported && this.pendingMove === null && !this.scrollTargets.size && this.localScrollAt === -Infinity) return
      if ((this.pointerReported || this.pendingMove !== null) && performance.now() - this.localScrollAt < 150) return
      hover(e, hit)
    })
    // B3: the pointer left this document with no button held: the kernel's mouse leaves the page too (mouseleave runs, :hover
    // ends), unless a move inside the copy follows in the same input (from a nested document back to its parent).
    on('mouseleave', event => {
      if (event.target !== doc || (event as MouseEvent).buttons) return
      this.pointerReported = false
      this.clearFrameCursor()
      if (this.leaveTimer !== undefined) return
      this.cancelPendingMove()
      this.leaveTimer = setTimeout(() => { this.leaveTimer = undefined; if (!this.disposed) this.enqueue({ kind: 'leave' }) }, 0)
    })
    // B4 / Row 662: forward right-click to the page first; open the Room Browser context menu only if the page did not handle it.
    on('contextmenu', event => {
      this.arrestKernelScrollGlide()
      event.preventDefault()
      const mouse = event as MouseEvent
      if (this.suppressSelectAllContextMenu && mouse.button !== 2 && (event as PointerEvent).pointerType !== 'touch') {
        this.clearSelectAllContextMenuSuppression()
        return
      }
      const hit = element(event)
      if (!hit) return
      let cx = mouse.clientX, cy = mouse.clientY
      let cur: Document | null = doc
      for (let depth = 0; cur && cur !== this.doc && depth < 512; depth++) {
        let frameEl: HTMLElement | null = null
        try { frameEl = cur.defaultView?.frameElement as HTMLElement | null } catch { frameEl = null }
        if (!frameEl) break
        const box = frameEl.getBoundingClientRect()
        const style = frameEl.ownerDocument.defaultView?.getComputedStyle(frameEl)
        const padLeft = Number.parseFloat(style?.paddingLeft ?? '0') || 0
        const padTop = Number.parseFloat(style?.paddingTop ?? '0') || 0
        const scaleX = frameEl.offsetWidth ? box.width / frameEl.offsetWidth : 1
        const scaleY = frameEl.offsetHeight ? box.height / frameEl.offsetHeight : 1
        cx = box.left + (cx + frameEl.clientLeft + padLeft) * scaleX
        cy = box.top + (cy + frameEl.clientTop + padTop) * scaleY
        cur = frameEl.ownerDocument
      }
      const rect = this.frame.getBoundingClientRect()
      const baseW = this.doc?.documentElement?.clientWidth || rect.width || 1
      const baseH = this.doc?.documentElement?.clientHeight || rect.height || 1
      const clientX = rect.left + cx * (rect.width > 0 ? rect.width / baseW : 1)
      const clientY = rect.top + cy * (rect.height > 0 ? rect.height / baseH : 1)
      const el = hit.el as HTMLElement
      const localEditable = Boolean(
        (el.localName === 'textarea' && !(el as HTMLTextAreaElement).disabled && !(el as HTMLTextAreaElement).readOnly)
        || (el.localName === 'input' && !(el as HTMLInputElement).disabled && !(el as HTMLInputElement).readOnly && !['button', 'submit', 'reset', 'checkbox', 'radio', 'file', 'image', 'range', 'color', 'hidden'].includes(((el as HTMLInputElement).type || 'text').toLowerCase()))
        || el.isContentEditable,
      )
      const localSelection = this.contextSelectionText(doc, el)
      // The click offset is read before the local scroll settles (the kernel's page is where the person saw it).
      const at = offset(hit.el, mouse)
      this.handoffScrollToKernel()
      this.enqueue({ kind: 'click', node_id: hit.id, ...at, button: 'right' }, undefined, reply => {
        if (this.disposed || !this.onContextMenu) return
        const raw = (reply as { context_menu?: unknown } | undefined)?.context_menu
        const info = raw && typeof raw === 'object' && typeof (raw as Mirror2ContextMenuInfo).handled === 'boolean' ? raw as Mirror2ContextMenuInfo : undefined
        if (info?.handled === true) return
        const linkUrl = typeof info?.link_url === 'string' && /^https?:\/\//i.test(info.link_url) ? info.link_url : undefined
        const editable = typeof info?.editable === 'boolean' ? info.editable : localEditable
        const selectionText = typeof info?.selection_text === 'string' ? info.selection_text : localSelection
        this.onContextMenu({ clientX, clientY, ...(linkUrl ? { linkUrl } : {}), editable, selectionText, canSelectAll: true, targetNodeId: hit.id })
      })
    })
    const selecting = (el: Element): boolean => {
      if (composedClosest(el, 'input,textarea,button,select')) return false
      if ((el as HTMLElement).isContentEditable) return false
      const ce = el.closest('[contenteditable]')
      if (ce && ce.getAttribute('contenteditable')?.trim().toLowerCase() !== 'false') return false
      return selectionOverlaps(doc.getSelection(), el)
    }
    const multiClickEditing = (el: Element, detail: number): boolean => {
      if (detail < 2) return false
      const field = el.closest('input,textarea') as HTMLInputElement | HTMLTextAreaElement | null
      if (field) {
        try { return field.selectionStart !== null && field.selectionEnd !== null && field.selectionStart !== field.selectionEnd } catch { return false }
      }
      const ce = el.closest('[contenteditable]')
      return Boolean(ce && ce.getAttribute('contenteditable')?.trim().toLowerCase() !== 'false' && selectionOverlaps(doc.getSelection(), el))
    }
    // A drag or multi-click word/line selection inside an editor focused it here only: its range goes now instead of a collapsing click.
    // A select or picker opens the viewer's own UI; its committed state goes as `set` (the kernel's popup never opens).
    on('click', event => {
      const hit = element(event)
      if (pressed && !pressed.el.isConnected) {
        const sameInteractive = Boolean(hit && pressed.interactive && pressed.interactive.isConnected && composedContains(pressed.interactive, hit.el))
        if (!sameInteractive) { event.preventDefault(); pressed = null; dragged = false; clearMousePress(); this.pointerFocus = null; return }
        pressed = null
      }
      if (hit && picked(hit.el)) { clearMousePress(); flushPointerFocus(); return }
      const directToggle = Boolean(hit && !dragged && !selecting(hit.el) && this.toggleInputOf(hit.el, false) && !composedClosest(hit.el, 'a[href]'))
      if (!directToggle) event.preventDefault()
      const multiEdit = Boolean(hit && multiClickEditing(hit.el, (event as MouseEvent).detail))
      if (!hit || dragged || multiEdit || selecting(hit.el)) {
        clearMousePress()
        flushPointerFocus()
        if (dragged || multiEdit) {
          this.syncRange()
          if (multiEdit) this.syncSelection(doc)
        }
        pressed = null; dragged = false; return
      }
      // The kernel's click focuses what the viewer's press focused: no separate round trip before it.
      const box = pressed?.el === hit.el ? pressed.box : undefined; pressed = null
      const at = offset(hit.el, event as MouseEvent, box)
      const checkedEchoIds = this.applyCheckedEcho(hit.el, true, directToggle)
      this.focusLabeledControl(hit.el)
      clearMousePress(); this.pointerFocus = null; this.pressed = [(event as MouseEvent).clientX, (event as MouseEvent).clientY]; this.handoffScrollToKernel()
      // A hover that has not left yet would only hold up the click, which names the place itself.
      if (this.queue.length) this.queue = this.queue.filter(entry => !pointerOnly(entry.action))
      this.enqueue({ kind: 'click', node_id: hit.id, ...at }, undefined, undefined, undefined, undefined, checkedEchoIds)
    })
    // Protocol 492: focus transitions and committed control state, not inferred from clicks or keys.
    on('focusin', event => {
      if (isPhoneKeyboardActive()) {
        const ed = this.editableMirrorControl(event.composedPath()[0] ?? null)
        if (ed) this.attachMirrorPhoneKeyboard(ed)
        else if (this.phoneKeyboardTarget) this.releaseMirrorPhoneKeyboard()
      }
      const id = this.ids.get(event.composedPath()[0] as Node); if (this.applying || !id || this.records.get(id)?.kind !== 'element' || id === this.focusSent) return; if (origin || mousePress) { this.pointerFocus = id; return } this.focusSent = id; this.enqueue({ kind: 'focus', node_id: id })
    })
    // Focus left to nothing (not to another control, not the viewer window losing focus): the kernel blurs too.
    on('focusout', event => {
      const node = event.composedPath()[0] as Element, id = this.ids.get(node)
      if (!this.applying && id && this.composingId === id) {
        this.composingId = null
        if (this.localEcho?.id !== id) {
          const form = this.records.get(id)?.form
          if (form) { const prev = this.applying; this.applying = true; try { this.form(node, form) } finally { this.applying = prev } }
        }
      }
      if (this.phoneKeyboardTarget && !(event as FocusEvent).relatedTarget) {
        const prevTarget = this.phoneKeyboardTarget
        setTimeout(() => {
          if (this.disposed || this.phoneKeyboardTarget !== prevTarget) return
          const parentDoc = this.container.ownerDocument
          const parentActive = parentDoc.activeElement
          const keepOnParent = (parentActive && (parentActive === this.frame || parentActive.closest?.('[data-phone-keyboard], [data-phone-field-dictation]')))
            || (isPhoneFieldDictating() && (!parentActive || parentActive === parentDoc.body || parentActive === parentDoc.documentElement))
          if (keepOnParent) {
            const active = this.active()
            if (active && this.editableMirrorControl(active)) return
          }
          this.releaseMirrorPhoneKeyboard()
        }, 0)
      }
      if (this.applying || !id || (event as FocusEvent).relatedTarget) return
      setTimeout(() => { const active = this.active(); if (this.disposed || this.applying || !this.doc?.hasFocus() || active === node || active && active !== active.ownerDocument.body && active !== active.ownerDocument.documentElement && active.localName !== 'iframe' || this.focusSent !== id) return; this.focusSent = null; this.enqueue({ kind: 'blur', node_id: id }) }, 0)
    })
    on('input', this.pickedInput)
    on('change', this.committed)
    on('mousedown', event => {
      this.arrestKernelScrollGlide()
      this.clearSelectAllContextMenuSuppression()
      const button = (event as MouseEvent).button
      if (button === 1) { event.preventDefault(); return }
      // On touch devices, synthesized mousedown -> focusin -> mouseup -> click fires after pointerup cleared `origin`;
      // hold focusin until click arrives (or flush it next tick if no click follows) so touch taps never send a redundant focus RPC.
      if (button === 0 && !origin) {
        clearMousePress()
        mousePress = true
        mousePressTimer = setTimeout(() => { mousePressTimer = undefined; mousePress = false; if (!origin) flushPointerFocus() }, 0)
      }
    })
    // Row 661: middle-click opens links in a new background tab (suppresses viewer autoscroll and forwards button: 'middle').
    on('auxclick', event => {
      this.arrestKernelScrollGlide()
      event.preventDefault()
      const mouse = event as MouseEvent
      if (mouse.button !== 1) return
      if (pressed && !pressed.el.isConnected) { pressed = null; return }
      const hit = element(event)
      if (!hit) { pressed = null; return }
      const box = pressed?.el === hit.el ? pressed.box : undefined; pressed = null
      const at = offset(hit.el, mouse, box)
      this.settleLocalScroll()
      this.enqueue({ kind: 'click', node_id: hit.id, ...at, button: 'middle' })
    })
    on('dragstart', event => event.preventDefault())
    on('submit', event => event.preventDefault())
    const subtreeWheel = (event: Event): boolean => event.composedPath().some(n => (n as Node)?.nodeType === 1 && (n as Element).getAttribute('chariox-wheel') === '1')
    // Local scrolling, eased per frame (); non-canvas opaque tiles (video, foreign stills, closed hosts)
    // and elements inside kernel-marked `chariox-wheel="1"` subtrees forward the wheel to the kernel page.
    on('wheel', event => {
      const hit = element(event), wheel = event as WheelEvent
      // Shift+wheel with only a vertical delta scrolls horizontally, as in Chrome.
      const [wheelX, wheelY] = wheel.shiftKey && !wheel.ctrlKey && !wheel.deltaX ? [wheel.deltaY, 0] : [wheel.deltaX, wheel.deltaY]
      const view = doc.defaultView!
      const viewport = { width: Math.max(1, view.innerWidth || this.currentSize[0] || 1), height: Math.max(1, view.innerHeight || this.currentSize[1] || 1) }
      const forwardStep = (targetHit: { id: string; el: Element }): void => {
        event.preventDefault()
        if (this.wheelRestTarget !== targetHit.id) { this.wheelRest = new WheelScrollAccumulator(); this.wheelRestTarget = targetHit.id }
        const delta = this.wheelRest.take(wheelX, wheelY, wheel.deltaMode, viewport)
        if (!delta) return
        this.forwardedWheelAt = performance.now()
        this.forwardedWheelDir = [Math.sign(delta.delta_x), Math.sign(delta.delta_y)]
        this.settleLocalScroll()
        this.enqueue({ kind: 'scroll', node_id: targetHit.id, ...offset(targetHit.el, wheel), ...delta })
      }
      const hitRecord = hit ? this.records.get(hit.id) : undefined
      // Native <video> and <audio> tiles never scroll internally: unless the page owns the wheel (`pageWheel`),
      // wheeling over them scrolls the enclosing mirrored document locally instead of stalling on tile/region round trips.
      // Interactive opaque tiles (canvas, foreign iframes) take the wheel themselves (c#1207, c#1195, c#1216).
      let forward = hitRecord?.kind === 'tile' && !(!hitRecord.ns && (hitRecord.tag === 'video' || hitRecord.tag === 'audio'))
      // Y3-C1a + Row 1106: the page's own script takes the wheel on the whole document (`pageWheel`) or on a
      // kernel-marked subtree (`chariox-wheel="1"`, including interactive `<canvas>` tiles): as in Chrome, the
      // wheel reaches the kernel's page instead of scrolling the mirror copy locally.
      // A protected field (a mask: no node the viewer may name) keeps the copy's own scrolling.
      if (!forward && hit && !wheel.ctrlKey && (doc === this.doc && this.pageWheel || subtreeWheel(event))) {
        forwardStep(hit)
        return
      }
      if (!forward) {
        if (doc === this.doc && this.kernelScrollGlide) this.cancelKernelScrollGlide(true)
        const hitTarget = target(event)
        const rootDoc = this.doc, rootView = rootDoc?.defaultView
        const x = view.scrollX, y = view.scrollY
        const rx = rootView?.scrollX ?? 0, ry = rootView?.scrollY ?? 0
        const taken = this.wheel.take(wheel, hitTarget, undefined, this.pageWheel ? undefined : (rootDoc ?? undefined))
        if (taken === 'scrolled') event.preventDefault()
        this.localScrollAt = performance.now(); this.scrollCooldownSuppressed = false
        if (rootDoc && (this.wheel.rootTarget(rootDoc) || Boolean(rootView && (rootView.scrollX !== rx || rootView.scrollY !== ry)))) this.localRootScrollAt = this.localScrollAt
        if (taken !== 'page' && !wheel.ctrlKey) {
          // Row 2564: a wheel before any pointer move is the first word of where the pointer rests.
          if (!wheel.buttons && !this.pointerReported && this.pendingMove === null) this.queueHoverMove(doc, wheel.clientX, wheel.clientY, null)
          const moved = this.wheel.lastMoved()
          const rootMoved = (doc === this.doc && this.wheel.rootTarget(doc) !== null) || view.scrollX !== x || view.scrollY !== y
          const dx = wheel.shiftKey && !wheel.deltaX ? wheel.deltaY : wheel.deltaX
          const dy = wheel.shiftKey && !wheel.deltaX ? 0 : wheel.deltaY
          // A wheel chained from a child frame into the top document leaves the child unmoved: the top document owns it.
          const topMoved = !!rootDoc && rootDoc !== doc && Boolean(this.wheel.rootTarget(rootDoc) || rootView && (rootView.scrollX !== rx || rootView.scrollY !== ry))
          const ownerEl = moved ?? (rootMoved ? doc.scrollingElement ?? doc.documentElement : topMoved ? rootDoc!.scrollingElement ?? rootDoc!.documentElement : this.wheelOwner(hitTarget, doc, dx, dy))
          if (ownerEl) {
            const od = ownerEl.ownerDocument, ownerDoc = ownerEl === od.scrollingElement || ownerEl === od.documentElement || (ownerEl === od.body && !isIndependentBodyScroller(ownerEl)) ? od : null
            const owner: Node = ownerDoc ?? ownerEl
            this.localScrollByTarget.set(owner, this.localScrollAt)
            this.applied.delete(owner)
            if (ownerDoc === this.doc) {
              this.localRootScrollAt = this.localScrollAt
              this.deferredRoot = null
            } else {
              this.deferred.delete(ownerEl)
              if (ownerDoc) this.deferred.delete(ownerDoc.documentElement)
            }
          }
        }
        // Nothing here scrolls (a map page): the kernel's page owns the wheel, as it does for a tile.
        forward = taken === 'page'
      }
      if (!hit || !forward) return
      forwardStep(hit)
    })
    on('scroll', this.scrolled)
    // An on-screen keyboard may report Shift while it only capitalises the next letter: there Shift+Enter needs a Shift key press.
    let shiftPressed = false, repeated: ReturnType<typeof keyAction> = null
    on('keyup', event => { if ((event as KeyboardEvent).key === 'Shift') shiftPressed = false })
    on('keydown', event => {
      this.cancelKernelScrollGlide(true)
      const { key, shiftKey, ctrlKey, metaKey, altKey, isComposing, keyCode } = event as KeyboardEvent
      if (key === 'Shift') shiftPressed = true
      if (event.isTrusted && isPhoneKeyboardActive() && !ctrlKey && !metaKey && !altKey && (key.length === 1 || key === 'Backspace' || key === 'Escape')) {
        notifyBrowserHardwareKey(key)
      }
      // Keys while composing belong to the viewer's IME (candidates, confirmation); its range is
      // not the kernel's either. The committed text travels on compositionend.
      repeated = null
      if (event.defaultPrevented || isComposing || keyCode === 229) return
      this.clearSelectAllContextMenuSuppression()
      if (isPaneKey(event as KeyboardEvent)) { event.preventDefault(); leavePageByPaneKey(this.frame); return }
      if (this.leavesPage(event as KeyboardEvent)) { event.preventDefault(); focusBeyond(this.frame, shiftKey); return }
      const tabShortcut = browserTabShortcut(event as KeyboardEvent)
      if (tabShortcut) { event.preventDefault(); this.container.dispatchEvent(new CustomEvent(browserTabShortcutEvent, { bubbles: true, detail: tabShortcut })); return }
      const direction = historyShortcut(event as KeyboardEvent)
      if (direction) { event.preventDefault(); this.container.dispatchEvent(new CustomEvent(browserHistoryEvent, { bubbles: true, detail: direction })); return }
      this.flushRangeSync()
      const active = this.active()
      // Modified navigation chords (Ctrl/Alt/Meta+Arrows/Home/End/Page)
      // move a contenteditable caret natively in the viewer; sync the resulting collapsed caret
      // to the kernel on the next tick or ahead of the next input/delta.
      if (isEditableElement(active) && EDITABLE_NAV_KEYS.has(key) && (ctrlKey || metaKey || altKey)) {
        this.markEditableCaret(doc)
        return
      }
      this.syncRange()
      if (ctrlKey || metaKey || altKey) {
        if ((ctrlKey || metaKey) && !altKey && !shiftKey && /^f$/i.test(key)) this.requestFullMirror()
        const chord = mirrorPageShortcut(event as KeyboardEvent)
        if (chord) { event.preventDefault(); this.syncSelection(doc); this.rangeHold = null; this.supersedeLocalEcho(); this.enqueue(chord); return }
        if ((ctrlKey || metaKey) && !altKey && !shiftKey && /^a$/i.test(key)) {
          this.markSelectAllContextMenuSuppression()
          if (this.kept.size > 0 && !isTextRangeField(active) && !isEditableElement(active)) {
            this.pendingSelectAll = { doc }
            this.requestFullMirror()
          }
        }
        if (isTextRangeField(active) && isInputRangeChord(event as KeyboardEvent)) this.markRangeSync(active)
        return
      }
      if (key === 'F3') this.requestFullMirror()
      if (!['Shift', 'Control', 'Meta', 'Alt'].includes(key)) this.pendingSelectAll = null
      // A select or picker keeps its keys (typeahead, arrows, its popup): the committed state goes as `set`.
      // Segmented temporal inputs (date/time/datetime-local/month/week) also keep Tab/Shift+Tab for internal sub-fields.
      if (active && picked(active) && key !== 'Enter' && (key !== 'Tab' || segmentedPicked(active))) return
      // Page keys scroll a non-editable viewer copy natively; inside text/editable fields they
      // travel in key-queue order behind in-flight typed letters so Shift+PageUp selects every
      // letter typed before it instead of the viewer's unconfirmed subset.
      // Ordinary physical keys use the existing native key path. Page keydown
      // handlers (including deferred search widgets) run before insertion.
      // Paste and IME keep beforeinput/composition's committed text path.
      const editablePageKey = (key === 'PageUp' || key === 'PageDown') && Boolean(active && (
        active.localName === 'textarea'
        || (active.localName === 'input' && ['', 'text', 'search', 'email', 'url', 'password', 'tel', 'number'].includes(((active as HTMLInputElement).type || 'text').toLowerCase()))
        || isEditableElement(active)
      ))
      const action = keyAction(key, shiftKey && (key !== 'Enter' || shiftPressed || !touchFirst()))
        ?? (editablePageKey ? { kind: 'key' as const, key: shiftKey ? `Shift+${key}` : key } : null)
      // While macOS offers a held key's other letters (é for e) it types no repeats: only one that it does type goes out (beforeinput).
      if (action?.kind === 'key' && (event as KeyboardEvent).repeat && [...key].length === 1 && key !== ' ' && (isTextRangeField(active) || isEditableElement(active)) && /Mac/.test(navigator.platform)) { repeated = action; return }
      if (action) {
        event.preventDefault()
        // Any forwarded key may scroll the kernel's page (Space, arrows, a focus jump): the kernel owns scroll from here.
        this.handoffScrollToKernel()
        this.rangeHold = null
        if (editablePageKey) this.supersedeLocalEcho()
        const echoed = this.applyLocalEcho(active, action)
        const checkedEchoIds = !echoed && action.kind === 'key' && action.key === ' ' ? this.applyCheckedEcho(active, false) : undefined
        if (!echoed && this.localEcho && this.localEcho.pending === 0) this.scheduleLocalEchoReconcile(180)
        this.enqueue(action, echoed, undefined, undefined, undefined, checkedEchoIds)
      } else {
        // Settle any active wheel glide before Chromium's native PageDown/PageUp scroll starts from here.
        if (key === 'PageDown' || key === 'PageUp') this.wheel.settle()
      }
    })
    let composed: string | null = null
    // Deletions the key handler leaves native (modified Backspace/Delete, cut) travel as the
    // kernel's editing keys; a range (synced first) goes as a whole.
    const ranged = (): boolean => { const field = this.active() as HTMLInputElement | null; return typeof field?.selectionStart === 'number' ? field.selectionStart !== field.selectionEnd : doc.getSelection()?.isCollapsed === false || this.selectedText(doc) !== null }
    on('beforeinput', event => {
      const input = event as InputEvent; event.preventDefault()
      if (input.isComposing || input.inputType.includes('Composition')) return
      const history = HISTORY[input.inputType]; if (history) { this.flushRangeSync(); this.syncRange(); this.syncSelection(doc); this.rangeHold = null; this.supersedeLocalEcho(); this.enqueue(history); return }
      if (input.inputType.startsWith('delete')) {
        this.flushRangeSync(); this.syncRange(); this.syncSelection(doc); this.rangeHold = null
        if (ranged()) {
          const echoed = this.applyLocalTextEcho(this.active(), '')
          if (!echoed) this.supersedeLocalEcho()
          this.enqueue({ kind: 'key', key: 'Delete' }, echoed)
        } else {
          this.supersedeLocalEcho()
          for (const key of DELETIONS[input.inputType] ?? []) this.enqueue({ kind: 'key', key })
        }
        return
      }
      if (input.inputType === 'insertLineBreak' || input.inputType === 'insertParagraph') { this.flushRangeSync(); this.syncRange(); this.syncSelection(doc); this.rangeHold = null; this.supersedeLocalEcho(); this.enqueue({ kind: 'key', key: 'Enter' }); return }
      const data = input.data ?? (input.inputType.startsWith('insertFromPaste') || input.inputType === 'insertFromDrop' ? input.dataTransfer?.getData('text/plain') : null)
      if (data === composed || !data) return
      if (repeated?.kind === 'key' && input.inputType === 'insertText' && data === repeated.key) {
        this.handoffScrollToKernel(); this.rangeHold = null
        this.enqueue(repeated, this.applyLocalEcho(this.active(), repeated)); return
      }
      this.flushRangeSync(); this.syncRange(); this.syncSelection(doc); this.rangeHold = null
      const chunks = this.textChunks(data)
      const echoed = chunks.length ? this.applyLocalTextEcho(this.active(), data, chunks.length) : undefined
      if (!echoed) this.supersedeLocalEcho()
      for (const chunk of chunks) this.enqueue({ kind: 'text', text: chunk }, echoed)
    })
    on('compositionend', event => {
      event.preventDefault()
      const wasComposing = this.composingId
      this.composingId = null
      const data = (event as CompositionEvent).data
      if (data) {
        composed = data; setTimeout(() => { composed = null }, 0)
        const target = this.editableEchoField(this.active())
        const chunks = this.textChunks(data)
        const echoId = target && chunks.length ? this.holdLocalEcho(target.id, target.field, target.field.value, chunks.length) : undefined
        for (const chunk of chunks) this.enqueue({ kind: 'text', text: chunk }, echoId)
      } else if (wasComposing && this.localEcho?.id !== wasComposing) {
        const element = this.dom.get(wasComposing), form = this.records.get(wasComposing)?.form
        if (element?.nodeType === 1 && form) {
          const prev = this.applying; this.applying = true
          try { this.form(element as Element, form) } finally { this.applying = prev }
        }
      }
      this.syncRange(false)
    })
    // The range a composition replaces is synced as it starts; its result is where the kernel's caret ends.
    on('compositionstart', () => {
      this.syncRange()
      const target = this.editableEchoField(this.active())
      this.composingId = target?.id ?? null
      if (target && this.localEcho && this.localEcho.id !== target.id) this.clearLocalEcho(true)
    })
    on('selectionchange', () => { if (!this.applying) this.syncSelection(doc) })
  }
  // A multiple select's option state last sent per option, until the kernel's record for it changes: two opposing
  // changes before the first echo compare with what was sent, not with the unchanged kernel record.
  private optionSent = new WeakMap<Element, boolean>()
  private pickedSent = new WeakMap<Element, string>()
  private pickedHold = new Map<string, { value: string; pending: number; confirmed: boolean; withheld?: Mirror2Form; timer?: ReturnType<typeof setTimeout> }>()
  private clearPickedHolds(): void {
    for (const hold of this.pickedHold.values()) if (hold.timer !== undefined) clearTimeout(hold.timer)
    this.pickedHold.clear()
  }
  private settlePickedHold(id: string): void {
    const hold = this.pickedHold.get(id)
    if (!hold) return
    hold.pending = Math.max(0, hold.pending - 1)
    if (hold.pending === 0 && !this.pointerDown) this.schedulePickedHoldReconcile(id)
  }
  private schedulePickedHoldReconcile(id: string): void {
    const hold = this.pickedHold.get(id)
    if (!hold || hold.pending > 0 || this.pointerDown) return
    if (hold.confirmed) { this.releasePickedHold(id); return }
    if (hold.timer !== undefined) return
    // Input acceptance replies before the mirror packet carrying its DOM effect; wait briefly for
    // the confirming form packet instead of restoring an intermediate echo during pointerup/change.
    hold.timer = setTimeout(() => {
      if (this.pickedHold.get(id) === hold) this.releasePickedHold(id)
    }, 180)
  }
  private refusePickedHold(id: string): void {
    const hold = this.pickedHold.get(id)
    if (!hold) return
    if (hold.timer !== undefined) clearTimeout(hold.timer)
    this.pickedHold.delete(id)
    const node = this.dom.get(id), form = hold.withheld ?? this.records.get(id)?.form
    if (this.disposed || node?.nodeType !== 1 || !form) return
    const prev = this.applying
    this.applying = true
    try { this.form(node as Element, form) } finally { this.applying = prev }
  }
  private releasePickedHold(id: string): void {
    const hold = this.pickedHold.get(id)
    if (!hold) return
    if (hold.timer !== undefined) clearTimeout(hold.timer)
    this.pickedHold.delete(id)
    if (this.disposed || !hold.withheld || hold.withheld.value === hold.value) return
    const node = this.dom.get(id)
    if (node?.nodeType === 1) { this.applying = true; try { this.form(node as Element, hold.withheld) } finally { this.applying = false } }
  }
  // Live picked inputs (range, color) stream `set` while dragging; `input` is composed so doc catches open ShadowRoots too.
  private pickedInput = (event: Event): void => {
    const control = event.composedPath()[0] as HTMLInputElement, id = this.ids.get(control)
    if (this.applying || !id || this.records.get(id)?.kind !== 'element' || !livePicked(control)) return
    if (this.pickedSent.get(control) === control.value) return
    this.pickedSent.set(control, control.value)
    this.enqueue({ kind: 'set', node_id: id, value: control.value })
  }
  // Committed control state (protocol 492 `set`). Bound on documents and shadow roots: `change` is not composed.
  private committed = (event: Event): void => {
    const control = event.composedPath()[0] as HTMLSelectElement & HTMLInputElement, id = this.ids.get(control)
    if (this.applying || !this.acceptsInput || !id || this.records.get(id)?.kind !== 'element' || !picked(control)) return
    if (control.localName === 'input') {
      const sent = this.pickedSent.get(control)
      this.pickedSent.delete(control)
      if (sent !== control.value) this.enqueue({ kind: 'set', node_id: id, value: control.value })
      else if (this.pickedHold.get(id)?.pending === 0) this.schedulePickedHoldReconcile(id)
    }
    else if (!control.multiple) { this.recordPickedHold(id, { selectedIndex: control.selectedIndex }); this.enqueue({ kind: 'set', node_id: id, selected_index: control.selectedIndex }, undefined, undefined, id) }
    else for (const option of Array.from(control.options)) {
      const option_id = this.ids.get(option), state = option_id ? this.records.get(option_id)?.form : undefined
      if (option_id && state && (this.optionSent.get(option) ?? state.checked) !== option.selected) {
        this.optionSent.set(option, option.selected)
        this.recordOptionHold(option_id, option.selected)
        this.enqueue({ kind: 'set', node_id: option_id, checked: option.selected }, undefined, undefined, undefined, option_id)
      }
    }
  }
  // Viewer scrolls (documents and shadow roots: element scroll events do not cross a shadow boundary).
  private scrollTargets = new Set<Node>()
  private scrollFrame = 0
  private scrollFlushQueued = false
  private pointerReported = false
  // `hit` null: what lies under the point is looked up when the move leaves.
  private queueHoverMove(doc: Document, x: number, y: number, hit: { id: string; el: Element } | null): void {
    const r = hit?.el.getBoundingClientRect()
    this.pendingMove = { doc, x, y, move: hit && r ? { kind: 'move', node_id: hit.id, x: x - r.left, y: y - r.top } : null }
    if (this.moveTimer === undefined) this.moveTimer = setTimeout(this.sendHoverMove, 12)
  }
  // Row 2564: a move names a place inside an element, so it is true only for the scroll position it was measured at. While the
  // viewer scrolls it waits; once the scroll is at rest and sent, the pointer's place is looked up anew and reported once.
  private isCurrentDocument(doc: Document): boolean {
    let cur: Document | null = doc
    for (let depth = 0; cur && depth < 32; depth++) {
      if (cur === this.doc) return true
      let frameEl: Element | null = null
      try { frameEl = cur.defaultView?.frameElement ?? null } catch { return false }
      if (!frameEl || !frameEl.isConnected) return false
      cur = frameEl.ownerDocument
    }
    return false
  }
  private sendHoverMove = (): void => {
    this.moveTimer = undefined
    const pending = this.pendingMove
    if (!pending || this.disposed || this.pointerDown || !this.isCurrentDocument(pending.doc)) { this.pendingMove = null; return }
    const rest = this.localScrollAt + HOVER_SCROLL_REST_MS - performance.now()
    // The scroll that brought this element under the pointer goes first: the kernel drops a move to one out of view.
    if (rest <= 0 && this.scrollTargets.size) this.flushScrollTargets()
    // A scroll_to still queued takes in later positions, ahead of a move queued behind it.
    if (rest > 0 || this.queue.some(entry => entry.action.kind === 'scroll_to')) {
      pending.move = null
      this.moveTimer = setTimeout(this.sendHoverMove, Math.max(12, rest))
      return
    }
    this.pendingMove = null
    const move = pending.move ?? this.moveAtPoint(pending.doc, pending.x, pending.y)
    if (!move) return
    this.pointerReported = true
    this.enqueue(move)
  }
  private moveAtPoint(doc: Document, x: number, y: number): Extract<Mirror2Action, { kind: 'move' }> | null {
    if (!this.isCurrentDocument(doc)) return null
    let hitEl: Element | null = doc.elementFromPoint?.(x, y) ?? null
    for (let depth = 0; hitEl?.shadowRoot?.elementFromPoint && depth < 32; depth++) {
      const inner = hitEl.shadowRoot.elementFromPoint(x, y)
      if (!inner || inner === hitEl) break
      hitEl = inner
    }
    let found: { id: string; el: Element } | null = null
    for (let el: Element | null = hitEl, depth = 0; el && depth < 512; el = this.composedParent(el), depth++) {
      const id = this.ids.get(el)
      if (id) {
        const kind = this.records.get(id)?.kind
        if (kind === 'mask') return null
        if (!found && kind !== 'text') found = { id, el }
      }
    }
    if (!found) return null
    const r = found.el.getBoundingClientRect()
    return { kind: 'move', node_id: found.id, x: x - r.left, y: y - r.top }
  }
  private flushScrollTargets(): void {
    const targets = this.scrollTargets; this.scrollTargets = new Set()
    for (const target of targets) this.sendScrollPosition(target)
    if (!this.scrollSyncPending()) this.regionSlots?.scrollSynced?.()
  }
  private wheelWritten(el: Element): void {
    if (this.disposed || this.applying) return
    const doc = el.ownerDocument
    const target: Node = el === doc.scrollingElement || el === doc.documentElement || (el === doc.body && !isIndependentBodyScroller(el)) ? doc : el
    const now: [number, number] = target === doc ? [doc.defaultView?.scrollX ?? 0, doc.defaultView?.scrollY ?? 0] : [el.scrollLeft, el.scrollTop]
    this.recordLocalScroll(target, now, true)
  }
  private scrolled = (event: Event): void => {
    const target = event.target as Node, kernel = this.applied.get(target)
    const now: [number, number] = target.nodeType === 9 ? [(target as Document).defaultView?.scrollX ?? 0, (target as Document).defaultView?.scrollY ?? 0] : [(target as Element).scrollLeft, (target as Element).scrollTop]
    if (this.applying || kernel && Math.abs(kernel[0] - now[0]!) < 1 && Math.abs(kernel[1] - now[1]!) < 1) return
    this.recordLocalScroll(target, now, false)
  }
  private recordLocalScroll(target: Node, now: readonly [number, number], fromWheel: boolean): void {
    this.applied.delete(target)
    // The viewer's own scroll is the last writer of this scroller.
    this.deferred.delete(target); if (target.nodeType === 9) this.deferred.delete((target as Document).documentElement)
    if (target === this.doc) { this.cancelKernelScrollGlide(false); this.deferredRoot = null; this.clearAtRestAnchor() }
    const at = performance.now()
    this.localScrollAt = at; this.kernelOwnsScroll = false; this.scrollCooldownSuppressed = false
    this.localScrollByTarget.set(target, at); this.kernelOwnsByTarget.set(target, false)
    if (target === this.doc) {
      this.localRootScrollAt = at
      if (!fromWheel) this.keepPlaceWhileScrolling()
    }
    const sent = this.scrollSentByTarget.get(target)
    const alreadySent = !fromWheel && !!sent && sent[0] === now[0] && sent[1] === now[1]
    if (!alreadySent) {
      this.scrollTargets.add(target)
      // Flush the first scroll in a frame via microtask (avoiding an extra +16.7ms rAF delay after
      // Mirror2Wheel's own rAF step), then pace follow-up scrolls within the same frame to the next rAF.
      if (!this.scrollFrame && !this.scrollFlushQueued) {
        this.scrollFlushQueued = true
        const pace = () => {
          this.scrollFrame = requestAnimationFrame(() => {
            this.scrollFrame = 0
            if (!this.disposed && this.scrollTargets.size) { this.flushScrollTargets(); pace() }
          })
        }
        queueMicrotask(() => {
          this.scrollFlushQueued = false
          if (this.disposed || !this.scrollTargets.size) return
          this.flushScrollTargets()
          if (!this.scrollFrame) pace()
        })
      }
    }
    this.regionSlots?.suspendForScroll?.(target)
  }
  private sendScrollPosition(target: Node): void {
    const doc = target.nodeType === 9 ? target as Document : null, id = this.ids.get(target)
    if (doc) {
      const x = doc.defaultView?.scrollX ?? 0, y = doc.defaultView?.scrollY ?? 0
      this.scrollSentByTarget.set(target, [x, y])
      this.enqueue({ kind: 'scroll_to', node_id: doc === this.doc ? null : id ?? null, x, y })
    } else if (id) {
      const x = (target as Element).scrollLeft, y = (target as Element).scrollTop
      this.scrollSentByTarget.set(target, [x, y])
      this.enqueue({ kind: 'scroll_to', node_id: id, x, y })
    }
  }

  // A wheel step the kernel's page takes (an opaque region) must add to the scroll the steps before it began: the viewer's
  // eased scroll finishes now and its position goes out ahead of the step, so no later position write takes the step back.
  private settleLocalScroll(): void {
    // The kernel's page scrolls from here: its positions reach the viewer at once, the next step aims at the page as it moves.
    const prev = this.applying
    this.applying = true
    let settled: Element[] = []
    try {
      settled = this.wheel.settle()
      for (const el of settled) {
        const doc = el.ownerDocument, target: Node = el === doc.scrollingElement || el === doc.documentElement || (el === doc.body && !isIndependentBodyScroller(el)) ? doc : el
        this.scrollTargets.delete(target)
        this.applied.set(target, target === doc ? [doc.defaultView!.scrollX, doc.defaultView!.scrollY] : [el.scrollLeft, el.scrollTop])
      }
    } finally { this.applying = prev }
    if (this.scrollFrame) { cancelAnimationFrame(this.scrollFrame); this.scrollFrame = 0 }
    const targets = new Set<Node>(this.scrollTargets)
    this.scrollTargets = new Set()
    for (const el of settled) {
      const doc = el.ownerDocument, target: Node = el === doc.scrollingElement || el === doc.documentElement || (el === doc.body && !isIndependentBodyScroller(el)) ? doc : el
      this.sendScrollPosition(target)
    }
    for (const target of targets) {
      this.applied.set(target, target.nodeType === 9 ? [(target as Document).defaultView?.scrollX ?? 0, (target as Document).defaultView?.scrollY ?? 0] : [(target as Element).scrollLeft, (target as Element).scrollTop])
      this.sendScrollPosition(target)
    }
    this.clearScrollOwnership()
  }
  // A click or key forwarded to the kernel may scroll the page (Space, ArrowDown, anchor/button jump):
  // flush any pending local scroll ahead of it and drop the 500ms post-scroll cooldown while still
  // waiting for any in-flight scroll_to reply to protect against older packets.
  private handoffScrollToKernel(): void {
    // The kernel root position saved during the cooldown survives the settle: the handoff applies it (c#1185).
    const savedRoot = this.deferredRoot
    this.settleLocalScroll()
    this.deferredRoot ??= savedRoot
    if (this.scrollPendingForDoc()) {
      // Scrollers with a scroll_to still in flight stay the viewer's until it is answered (older reports would snap them back);
      // the answer then hands them over at once, without a post-scroll cooldown.
      this.scrollCooldownSuppressed = true
      for (const q of [...this.scrollReplies, ...this.queue]) {
        if (q.epoch.document_id !== this.documentId || q.action.kind !== 'scroll_to') continue
        const target = q.action.node_id === null ? this.doc : this.dom.get(q.action.node_id)
        if (target) this.kernelOwnsByTarget.set(target, false)
      }
    } else this.flushDeferredScrolls()
  }
  // c#1360: a widget drag arrests active wheel glides where they are (no jump away from the pointer) and sends their live
  // positions ahead of the drag; a scroller with a scroll_to in flight stays the viewer's until it is answered, so stale
  // pre-arrest kernel positions cannot bounce the page mid-drag.
  private arrestLocalScroll(): void {
    const stopped = this.wheel.stop()
    if (this.scrollFrame) { cancelAnimationFrame(this.scrollFrame); this.scrollFrame = 0 }
    const targets = new Set<Node>(this.scrollTargets)
    this.scrollTargets = new Set()
    for (const el of stopped) {
      const doc = el.ownerDocument
      targets.add(el === doc.scrollingElement || el === doc.documentElement || (el === doc.body && !isIndependentBodyScroller(el)) ? doc : el)
    }
    for (const target of targets) {
      this.applied.set(target, target.nodeType === 9 ? [(target as Document).defaultView?.scrollX ?? 0, (target as Document).defaultView?.scrollY ?? 0] : [(target as Element).scrollLeft, (target as Element).scrollTop])
      this.sendScrollPosition(target)
    }
    this.localScrollAt = this.localRootScrollAt = this.scrollAnsweredAt = -Infinity
    this.localScrollByTarget = new WeakMap(); this.scrollAnsweredByTarget = new WeakMap()
    if (this.scrollPendingForDoc()) {
      this.scrollCooldownSuppressed = true
      for (const q of [...this.scrollReplies, ...this.queue]) {
        if (q.epoch.document_id !== this.documentId || q.action.kind !== 'scroll_to') continue
        const target = q.action.node_id === null ? this.doc : this.dom.get(q.action.node_id)
        if (target) this.kernelOwnsByTarget.set(target, false)
      }
    } else {
      this.clearScrollOwnership()
      this.scheduleDeferredScrollFlush()
    }
  }
  // ---- resources
  // A face whose bytes have not arrived points at an empty Blob: Chromium fetches a face only for text in its unicode-range,
  // so the faces the native page never loaded stay `unloaded` as there, and only a face the text needs fails until its bytes arrive.
  // Each resource has its own Blob: Chromium shares a font fetch by URL, so one failed face would fail every face naming the same URL.
  private substitute(raw: string): string { return kernelScriptingCss(raw).replace(styledResourcePattern, (_match, key: string, suffix: string) => `url("${this.resources.get(key) ?? this.placeholder(key)}")${suffix ?? ''}`) }
  private placeholder(key: string): string {
    let url = this.placeholders.get(key)
    if (!url) { url = URL.createObjectURL(new Blob([])); this.placeholders.set(key, url) }
    return url
  }
  private clearPlaceholders(): void { for (const url of this.placeholders.values()) URL.revokeObjectURL(url); this.placeholders.clear() }
  private keysOf(raw: string): string[] { return [...raw.matchAll(resourcePattern)].map(m => m[1]!) }
  private async addResource(resource: Mirror2Resource, ops?: Mirror2Op[]): Promise<void> {
    const bytes = bytesOf(resource.data_base64)
    if (await digest(bytes) !== resource.resource_id) throw Error('mirror resource digest')
    // A tile can disappear on the same update that inserts its replacement.
    // Avoid a separate blob fetch before that image can paint.
    if (resource.mime_type === 'image/png' && resource.data_base64.length <= BULK_ACK_BYTES && this.counts.tile > 0 &&
      ops?.some(op => op.op === 'children' && op.nodes.some(node => node.tag === 'img' && node.res === resource.key))) {
      this.setResource(resource, `data:image/png;base64,${btoa(atob(resource.data_base64))}`)
      return
    }
    const blob = new Blob([bytes as Uint8Array<ArrayBuffer>], { type: resource.mime_type })
    if (resource.mime_type.startsWith('font/')) this.fontCache.remember(resource.resource_id, blob)
    this.setResource(resource, resource.mime_type === 'image/svg+xml' ? `data:image/svg+xml;base64,${resource.data_base64}` : URL.createObjectURL(blob))
  }
  // A font named by digest: the bytes this subscription already holds, under this document's key.
  private addRetained(resource: Mirror2Resource): void {
    const blob = this.fontCache.take(resource.resource_id)
    if (!blob || blob.type !== resource.mime_type) throw Error('mirror retained font unknown')
    this.setResource(resource, URL.createObjectURL(blob))
  }
  private setResource(resource: Mirror2Resource, url: string): void {
    const old = this.resources.get(resource.key); if (old?.startsWith('blob:')) URL.revokeObjectURL(old)
    const sprite = this.sprites.get(resource.key); if (sprite) URL.revokeObjectURL(sprite); this.sprites.delete(resource.key)
    // SVG stays an image: data: URLs have an opaque origin if ever opened top-level.
    this.resourceAt = performance.now()
    this.resources.set(resource.key, url)
  }
  // Slices of one resource arrive in order; the digest covers the whole.
  private assemble(resource: Mirror2Resource): Mirror2Resource | null {
    if (resource.total === undefined) return resource
    const partial = resource.offset === 0 ? { ...resource, data_base64: '' } : this.slices.get(resource.key)
    if (!partial || partial.data_base64.length !== resource.offset || partial.resource_id !== resource.resource_id || partial.mime_type !== resource.mime_type || partial.total !== resource.total) throw Error('mirror resource slice out of order')
    partial.data_base64 += resource.data_base64
    if (partial.data_base64.length < resource.total) { this.slices.set(resource.key, partial); return null }
    this.slices.delete(resource.key)
    return { key: resource.key, resource_id: resource.resource_id, mime_type: resource.mime_type, data_base64: partial.data_base64 }
  }
  private restyle(entry: Styled): void {
    if (entry.kind === 'css') { if (entry.fontStyle) entry.fontStyle.paint(text => this.substitute(text)); else entry.node.textContent = this.substitute(entry.raw) }
    else if (entry.kind === 'attr') { entry.node.setAttribute('style', this.substitute(entry.raw)); if (entry.node === entry.node.ownerDocument?.documentElement) this.scrollAnchoring(entry.node.ownerDocument); const record = this.records.get(this.ids.get(entry.node) ?? ''); if (record) this.opaqueLayout(record, entry.node); keepRegionSurfaceLayout(entry.node as HTMLElement) }
    else {
      const adoptedEntry = entry as Extract<Styled, { kind: 'adopted' }>
      const { node: root, raw } = adoptedEntry
      const view = (root.nodeType === 9 ? root as Document : (root as ShadowRoot).ownerDocument).defaultView as (Window & typeof globalThis) | null
      if (!view?.CSSStyleSheet) return
      const previous = (adoptedEntry.adopted ?? []).filter(slot => slot.sheet instanceof view.CSSStyleSheet)
      const claimed = new Set<number>()
      const matched: Array<AdoptedSheetSlot | null> = raw.map(() => null)
      for (let i = 0; i < raw.length; i++) {
        const hit = previous.findIndex((slot, index) => !claimed.has(index) && slot.raw === raw[i])
        if (hit >= 0) { claimed.add(hit); matched[i] = previous[hit]! }
      }
      for (let i = 0; i < raw.length; i++) {
        if (!matched[i] && i < previous.length && !claimed.has(i)) { claimed.add(i); matched[i] = previous[i]! }
      }
      const next: AdoptedSheetSlot[] = raw.map((source, i) => {
        const text = this.substitute(source), slot = matched[i]
        if (slot) {
          if (text !== slot.rendered) {
            if (!patchMirror2FontSheet(slot.sheet, text, view, source !== slot.raw)) slot.sheet.replaceSync(text)
          }
          return { raw: source, rendered: text, sheet: slot.sheet }
        }
        const sheet = new view.CSSStyleSheet(); sheet.replaceSync(text)
        return { raw: source, rendered: text, sheet }
      })
      adoptedEntry.adopted = next
      this.adopt(root, next.map(slot => slot.sheet))
    }
  }
  // Author sheets of a document, led by its font shadow: for each stack name the native machine lacks, a valid empty face that covers no
  // character used by the page (a failed face would hand the name back to the system fonts), so the stack falls
  // through to the next family here as it did natively.
  private shadows = new WeakMap<Document, CSSStyleSheet>()
  private shadowKeys = new WeakMap<Document, string>()
  private shadowScrollbars = new WeakMap<Document, CSSStyleSheet>()
  private fullscreenShownPopovers = new WeakSet<Element>()
  private fullscreenAddedPopoverAttr = new WeakSet<Element>()
  private shadowScrollbarSheet(doc: Document | null | undefined): CSSStyleSheet | undefined {
    if (!doc) return undefined
    let sheet = this.shadowScrollbars.get(doc)
    if (sheet) return sheet
    const view = doc.defaultView as (Window & typeof globalThis) | null
    if (!view?.CSSStyleSheet) return undefined
    sheet = new view.CSSStyleSheet()
    sheet.replaceSync(nativeScrollbarStyle())
    this.shadowScrollbars.set(doc, sheet)
    return sheet
  }
  private adopt(root: Document | ShadowRoot, sheets: CSSStyleSheet[]): void {
    const leading = root.nodeType === 9 ? this.shadows.get(root as Document) : this.shadowScrollbarSheet((root as ShadowRoot).ownerDocument)
    const next = leading ? [leading, ...sheets] : sheets
    const current = root.adoptedStyleSheets
    if (current.length !== next.length || next.some((sheet, i) => current[i] !== sheet)) root.adoptedStyleSheets = next
  }
  private shadowFonts(doc: Document, names: readonly string[]): void {
    const held = this.shadows.get(doc), view = doc.defaultView as (Window & typeof globalThis) | null
    if (!names.length && !held) { this.shadowKeys.delete(doc); return }
    const key = JSON.stringify(names)
    if (held && this.shadowKeys.get(doc) === key && doc.adoptedStyleSheets[0] === held) return
    this.shadows.delete(doc)
    this.shadowKeys.delete(doc)
    if (names.length && view?.CSSStyleSheet) {
      const sheet = new view.CSSStyleSheet()
      sheet.replaceSync(names.map(name => `@font-face{font-family:${JSON.stringify(name)};src:url(${JSON.stringify(this.absentFont)});unicode-range:U+10FFFF}`).join(''))
      this.shadows.set(doc, sheet)
      this.shadowKeys.set(doc, key)
    }
    this.adopt(doc, doc.adoptedStyleSheets.filter(sheet => sheet !== held))
  }
  private setStyled(id: string, entry: Styled | null): void {
    const key = entry?.kind === 'adopted' ? `${id}#adopted` : entry?.kind === 'attr' ? `${id}#style` : id
    const previous = this.styled.get(key)
    if (!entry) { if (previous?.kind === 'css') previous.fontStyle?.remove(); this.styled.delete(key); return }
    if (entry.kind === 'css') { entry.fontStyle = (previous?.kind === 'css' && previous.node === entry.node ? previous.fontStyle : undefined) ?? new Mirror2FontStyle(entry.node); entry.fontStyle.set(entry.raw) }
    if (entry.kind === 'adopted' && previous?.kind === 'adopted' && previous.node === entry.node) entry.adopted = previous.adopted
    entry.keys = entry.kind === 'adopted' ? entry.raw.flatMap(text => this.keysOf(text)) : this.keysOf(entry.raw)
    this.styled.set(key, entry)
    this.restyle(entry)
  }
  // ---- DOM construction
  private create(record: Mirror2Record, doc: Document): Node {
    // Replacement records reuse source IDs. Retire the old index before publishing
    // the new node, so removing the old subtree cannot forget its replacement.
    if (this.dom.has(record.id)) this.forget(record.id)
    let node: Node
    if (record.kind === 'text') node = doc.createTextNode(record.text ?? '')
    else if (record.kind === 'document' || record.kind === 'shadow') node = doc.createDocumentFragment()
    // an opaque SVG foreignObject travels as a content-free HTML tile.
    // Keep its SVG box so region visibility and video fallback can see it; no source HTML is admitted.
    else if (record.kind === 'tile' && record.tag === 'div' && !record.ns && (this.dom.get(record.parent ?? '') as Element | undefined)?.namespaceURI === NS.svg) node = doc.createElementNS(NS.svg, 'foreignObject')
    else node = record.ns ? doc.createElementNS(NS[record.ns], record.tag!) : doc.createElement(record.tag ?? 'span')
    this.dom.set(record.id, node); this.ids.set(node, record.id); this.records.set(record.id, record)
    if (record.kind === 'tile' || record.kind === 'mask') this.counts[record.kind]++
    if (record.kind === 'mask') { this.currentProtected = true; this.navigation.clearHistory() }
    if (record.kind === 'tile') this.regionSlots?.add(record.id)
    if (node.nodeType === 1) this.decorate(record, node as Element)
    return node
  }
  private decorate(record: Mirror2Record, element: Element): void {
    for (const [name, value] of Object.entries(record.attrs ?? {})) {
      if (name === 'style') this.setStyled(record.id, { kind: 'attr', raw: value, node: element, keys: [] })
      // The kernel opens and closes popovers (state ops): the viewer's copy never light-dismisses itself.
      else try { element.setAttribute(name, attrValue(element, name, value)) } catch { /* invalid names were refused by validation */ }
      if (name === mirror2AnimationClock && value !== '[]') this.clocksUnread++
    }
    if (record.state) this.states.push(element)
    if (record.kind === 'element' && record.tag === 'style') this.setStyled(record.id, { kind: 'css', raw: record.css ?? '', node: element, keys: [] })
    if (record.res !== undefined || record.attrs?.['chariox-sizes']) this.image(record.id, element, record.res ?? null)
    this.opaqueLayout(record, element)
    // A video the page adds later may never open a region surface (a kernel browser with no display refuses them all), and an
    // audio never opens one.
    if (record.kind === 'tile' && (record.tag === 'video' || record.tag === 'audio') && !record.ns) hideViewerControls(element)
    if (record.kind === 'frame') { element.setAttribute('sandbox', 'allow-same-origin'); element.setAttribute('referrerpolicy', 'no-referrer') }
    // A select's state waits for its options (the build appends children after their parent).
    if (record.form) { if (element.localName === 'select') this.selects.push([element, record.form]); else this.form(element, record.form) }
  }
  // Author layout remains ordinary CSS; capture paint overrides are restored separately.
  private opaqueLayout(record: Mirror2Record, element: Element): void {
    const kept = record.deferred
    if (kept && kept[4] !== null && record.kind === 'element') {
      const style = (element as HTMLElement).style
      style.setProperty('height', `${kept[4]}px`, 'important'); style.setProperty('margin-top', `${kept[5]}px`, 'important'); style.setProperty('margin-bottom', `${kept[6]}px`, 'important')
      element.setAttribute('data-mirror-deferred', '1')
      this.kept.set(record.id, element)
    }
    if (record.kind === 'mask' || record.kind === 'tile') {
      const style = (element as HTMLElement).style
      const [width, height] = record.size ?? [0, 0]
      const fsBox = Boolean(record.state?.fullscreen) && element !== element.ownerDocument?.documentElement
      style.setProperty('box-sizing', 'border-box', 'important'); style.setProperty('width', fsBox ? '100%' : `${width}px`, 'important'); style.setProperty('height', fsBox ? '100%' : `${height}px`, 'important')
      style.setProperty('overflow', 'hidden', 'important'); style.setProperty('color', 'transparent', 'important')
      // Only protected masks take a solid black cover; ordinary tiles keep the page's own background
      // (or a video's poster) while waiting for a still or live region frame, never plain black.
      if (record.kind === 'mask') {
        style.setProperty('background-color', 'black', 'important')
        style.setProperty('display', record.display === 'none' ? 'none' : !record.display || ['inline', 'contents'].includes(record.display) ? 'inline-block' : record.display, 'important')
        style.setProperty('background-image', 'none', 'important')
        element.setAttribute('aria-label', 'Protected content')
      }
      if (record.kind === 'tile') { if (element.localName === 'iframe') element.setAttribute('sandbox', ''); else if (element.localName === 'video') this.tilePoster(record, element as HTMLElement); this.paintTile(record.id, element as HTMLElement) }
    }
  }
  private uaState(element: Element): void {
    const record = this.records.get(this.ids.get(element) ?? ''), state: Mirror2State = record?.state ?? {}
    if (!record) return
    if (!element.isConnected) {
      if (element.hasAttribute('chariox-fullscreen') && !state.fullscreen) {
        element.removeAttribute('chariox-fullscreen')
        this.fullscreenShownPopovers.delete(element)
        if (this.fullscreenAddedPopoverAttr.has(element)) {
          this.fullscreenAddedPopoverAttr.delete(element)
          if (record.attrs?.popover === undefined) element.removeAttribute('popover')
        }
        if (element.ownerDocument) syncFullscreenPatches(element.ownerDocument)
        if (this.doc && element.ownerDocument !== this.doc) syncFullscreenPatches(this.doc)
      }
      return
    }
    const html = element as HTMLElement
    // `:defined` is rewritten to :not([chariox-undefined]) by the kernel's sanitizer: no viewer registry
    // definition outlives its source document (a reset or replaced frame document reuses the viewer's).
    if (element.localName.includes('-')) element.toggleAttribute('chariox-undefined', state.defined === false)
    let raised = false
    if (element.hasAttribute('popover')) {
      try {
        const open = html.matches(':popover-open')
        if (state.popover_open && !open) {
          if (element.localName === 'dialog' && (element as HTMLDialogElement).open) (element as HTMLDialogElement).close()
          html.showPopover(); raised = true
        } else if (!state.popover_open && !state.fullscreen && open) html.hidePopover()
      } catch { /* a popover state the viewer cannot take stays at its default */ }
    }
    if (element.localName === 'dialog') {
      try {
        const dialog = element as HTMLDialogElement
        if (state.modal && !dialog.matches(':modal')) {
          if (element.hasAttribute('popover') && html.matches(':popover-open')) html.hidePopover()
          if (dialog.open) dialog.close()
          dialog.showModal(); raised = true
        } else if (!state.modal && dialog.matches(':modal')) {
          if (!dialog.open) dialog.setAttribute('open', '')
          dialog.close()
          if (record.attrs?.open !== undefined) dialog.show()
        }
      } catch { /* a modal state the viewer cannot take stays at its default */ }
    }
    // Row 2423: mirror :fullscreen via [chariox-fullscreen] and promote non-:root elements into the
    // real top layer so they escape ancestor clips/transforms and render ::backdrop identically.
    const wasFullscreen = element.hasAttribute('chariox-fullscreen')
    const isFullscreen = Boolean(state.fullscreen)
    element.toggleAttribute('chariox-fullscreen', isFullscreen)
    if (wasFullscreen !== isFullscreen && (record.kind === 'mask' || record.kind === 'tile')) {
      this.opaqueLayout(record, element)
    }
    if (element !== element.ownerDocument?.documentElement) {
      try {
        if (isFullscreen) {
          const inTopLayer = (element.localName === 'dialog' && (element as HTMLDialogElement).matches(':modal'))
            || (element.hasAttribute('popover') && html.matches(':popover-open'))
          if (!inTopLayer && typeof html.showPopover === 'function') {
            let addedPopoverAttr = false
            if (record.attrs?.popover === undefined && !element.hasAttribute('popover')) {
              element.setAttribute('popover', 'manual')
              this.fullscreenAddedPopoverAttr.add(element)
              addedPopoverAttr = true
            }
            try {
              html.showPopover()
              this.fullscreenShownPopovers.add(element)
              raised = true
            } catch {
              if (addedPopoverAttr) {
                this.fullscreenAddedPopoverAttr.delete(element)
                if (record.attrs?.popover === undefined) element.removeAttribute('popover')
              }
            }
          }
        } else {
          if (this.fullscreenShownPopovers.has(element)) {
            this.fullscreenShownPopovers.delete(element)
            if (!state.popover_open && element.hasAttribute('popover') && html.matches(':popover-open')) html.hidePopover()
          }
          if (this.fullscreenAddedPopoverAttr.has(element)) {
            this.fullscreenAddedPopoverAttr.delete(element)
            if (record.attrs?.popover === undefined) element.removeAttribute('popover')
          }
        }
      } catch { /* a fullscreen top-layer promotion the viewer cannot take keeps CSS [chariox-fullscreen] fixed layout */ }
    }
    // Row 497 / 2423: when fullscreen exits, immediately re-place hidden patches at their restored coordinates;
    // when a top-layer or fullscreen element opens, raise patches inside it and hide/drop patches outside fullscreen.
    if (wasFullscreen && !isFullscreen && element.ownerDocument) {
      syncFullscreenPatches(element.ownerDocument)
      if (this.doc && element.ownerDocument !== this.doc) syncFullscreenPatches(this.doc)
    }
    if ((raised || (!wasFullscreen && isFullscreen)) && element.ownerDocument) {
      raisePatches(element.ownerDocument)
      if (this.doc && element.ownerDocument !== this.doc) raisePatches(this.doc)
    }
    try {
      if (element.localName === 'input') (element as HTMLInputElement).indeterminate = Boolean(state.indeterminate)
    } catch { /* a checkbox state the viewer cannot take stays at its default */ }
    try {
      // Protocol 501: the kernel's custom validity, without its message (the viewer never reports it).
      if ('setCustomValidity' in element) (element as HTMLInputElement).setCustomValidity(state.custom_invalid ? 'invalid' : '')
    } catch { /* a validity state the viewer cannot take stays at its default */ }
  }
  // `:target` (rewritten to [chariox-target] by the kernel's sanitizer) marks the element a document's fragment
  // names: the top document's from the packet header, a frame document's from its record (protocol 503).
  private target(doc: Document, fragment: string | null): void {
    let next: Element | null = null
    if (fragment) {
      next = findTargetElement(doc, fragment)
      if (!next && fragment.includes('%')) {
        const decoded = percentDecodeUtf8(fragment)
        if (decoded !== fragment) next = findTargetElement(doc, decoded)
      }
    }
    const previous = this.targeted.get(doc) ?? null
    if (next === previous && next?.hasAttribute('chariox-target') !== false) return
    previous?.removeAttribute('chariox-target'); next?.setAttribute('chariox-target', '')
    if (next) this.targeted.set(doc, next); else this.targeted.delete(doc)
  }
  private targets(fragment: string | null): void {
    if (this.doc) this.target(this.doc, fragment)
    for (const id of this.frameDocuments) { const doc = this.dom.get(id), record = this.records.get(id); if (doc?.nodeType === 9 && record) this.target(doc as Document, record.fragment ?? null); else this.frameDocuments.delete(id) }
  }
  // Protocol 501: a <use> needs a same-origin document (data: URLs are not followed), validated here first.
  private sprite(key: string): string | null {
    let url = this.sprites.get(key)
    if (url === undefined) {
      const data = this.resources.get(key); if (!data?.startsWith('data:image/svg+xml;base64,')) return null
      const text = new TextDecoder().decode(bytesOf(data.slice(26)))
      url = validMirror2Sprite(text, this.frame.ownerDocument.defaultView as Window & typeof globalThis) ? URL.createObjectURL(new Blob([text], { type: 'image/svg+xml' })) : ''
      this.sprites.set(key, url)
    }
    return url || null
  }
  // An image with a source but no bytes here yet (in flight, or a lazy image the page has not loaded) shows an empty
  // image, since without a src Chromium draws its alt text. It takes the size the source already decoded
  // (`chariox-intrinsic`), or none while the source is pending or broken there too.
  // One that already shows a picture keeps it until the bytes of the next arrive, as Chromium does, so a density or
  // source upgrade never collapses its box. Only a next picture the source already shows in another shape replaces
  // it at once: its box would be wrong.
  private image(id: string, element: Element, key: string | null): void {
    const url = key ? this.resources.get(key) ?? null : null
    const shown = element.getAttribute(element.namespaceURI === NS.svg ? 'href' : 'src')
    const replaced = element.localName === 'img' && !sameShape(element as HTMLImageElement, this.records.get(id)?.attrs?.['chariox-intrinsic'])
    if (url || !key || !shown || shown.startsWith(PENDING_IMAGE_START) || replaced) this.showImage(id, element, key, url)
    const record = this.records.get(id); if (record) { if (key) record.res = key; else delete record.res }
    if (record?.kind === 'tile' && element.localName === 'video') this.tilePoster(record, element as HTMLElement)
  }
  private showImage(id: string, element: Element, key: string | null, url: string | null): void {
    // A candidate at another density (`chariox-density`, the kernel's pick for this viewer) keeps that intrinsic size.
    if (element.localName === 'img') {
      const attrs = this.records.get(id)?.attrs, density = Number(attrs?.['chariox-density'] ?? 1), auto = attrs?.['chariox-sizes']
      if (auto) {
        // `sizes="auto"` sizes the box without the picture (contain: size, lazy or not, also by the page's own rules), so an `x`
        // density will do: a `w` one would be read against the width this image has here.
        element.setAttribute('sizes', auto)
        if (url && Number.isFinite(density) && density > 0 && density !== 1) element.setAttribute('srcset', `${url} ${density}x`)
        else if (element.hasAttribute('srcset')) { element.removeAttribute('srcset'); element.removeAttribute('src') } // forgets the density of the same URL
        if (url || key) element.setAttribute('src', url ?? pendingImageUrl(attrs?.['chariox-intrinsic'])); else element.removeAttribute('src')
      } else if (url && Number.isFinite(density) && density > 0 && density !== 1) {
        // Width descriptors (`w` + `sizes`) omit `src` from HTML srcset candidate selection, so keeping `src`
        // satisfies `:not([src])` / `[src=""]` selectors (e.g. wired.com) while preserving exact density at any DPR.
        const w = Math.min(1e7, Math.max(1, Math.round(10000 * density)))
        element.setAttribute('sizes', '10000px')
        element.setAttribute('srcset', `${url} ${w}w`)
        element.setAttribute('src', url)
      } else {
        const hadSrcset = element.hasAttribute('srcset')
        element.removeAttribute('srcset')
        element.removeAttribute('sizes')
        // Re-setting the same `src` URL after removing `srcset` keeps Blink's cached candidate density unless cleared first.
        if (hadSrcset && url) element.removeAttribute('src')
        if (url || key) element.setAttribute('src', url ?? pendingImageUrl(attrs?.['chariox-intrinsic'])); else element.removeAttribute('src')
      }
    }
    else if (element.localName === 'input' && (element as HTMLInputElement).type === 'image') { if (url || key) element.setAttribute('src', url ?? PENDING_IMAGE); else element.removeAttribute('src') }
    else if (element.localName === 'use') { const file = url && key ? this.sprite(key) : null; if (file) element.setAttribute('href', `${file}${this.records.get(id)?.attrs?.href ?? ''}`); else element.removeAttribute('href') }
    else if (element.namespaceURI === NS.svg) { if (url) element.setAttribute('href', url); else element.removeAttribute('href') }
  }
  // A video tile without a still (a transformed or cross-origin video: airbnb's icons) shows its poster, what Chrome draws
  // before playback, over the page's own background for it; with a still the still alone shows (a playing video never shows a frozen poster).
  private posterUrl(record: Mirror2Record): string | null {
    return record.kind === 'tile' && record.tag === 'video' && !this.tileUrls.has(record.id) && record.res ? this.resources.get(record.res) ?? null : null
  }
  private tilePoster(record: Mirror2Record, element: HTMLElement): void {
    const url = this.posterUrl(record)
    if (url) element.setAttribute('poster', url); else element.removeAttribute('poster')
  }
  // The author's inline style again (shorthand and variable backgrounds included), then the tile's layout and paint over it.
  private restoreAuthored(record: Mirror2Record, element: HTMLElement): void {
    const authored = this.styled.get(`${record.id}#style`)
    if (authored?.kind === 'attr') element.setAttribute('style', this.substitute(authored.raw))
    else element.removeAttribute('style')
    this.opaqueLayout(record, element)
  }
  private form(element: Element, form: Mirror2Form): void {
    // An option of a multiple select carries its own selectedness (`checked`).
    if (element.localName === 'option') {
      const optionId = this.ids.get(element)
      const hold = optionId ? this.optionHolds.get(optionId) : undefined
      if (hold) {
        if (form.checked === hold.checked) {
          if (hold.pending === 0) { this.clearOptionHold(optionId!, false); this.optionSent.delete(element) }
        } else if (hold.pending > 0) {
          return
        } else {
          this.scheduleOptionReconcile(optionId!, 120)
          return
        }
      } else {
        this.optionSent.delete(element)
      }
      (element as HTMLOptionElement).selected = form.checked
      return
    }
    const field = element as HTMLInputElement
    const id = this.ids.get(element)
    if (id && this.composingId === id) return
    if (id && this.localEcho?.id === id) {
      const caretMatches = (form.selection_start === null || form.selection_start === this.localEcho.expectedCaret)
        && (form.selection_end === null || form.selection_end === this.localEcho.expectedCaret)
      const caretChanged = form.selection_start !== null && form.selection_end !== null
        && this.localEcho.baseStart !== null && this.localEcho.baseEnd !== null
        && (form.selection_start !== this.localEcho.baseStart || form.selection_end !== this.localEcho.baseEnd)
      if (form.value === this.localEcho.expectedValue && caretMatches) {
        if (this.localEcho.pending === 0) this.clearLocalEcho(false)
      } else if (this.localEcho.pending > 0) {
        // Hold intermediate kernel echoes while newer locally-echoed keystrokes are in flight,
        // even if a non-echoed key (e.g. Enter) already queued behind them.
        return
      } else if (this.localEcho.count === 1 && (form.value !== this.localEcho.baseValue || caretChanged)) {
        // Single keystroke answered with a reformatted value or redirected caret from the page: kernel is authoritative immediately.
        this.clearLocalEcho(false)
        this.clearRangeSync()
      } else {
        // Multi-keystroke burst: an earlier packet may still arrive just before the final echo; reconcile shortly if not confirmed.
        this.scheduleLocalEchoReconcile(80)
        return
      }
    }
    const pickedHold = id ? this.pickedHolds.get(id) : undefined
    if (pickedHold) {
      const matched = pickedHold.value !== undefined ? form.value === pickedHold.value
        : pickedHold.selectedIndex !== undefined ? form.selected_index === pickedHold.selectedIndex
        : false
      if (matched) {
        if (pickedHold.pending === 0) this.clearPickedHold(id!, false)
      } else if (pickedHold.pending > 0) {
        return
      } else {
        this.schedulePickedReconcile(id!, 120)
        return
      }
    }
    if (id) {
      const hold = this.pickedHold.get(id)
      if (hold) {
        if (form.value === hold.value) {
          hold.confirmed = true
          hold.withheld = undefined
          if (hold.pending === 0 && !this.pointerDown) this.releasePickedHold(id)
        } else {
          hold.withheld = form
          if (hold.pending === 0 && !this.pointerDown) this.schedulePickedHoldReconcile(id)
          return
        }
      }
      if (form.value !== this.pickedSent.get(element)) this.pickedSent.delete(element)
    }
    const valueChanged = field.value !== form.value
    if (valueChanged) field.value = form.value
    if ('checked' in field && field.type !== undefined) {
      const checkedHold = id ? this.checkedHolds.get(id) : undefined
      if (checkedHold) {
        if (form.checked === checkedHold.expected) {
          field.checked = form.checked
          if (checkedHold.pending === 0) this.clearCheckedHold(id!, false)
        }
      } else {
        field.checked = form.checked
      }
    }
    if (element.localName === 'select') {
      const select = element as unknown as HTMLSelectElement
      // A selectedIndex write would keep only the first of a multiple selection.
      if (!select.multiple) select.selectedIndex = form.selected_index
      else for (const option of Array.from(select.options)) {
        const optionId = this.ids.get(option) ?? ''
        const hold = optionId ? this.optionHolds.get(optionId) : undefined
        if (hold) { option.selected = hold.checked; continue }
        const state = this.records.get(optionId)?.form
        if (state) option.selected = state.checked
      }
    }
    if (this.rangeHold && id && this.rangeHold.id === id) {
      if (valueChanged || this.sequence >= this.rangeHold.until) {
        this.rangeHold = null
      } else if (form.selection_start === this.rangeHold.expectedStart && form.selection_end === this.rangeHold.expectedEnd) {
        this.rangeHold = null
      } else if (this.rangeHold.stale.has(`${form.selection_start},${form.selection_end}`)) {
        return
      } else {
        this.rangeHold = null
      }
    }
    if ((field.getRootNode() as Document | ShadowRoot).activeElement === field) this.caret(field, form)
  }
  private caret(field: HTMLInputElement, form: Mirror2Form): void {
    if (form.selection_start !== null && form.selection_end !== null) try {
      if (field.selectionStart !== form.selection_start || field.selectionEnd !== form.selection_end) field.setSelectionRange(form.selection_start, form.selection_end)
      this.ranges.set(field, this.rangeOf(field))
    } catch { /* not a text control */ }
  }
  private selectionDoc: Document | null = null // the document showing the kernel's selection
  private editing(doc: Document): boolean {
    let element = doc.activeElement
    for (let depth = 0; depth < 64 && element?.shadowRoot?.activeElement; depth++) element = element.shadowRoot.activeElement
    return ['input', 'textarea'].includes(element?.localName ?? '')
  }
  // The focused leaf across open shadow roots and mirrored frame documents.
  private active(): Element | null {
    let element = this.doc?.activeElement ?? null
    for (let depth = 0; depth < 64 && element; depth++) { const next = element.shadowRoot?.activeElement ?? (element.localName === 'iframe' ? (element as HTMLIFrameElement).contentDocument?.activeElement : null); if (!next || next === element) break; element = next }
    return element
  }
  // Records are pre-order; each record's children follow it in list order.
  // Frame documents are built separately into the frame's own document.
  private build(records: Mirror2Record[], doc: Document, frames: Array<{ frame: HTMLIFrameElement; id: string }>, scrolls: Array<[Element, number, number]>): Map<string, Node> {
    const built = new Map<string, Node>(), shadows: Array<[Element, Mirror2Record]> = [], skipped = new Set<string>(), outer = this.selects
    this.selects = []
    for (const record of records) {
      if (record.parent !== null && (skipped.has(record.parent) || this.records.get(record.parent)?.kind === 'frame')) { skipped.add(record.id); continue }
      const node = this.create(record, doc); built.set(record.id, node)
      if (record.scroll && node.nodeType === 1) scrolls.push([node as Element, record.scroll[0], record.scroll[1]])
      if (record.kind === 'frame') frames.push({ frame: node as HTMLIFrameElement, id: record.id })
      const parent = record.parent !== null ? built.get(record.parent) : undefined
      if (record.kind === 'shadow') { if (parent) shadows.push([parent as Element, record]); continue }
      parent?.appendChild(node)
    }
    for (const [host, record] of shadows) this.attachShadow(host, record, built.get(record.id) as DocumentFragment)
    for (const [element, form] of this.selects) this.form(element, form)
    this.selects = outer
    return built
  }
  private attachShadow(host: Element, record: Mirror2Record, fragment: DocumentFragment): void {
    let root: ShadowRoot | null = host.shadowRoot
    if (!root) try { root = host.attachShadow({ mode: 'open' }); root.addEventListener('scroll', this.scrolled, { capture: true, passive: true }); root.addEventListener('change', this.committed, { capture: true }) } catch { root = null }
    if (!root) { this.forget(record.id); return }
    root.replaceChildren(...Array.from(fragment.childNodes))
    this.dom.set(record.id, root); this.ids.set(root, record.id); this.shadowRoots.set(record.id, root)
    if (record.adopted?.length) this.setStyled(record.id, { kind: 'adopted', raw: record.adopted as string[], node: root, keys: [] })
    else this.adopt(root, [])
  }
  private forget(id: string): void {
    // A forgotten record's holds go with it (a replacement may reuse the id); a renderer without holds has none to clear.
    if (this.pickedHolds?.has(id)) this.clearPickedHold(id, false)
    if (this.optionHolds?.has(id)) this.clearOptionHold(id, false)
    if (this.composingId === id) this.composingId = null
    if (this.checkedHolds?.has(id)) this.clearCheckedHold(id, false)
    const style = this.styled.get(id); if (style?.kind === 'css') style.fontStyle?.remove()
    const node = this.dom.get(id), kind = this.records.get(id)?.kind
    this.regionSlots?.remove(id)
    if (kind === 'tile' || kind === 'mask') this.counts[kind]--
    this.dom.delete(id); this.records.delete(id); this.styled.delete(id); this.styled.delete(`${id}#style`); this.styled.delete(`${id}#adopted`); this.kept.delete(id)
    this.frameDocuments.delete(id); this.shadowRoots?.delete(id)
    if (this.fontRequirements.delete(id)) this.fontRequirementsVersion++
    this.gutters.delete(id)
    const tile = this.tileUrls.get(id); if (tile?.startsWith('blob:')) URL.revokeObjectURL(tile); this.tileUrls.delete(id); this.tileBoxes.delete(id); this.clearTiles.delete(id); this.tileTurns.delete(id); this.tileUnder.delete(id)
    if (node) this.ids.delete(node)
  }
  private forgetTree(node: Node): void {
    const id = this.ids.get(node); if (id && this.dom.get(id) === node) this.forget(id) // a viewer overlay shares its source's id
    for (const child of Array.from(node.childNodes)) this.forgetTree(child)
    if ((node as Element).shadowRoot) this.forgetTree((node as Element).shadowRoot!)
    if ((node as Element).localName === 'iframe') { const nested = (node as HTMLIFrameElement).contentDocument; if (nested) this.forgetTree(nested) }
  }
  private hydrateFrames(frames: Array<{ frame: HTMLIFrameElement; id: string }>, records: Mirror2Record[], scrolls: Array<[Element, number, number]>): void {
    for (let i = 0; i < frames.length; i++) {
      const { frame, id } = frames[i]!
      const nested = frame.contentDocument; if (!nested) throw Error('nested mirror unavailable')
      const documentRecord = records.find(r => r.parent === id && r.kind === 'document'); if (!documentRecord) continue
      // A frame's initial document is in quirks mode; the source's own mode decides how percentage heights and table cells lay out.
      if (documentModeOf(nested) !== (documentRecord.document_mode ?? 'no-quirks')) {
        this.bound.delete(nested) // document.open() removes the old input listeners too.
        writeDocumentMode(nested, documentRecord.document_mode ?? 'no-quirks')
      }
      const subtree = this.subtree(records, documentRecord.id)
      this.records.set(documentRecord.id, documentRecord); this.dom.set(documentRecord.id, nested); this.ids.set(nested, documentRecord.id); this.frameDocuments.add(documentRecord.id)
      const built = this.build(subtree.slice(1), nested, frames, scrolls)
      const html = subtree[1] ? built.get(subtree[1].id) as Element | undefined : undefined
      if (html) { if (nested.documentElement) nested.documentElement.replaceWith(html); else nested.appendChild(html); this.csp(nested) }
      if (documentRecord.adopted?.length) this.setStyled(documentRecord.id, { kind: 'adopted', raw: documentRecord.adopted as string[], node: nested, keys: [] })
      else { this.shadows.delete(nested); this.shadowKeys.delete(nested); nested.adoptedStyleSheets = [] } // a replaced document's sheets do not style the new one
      this.bind(nested); this.guttersStale = true
    }
  }
  private subtree(records: Mirror2Record[], rootId: string): Mirror2Record[] {
    const ids = new Set([rootId]), out: Mirror2Record[] = []
    for (const record of records) if (record.id === rootId || record.parent !== null && ids.has(record.parent)) { ids.add(record.id); out.push(record) }
    return out
  }
  private csp(doc: Document): void {
    this.scrollAnchoring(doc)
    const head = doc.head ?? doc.documentElement.insertBefore(doc.createElement('head'), doc.documentElement.firstChild)
    let meta = Array.from(head.children).find((el): el is HTMLMetaElement => !this.ids.has(el) && el.matches('meta[http-equiv]'))
    if (!meta) { meta = doc.createElement('meta'); meta.httpEquiv = 'Content-Security-Policy'; meta.content = mirror2SandboxCsp; head.prepend(meta) }
    let scrollbars = Array.from(head.children).find((el): el is HTMLStyleElement => !this.ids.has(el) && el.matches('style[data-chariox-native-scrollbar]'))
    if (!scrollbars) {
      scrollbars = doc.createElement('style'); scrollbars.setAttribute('data-chariox-native-scrollbar', ''); scrollbars.textContent = nativeScrollbarStyle(); meta.after(scrollbars)
      this.guttersStale = true
    }
  }
  private sheets = new Map<string, string>()
  // A view hands its caches to every renderer of its navigations; a renderer without one keeps and clears its own.
  private sheetCache: Mirror2SheetCache
  private fontCache: Mirror2FontCache
  // hidden preparation never steals focus or emits input.
  setInteractive(enabled: boolean, focus = false): void {
    this.interactive = enabled; this.frame.inert = !enabled; this.navigation.syncBusyCursor()
    if (enabled && focus) {
      const target = this.focusHold ? this.focusHold.id : this.pendingInputs && this.focusSent !== null ? this.focusSent : this.kernelFocus
      this.takeFocus(target)
    }
  }
  holdForHandover(): void { this.navigation.hold(); this.setInteractive(false) }
  handover(focus = false): void { this.previewUrl = undefined; this.navigation.release(); this.setInteractive(true, focus); this.navigationPaint() }
  private captureHistorySave(): Mirror2HistorySave | undefined {
    if (!this.navigation.painted || !this.currentUrl || !this.currentSettled || this.currentProtected || this.blobsHandedToHistory || this.counts.mask > 0) return undefined
    const blobs = [...this.resources.values(), ...this.sprites.values(), ...this.tileUrls.values(), ...this.placeholders.values()].filter(url => url.startsWith('blob:'))
    return { url: this.currentUrl, width: this.currentSize[0], height: this.currentSize[1], blobs }
  }
  private releaseHistoryBlobs(): void {
    this.blobsHandedToHistory = true
    this.resources.clear(); this.sprites.clear(); this.placeholders.clear(); this.tileUrls.clear()
  }
  showHistoryPreview(url: string, width: number, height: number): boolean {
    if (this.disposed || !url || url === 'about:blank' || url === (this.previewUrl ?? this.currentUrl)) return false
    // Returning to the still-live outgoing document before a replacement reset arrives reveals it visibly
    // while keeping it inert until commit/handover confirms its document ID is authoritative again.
    if (this.previewUrl !== undefined && url === this.currentUrl && this.currentSize[0] === width && this.currentSize[1] === height) {
      if (this.navigation.showCurrentFrameAsPreview()) {
        this.previewUrl = url
        return true
      }
      return false
    }
    if (!this.navigation.hasHistory(url, width, height)) return false
    // Keep the outgoing document's resource/tile maps live until a new document actually commits in apply(),
    // so any delta or cancellation during the preview window never loses blob ownership or overwrites live maps.
    const shown = this.navigation.showHistory(url, width, height)
    if (shown) this.previewUrl = url
    return shown
  }
  cancelHistoryPreview(): boolean {
    if (this.disposed || this.previewUrl === undefined) return false
    this.previewUrl = undefined
    return this.navigation.cancelHistoryPreview(this.interactive)
  }
  // fixed reasons only, no node/resource identities.
  private handoverStage = ''
  private documentAt = 0
  private resourceAt = 0
  private fontsAt = 0
  private firstView?: { documentId: string | undefined; until: number }
  private nativeFontFailures = new Set<string>()
  private nativeFontFailureKey = '[]'
  private fontRequirements = new Map<string, string[] | null>()
  private fontRequirementsVersion = 0
  private fontRequirementsNegotiated = false
  requireNativeFonts(negotiated: boolean): void { this.fontRequirementsNegotiated = negotiated; this.fontRequirementsVersion++ }
  private handoverDiagnostic(reason: string): void {
    if (this.handoverStage === reason) return
    this.handoverStage = reason; this.timed(`handover_${reason}`, performance.now())
  }
  viewportFilled(): boolean { return this.navigation.viewportFilled() }
  // Protocol 629: a viewport-first snapshot is ready once every kept box lays out where the native page had it (else the
  // viewport waits for the whole snapshot).
  viewportPlaced(): boolean {
    for (const [id, element] of this.kept) {
      const box = this.records.get(id)?.deferred, view = element.ownerDocument.defaultView
      if (!box || box[4] === null) continue
      if (!element.isConnected || !view) return false
      const r = element.getBoundingClientRect()
      if (Math.abs(r.x + view.scrollX - box[0]) > 1 || Math.abs(r.y + view.scrollY - box[1]) > 1 || Math.abs(r.width - box[2]) > 1 || Math.abs(r.height - box[3]) > 1) return false
    }
    return true
  }
  private releaseKeptNode(id: string): void {
    const element = this.kept.get(id)
    if (!element) return
    const record = this.records.get(id), style = (element as HTMLElement).style
    if (record) delete record.deferred
    element.removeAttribute('data-mirror-deferred')
    for (const name of ['height', 'margin-top', 'margin-bottom']) style.removeProperty(name)
    const styled = this.styled.get(`${id}#style`)
    if (styled) this.restyle(styled); else if (!style.length) element.removeAttribute('style')
    this.kept.delete(id)
  }
  private releaseKept(): void {
    for (const id of [...this.kept.keys()]) this.releaseKeptNode(id)
  }
  private documentFonts(id: string, document: Document, ms: number): ReturnType<typeof mirror2FontsWithin> {
    const required = this.fontRequirements.get(id) ?? (this.fontRequirementsNegotiated || this.fontRequirements.size ? null : undefined)
    return mirror2FontsWithin(mirror2DocumentFontsReady(document, required, document === this.doc ? this.nativeFontFailures : new Set()), ms)
  }
  /** Until the fonts the page has are here too, FIRST_FONTS_MS per page at most. */
  private async firstFonts(doc: Document): Promise<void> {
    const documentId = this.documentId
    if (this.firstView?.documentId !== documentId) this.firstView = { documentId, until: performance.now() + FIRST_FONTS_MS }
    const { until } = this.firstView, id = [...this.records.keys()].find(key => this.dom.get(key) === doc)
    if (id === undefined) return
    while (!this.disposed && this.doc === doc && this.documentId === documentId && performance.now() < until) {
      const sequence = this.sequence, fonts = await this.documentFonts(id, doc, until - performance.now())
      if (fonts.ready) return
      this.handoverDiagnostic(`wait_fonts_${fonts.why ?? 'loading'}`)
      // A missing face, or the list of faces, comes with a packet.
      while (!this.disposed && this.sequence === sequence && performance.now() < until) await new Promise(resolve => setTimeout(resolve, 16))
    }
  }
  /** `progressive`: with no picture of the page on screen, a navigation's handover shows it as soon as its DOM text and sheets are applied
   * and the fonts the page has are here, those for at most FIRST_FONTS_MS: the page itself never showed the text in the fallback font, so the swap
   * would be a jump only the viewer sees. Images, resource slices and later fonts keep arriving into the live copy. */
  async readyForHandover(progressive = false): Promise<boolean> {
    const doc = this.doc, documentId = this.documentId, proofSequence = this.sequence
    if (!doc || !this.navigation.readyToPresent) { this.handoverDiagnostic('wait_content'); return false }
    if (progressive) {
      await this.firstFonts(doc)
      this.handoverDiagnostic('ready'); return !this.disposed && this.doc === doc && this.documentId === documentId
    }
    // The quiet windows below re-arm on every arriving resource: a page that never stops loading would hold forever.
    const overdue = mirror2HandoverOverdue(performance.now(), this.documentAt)
    // An image the page never loads (failed or never fetched, <img> or CSS) holds the switch only
    // until resources stop arriving for a while.
    const imageHold = !overdue && performance.now() - Math.max(this.documentAt, this.resourceAt) < IMAGE_HOLD_MS
    if (imageHold) for (const [id, record] of this.records) {
      if (!record.res || this.resources.has(record.res)) continue
      const element = this.dom.get(id) as Element | undefined
      if (element?.nodeType === 1 && mirror2ElementInViewport(this.frame, doc, element, true)) { this.handoverDiagnostic('wait_image'); return false }
    }
    // Fonts and visible CSS imagery must not pop into place after the switch.
    const nativeFailures = this.nativeFontFailures, fontVersion = this.fontRequirementsVersion, legacyChecks = new Set<Document>()
    const fontHold = !overdue && mirror2FontsHold(performance.now(), [this.documentAt, this.resourceAt, this.fontsAt], FONT_HOLD_MS)
    if (fontHold) for (const [id, record] of this.records) if (record.kind === 'document') {
      const document = this.dom.get(id) as Document | undefined
      if (document?.nodeType !== 9) continue
      if (document.fonts?.status === 'loading') this.handoverDiagnostic('wait_fonts')
      const fonts = await this.documentFonts(id, document, FONT_CHECK_MS)
      if (!fonts.ready) { this.handoverDiagnostic(`wait_fonts_${fonts.why ?? 'loading'}`); return false }
      if (fonts.checkRendered) legacyChecks.add(document)
    }
    if (this.disposed || this.doc !== doc || this.documentId !== documentId || this.sequence !== proofSequence || nativeFailures !== this.nativeFontFailures || fontVersion !== this.fontRequirementsVersion) return false
    const placeholderUrls = imageHold && this.placeholders?.size ? new Set(this.placeholders.values()) : null
    if (legacyChecks.size || placeholderUrls) {
      for (const node of this.dom.values()) if (node.nodeType === 1) {
        const element = node as Element
        if (!mirror2ElementInViewport(this.frame, doc, element, false)) continue
        const style = element.ownerDocument.defaultView?.getComputedStyle(element)
        if (legacyChecks.has(element.ownerDocument) && style && !mirror2RenderedFontReady(element, style)) { this.handoverDiagnostic('wait_fonts'); return false }
        if (placeholderUrls && style?.visibility === 'visible' && [style.backgroundImage, style.maskImage, style.borderImageSource, style.listStyleImage].some(value => [...value.matchAll(/blob:[^")\s]+/g)].some(url => placeholderUrls.has(url[0])))) { this.handoverDiagnostic('wait_css_image'); return false }
      }
    }
    const imagesToDecode: HTMLImageElement[] = []
    if (!overdue) {
      const seen = new Set<HTMLImageElement>()
      const consider = (image: HTMLImageElement) => {
        if (seen.has(image)) return
        seen.add(image)
        if (!(image.hasAttribute('src') || image.hasAttribute('srcset'))) return
        if (!mirror2ElementInViewport(this.frame, doc, image, true)) return
        imagesToDecode.push(image)
      }
      for (const image of doc.images ?? []) consider(image)
      for (const node of this.dom.values()) {
        if (node.nodeType !== 1) continue
        const element = node as Element
        if (element.localName !== 'img' || element.isConnected === false || typeof (element as HTMLImageElement).decode !== 'function') continue
        consider(element as HTMLImageElement)
      }
    }
    if (!overdue && imagesToDecode.some(image => !image.complete)) this.handoverDiagnostic('wait_decode')
    // An image that never loads must not pin the readiness check either: it holds only while resources still arrive.
    let decodeTimer: ReturnType<typeof setTimeout> | undefined
    const decoded = overdue || !imagesToDecode.length || await Promise.race([Promise.all(imagesToDecode.map(image => image.decode().catch(() => {}))).then(() => true), new Promise<boolean>(resolve => { decodeTimer = setTimeout(() => resolve(false), FONT_CHECK_MS) })])
    clearTimeout(decodeTimer)
    if (!decoded && imageHold) { this.handoverDiagnostic('wait_decode'); return false }
    const ready = !this.disposed && this.doc === doc && this.documentId === documentId && this.sequence === proofSequence && fontVersion === this.fontRequirementsVersion
    this.handoverDiagnostic(ready ? 'ready' : 'wait_document')
    return ready
  }
  knownSheets(): string[] { return this.sheetCache.digests() }
  knownFonts(): string[] { return this.fontCache.digests() }
  // `includedScroll`: the newest page scroll of the viewer answered when this packet was asked for (`rootScrollIncluded`).
  async apply(wire: Mirror2Packet, includedScroll?: number): Promise<void> {
    const started = performance.now()
    // attribute reset long tasks before slicing the work.
    // Numeric phases contain no document, source text or resource identities.
    let phase = started
    const mark = (stage: string): void => { if (wire.reset) this.timed(stage, phase); phase = performance.now() }
    if (this.disposed || !this.doc) throw Error('mirror unavailable')
    if (!wire.reset && (wire.base_sequence !== this.sequence || wire.document_id !== this.documentId)) throw Error('mirror lost base')
    const childLists = new Map(this.childLists), packet = resolveMirror2ChildLists(resolveMirror2Sheets(wire, this.sheets, this.sheetCache.texts), childLists)
    validateMirror2Packet(packet, this.records, this.visitedLinks)
    this.childLists = childLists
    if (!packet.reset && this.editableCaretDoc) this.flushEditableCaret()
    mark('apply_validate')
    const fontFailureKey = JSON.stringify(packet.font_failures ?? [])
    if (packet.reset || fontFailureKey !== this.nativeFontFailureKey) { this.nativeFontFailureKey = fontFailureKey; this.nativeFontFailures = new Set(packet.font_failures ?? []) }
    this.sheetCache.remember(wire.sheets)
    // Resource keys are per document; a new document starts an empty map. A
    // reset restarts resources still in slices (the kernel sends them again).
    let historySave: Mirror2HistorySave | undefined
    if (packet.reset && packet.document_id !== this.documentId) {
      historySave = this.documentId ? this.captureHistorySave() : undefined
      if (historySave) this.releaseHistoryBlobs()
      else if (!this.blobsHandedToHistory) {
        for (const url of [...this.resources.values(), ...this.sprites.values()]) if (url.startsWith('blob:')) URL.revokeObjectURL(url)
        this.resources.clear(); this.sprites.clear(); this.clearPlaceholders()
      }
    }
    const mode = packet.document_mode ?? 'no-quirks'
    if (packet.reset && (this.documentId && packet.document_id !== this.documentId || mode !== this.navigation.mode)) {
      this.cancelKernelScrollGlide(false); this.wheel.cancel(); this.scrollTargets.clear()
      if (this.scrollFrame) { cancelAnimationFrame(this.scrollFrame); this.scrollFrame = 0 }
      if (packet.document_id !== this.documentId) {
        this.cancelPendingMove()
        if (this.leaveTimer !== undefined) { clearTimeout(this.leaveTimer); this.leaveTimer = undefined }
      }
      this.navigationAt = performance.now()
      await this.navigation.prepare(mode, historySave)
      if (this.disposed) throw Error('mirror closed during navigation')
      this.doc = this.frame.contentDocument
      if (!this.doc) throw Error('mirror sandbox unavailable')
      this.bind(this.doc)
      this.focusSent = null; this.pointerFocus = null; this.clearFocusHold(); this.focusWithheld = undefined; this.selectionWithheld = undefined
      this.clearEditableCaret()
      this.selectionDoc = null; this.selectionSent = ''; this.selectionHold = null; this.selectionFailure = false
    }
    if (packet.reset) notePageFrame(this.frame, packet.document_id)
    if (packet.reset || packet.url) notePageSite(packet.document_id, packet.url)
    if (packet.reset) { this.clearRangeSync(); this.slices.clear() }
    else if (packet.document_id === this.documentId) this.flushRangeSync()
    const complete: Mirror2Resource[] = []
    for (const slice of packet.resources) {
      if (slice.retained) { this.addRetained(slice); complete.push(slice); continue }
      const resource = this.assemble(slice)
      if (resource) {
        await this.addResource(resource, !packet.reset && packet.resources.length === 1 ? packet.ops : undefined)
        complete.push(resource)
      }
    }
    if (this.disposed || !this.doc) throw Error('mirror closed during validation')
    // A bounded loading-document resnapshot changes node ids, not the user's
    // root wheel intent. Preserve it and submit only under the new epoch.
    const rootScroll = packet.reset && packet.document_id === this.documentId && this.rootScrolling()
      ? this.wheel.rootTarget(this.doc) ?? [this.frame.contentWindow!.scrollX, this.frame.contentWindow!.scrollY] : null
    const bodyScroll = packet.reset && packet.document_id === this.documentId && this.doc.body && isIndependentBodyScroller(this.doc.body) && this.targetScrolling(this.doc.body)
      ? this.wheel.targetOf(this.doc.body) ?? [this.doc.body.scrollLeft, this.doc.body.scrollTop] : null
    let packetBodyScroll: [number, number] = [0, 0]
    if (packet.reset && packet.document_id !== this.documentId) {
      // Viewer scroll and hover intent belong to the document they came from, including their reply settle window.
      this.cancelKernelScrollGlide(false); this.wheel.cancel(); this.scrollTargets.clear()
      if (this.scrollFrame) { cancelAnimationFrame(this.scrollFrame); this.scrollFrame = 0 }
      this.cancelPendingMove()
      if (this.leaveTimer !== undefined) { clearTimeout(this.leaveTimer); this.leaveTimer = undefined }
      this.pointerReported = false
      this.wheelRest = new WheelScrollAccumulator(); this.wheelRestTarget = null
      this.clearScrollOwnership()
      this.lastKernelRootScroll = null
      this.releasePointer()
    }
    const savedRange = packet.reset && packet.document_id === this.documentId && (this.pointerDown || this.selectionHold) ? rememberMirror2Range(this.doc, node => this.ids.has(node)) : null
    let rangeRestored = false, anchoredRoot: [number, number] | null = null
    this.regionSlots?.restoreLayout(packet)
    // When a warm BFCache history preview iframe is already on screen, wait two animation frames (bounded by 50ms for
    // backgrounded tabs) so Chromium commits and paints it before synchronous reset DOM construction occupies the main thread.
    if (packet.reset && this.previewUrl !== undefined && packet.document_id !== this.documentId) {
      await new Promise<void>(resolve => {
        let settled = false
        const done = () => { if (settled) return; settled = true; clearTimeout(fallback); resolve() }
        const fallback = setTimeout(done, 50)
        const win = this.frame.ownerDocument.defaultView
        if (win?.requestAnimationFrame) win.requestAnimationFrame(() => { if (!settled) win.requestAnimationFrame(() => { if (!settled) setTimeout(done, 0) }) })
        else setTimeout(done, 0)
      })
      if (this.disposed || !this.doc) throw Error('mirror closed during navigation')
    }
    mark('apply_prepare')
    this.applying = true
    const scrolls: Array<[Element, number, number]> = []
    try {
      // A new document retires every video. Ordinary mutations keep them: the kernel re-measures each lease and
      // retires it when its region's identity or geometry changed, and a dropped tile closes its own slot.
      if (packet.reset) this.regionSlots?.retire()
      if (packet.reset) { this.resetSerial++; this.materializeRequested = false; this.pendingSelectAll = null; this.pointerReported = false; this.clearFrameCursor(); this.clearPickedHolds(); this.reset(packet, scrolls); this.focusSent = null; this.pointerFocus = null; this.clearFocusHold(); this.focusWithheld = undefined; this.selectionWithheld = undefined; this.clearEditableCaret(); this.selectionSent = ''; this.selectionHold = null; this.selectionFailure = false }
      mark('apply_build')
      const hasDomLayoutOps = !packet.reset && (packet.ops ?? []).some(op => op.op === 'children' || op.op === 'attr' || op.op === 'css' || op.op === 'adopted' || op.op === 'size' || op.op === 'text')
      const hasLayoutOps = hasDomLayoutOps || (!packet.reset && complete.length > 0)
      const releasingKept = !packet.reset && (packet.snapshot_complete === true && this.kept.size > 0 || (packet.ops ?? []).some(op => op.op === 'children' && !op.partial && this.kept.has(op.id)))
      const canAnchorAtRest = this.currentSettled && (packet.snapshot_complete !== false && hasDomLayoutOps || releasingKept)
      if (packet.reset) {
        this.rootScrollExpected = 0 // a rebuilt page starts at the kernel's position; a scroll still under way is sent again below
        this.positionAskedFor = 0
        let preResetRootSerial = 0
        if (packet.document_id === this.documentId) {
          if (this.resetScrollAckUncertain && includedScroll !== undefined && includedScroll < this.resetScrollAckSerial) {
            preResetRootSerial = this.resetScrollAckSerial
          }
          for (const q of this.rootScrollReplies) preResetRootSerial = Math.max(preResetRootSerial, q.serial)
          for (const q of this.queue) {
            if (q.action.kind === 'scroll_to' && q.action.node_id === null && q.resetSerial !== this.resetSerial) {
              preResetRootSerial = Math.max(preResetRootSerial, q.serial)
            }
          }
        }
        this.resetScrollAckSerial = preResetRootSerial
        this.resetScrollAckUncertain = preResetRootSerial > 0
        if (typeof packet.scroll_ack === 'number') {
          this.kernelScrollAck = packet.scroll_ack
          this.rootScrollAckExpected = packet.scroll_ack
        } else {
          this.kernelScrollAck = null
          this.rootScrollAckExpected = 0
        }
      } else if (typeof packet.scroll_ack === 'number') {
        this.kernelScrollAck = this.kernelScrollAck === null ? packet.scroll_ack : Math.max(this.kernelScrollAck, packet.scroll_ack)
        const hasAnyQueuedRootScrollTo = this.queue.some(q => q.action.kind === 'scroll_to' && q.action.node_id === null)
        const requiredIncluded = Math.max(this.rootScrollExpected, this.resetScrollAckSerial)
        if (
          this.resetScrollAckUncertain
          && this.rootScrollReplies.size === 0
          && !hasAnyQueuedRootScrollTo
          && (includedScroll === undefined || includedScroll >= requiredIncluded)
        ) {
          this.resetScrollAckUncertain = false
          this.resetScrollAckSerial = 0
          this.rootScrollAckExpected = this.kernelScrollAck
        }
      }
      const hasQueuedRootScrollTo = this.queue.some(q => q.resetSerial === this.resetSerial && q.action.kind === 'scroll_to' && q.action.node_id === null)
      const useScrollAck = this.kernelScrollAck !== null && !this.resetScrollAckUncertain
      const outdatedScroll = useScrollAck
        ? (hasQueuedRootScrollTo || this.kernelScrollAck! < this.rootScrollAckExpected)
        : (includedScroll !== undefined && includedScroll < this.rootScrollExpected)
      const mayAnchor = !this.navigation.holding && (outdatedScroll || this.targetScrolling(this.doc) ? hasLayoutOps : canAnchorAtRest)
      const keep = SCROLL_ANCHORING && (mayAnchor || !this.navigation.holding && this.targetScrolling(this.doc))
      // Reading the position lays the page out: a rebuilt page has its stylesheets only with the ops below, and would start its
      // transitions from the browser's own colours and sizes.
      const anchors = mayAnchor && !SCROLL_ANCHORING ? this.pickScrollAnchors(this.doc, packet.ops) : [], placeBefore = packet.reset || this.navigation.holding || !keep ? null : this.doc.defaultView?.scrollY ?? 0
      const suppressed = this.anchorSuppression(anchors, packet.ops)
      this.keepPlace(keep)
      for (const op of packet.ops ?? []) {
        this.op(op, scrolls)
        if (op.op === 'children' && !op.partial && this.kept.has(op.id)) this.releaseKeptNode(op.id)
      }
      mark('apply_ops')
      if (!packet.reset && complete.length > 0) {
        const completeKeys = new Set(complete.map(resource => resource.key))
        for (const entry of this.styled.values()) {
          if (!entry.keys.some(key => completeKeys.has(key))) continue
          this.restyle(entry)
        }
        for (const [id, record] of this.records) {
          if (!record.res || !completeKeys.has(record.res)) continue
          const node = this.dom.get(id); if (node?.nodeType === 1) this.image(id, node as Element, record.res)
        }
      }
      for (const tile of packet.tiles) this.tile(tile)
      mark('apply_resources')
      const states = this.states; this.states = []
      for (const element of states) this.uaState(element)
      this.targets(packet.fragment ?? null)
      if (packet.reset) {
        this.scrollAnchoring(this.doc)
        for (const id of this.frameDocuments) { const d = this.dom.get(id) as Document | undefined; if (d?.nodeType === 9) this.scrollAnchoring(d) }
      }
      // The viewer owns scroll while it scrolls; the kernel's positions (the latest per
      // scroller, kept while deferred) apply on reset or once the viewer settles.
      mark('apply_state')
      if (packet.reset || complete.length > 0 || (packet.ops ?? []).some(op => op.op === 'css' || op.op === 'children')) {
        for (const entry of this.styled.values()) if (entry.kind === 'css') entry.fontStyle?.attach()
      }
      mark('apply_fonts')
      this.syncAnimations(packet)
      // Protocol 629: the kept boxes hold their place until the deferred subtrees are complete, then layout is the page's own.
      // Release kept boxes and attach fonts before settling gutters and scroll positions so scroll clamping sees the final layout
      // height and initial resets avoid laying out twice.
      if (packet.snapshot_complete === true) this.releaseKept()
      if (packet.reset) { this.cancelKernelScrollGlide(false); this.deferred.clear(); this.deferredRoot = null; this.clearDeferredScrollFlush(); this.clearAtRestAnchor(); this.wheel.cancel(); this.scrollSentByTarget = new WeakMap() }
      for (const [element, x, y] of scrolls) {
        const doc = (element as Node).nodeType === 9 ? element as unknown as Document : element === element.ownerDocument.documentElement ? element.ownerDocument : null
        const target: Node = doc ?? element
        if (packet.reset || !this.targetScrollPending(target)) this.deferred.set(element, [x, y])
      }
      if (bodyScroll && this.doc.body) {
        const fromPacket = this.deferred.get(this.doc.body)
        if (fromPacket) packetBodyScroll = [fromPacket[0], fromPacket[1]]
        this.deferred.set(this.doc.body, [bodyScroll[0], bodyScroll[1]])
      }
      // The room changes the root's width, so it is settled before scroll positions apply. Its colour follows the page's own.
      if (this.guttersStale || packet.ops?.length && [...this.gutters.values()].some(gutter => gutter.width > 0)) this.syncGutters()
      // hidden native preparation keeps the latest
      // scroller positions, without laying out the growing tree per packet.
      const prevKernelRoot = this.lastKernelRootScroll
      if (!outdatedScroll) this.lastKernelRootScroll = [packet.scroll[0]!, packet.scroll[1]!]
      if (!this.navigation.holding || packet.snapshot_complete === true || packet.snapshot_viewport_complete === true) {
        const force = packet.reset === true
        // The layout of what this packet changed, with Chrome's correction of the position.
        const held = placeBefore !== null && this.placeKept && this.doc.documentElement.offsetHeight ? this.doc.defaultView!.scrollY - placeBefore : 0
        this.applyDeferredScrolls(force)
        const view = this.frame.contentWindow!, position = rootScroll ?? packet.scroll, prevRoot = this.applied.get(this.doc)
        const kernelRootChanged = !prevKernelRoot || prevKernelRoot[0] !== packet.scroll[0] || prevKernelRoot[1] !== packet.scroll[1]
        const freshAtOrigin = force && packet.document_id !== this.documentId && !prevRoot && !rootScroll && position[0] === 0 && position[1] === 0
        const applyScrollAnchor = (syncKernel: boolean): boolean => {
          const dy = anchorShift(anchors, suppressed), beforeY = view.scrollY
          if (dy) scrollInstantly(view, view.scrollX, Math.max(0, beforeY + dy))
          const actualDy = held || view.scrollY - beforeY
          if (!actualDy) return false
          this.wheel.shift(this.doc!, 0, actualDy)
          this.applied.set(this.doc!, [view.scrollX, view.scrollY])
          this.scrollSentByTarget.delete(this.doc!)
          if (syncKernel && (Math.abs(view.scrollX - packet.scroll[0]!) >= 1 || Math.abs(view.scrollY - packet.scroll[1]!) >= 1)) {
            anchoredRoot = [view.scrollX, view.scrollY]
          }
          return true
        }
        if (force || !outdatedScroll && !this.targetScrolling(this.doc)) {
          this.deferredRoot = null
          if (force || rootScroll || kernelRootChanged) this.clearAtRestAnchor()
          const holdBase = this.atRestAnchor?.base
          const holdActive = !!holdBase && !kernelRootChanged && holdBase[0] === packet.scroll[0] && holdBase[1] === packet.scroll[1]
          const sameGlideTarget = !force && !rootScroll && !held && !!this.kernelScrollGlide && this.kernelScrollGlide.tx === position[0] && this.kernelScrollGlide.ty === position[1]
          if (freshAtOrigin) {
            this.cancelKernelScrollGlide(false)
            this.applied.set(this.doc, [0, 0]); this.scrollSentByTarget.delete(this.doc)
          } else if (!force && !rootScroll && !kernelRootChanged && applyScrollAnchor(false)) {
            this.cancelKernelScrollGlide(false)
            this.holdAtRestAnchor([packet.scroll[0]!, packet.scroll[1]!])
          } else if (holdActive || sameGlideTarget) {
            // Keep the bounded speculative at-rest anchor or active kernel wheel ease across interleaved non-shifting packets
            // until Blink's deferred scroll reconciliation or the next wheel step arrives.
          } else if (force || rootScroll || held || !prevRoot || prevRoot[0] !== position[0] || prevRoot[1] !== position[1]) {
            if (!force && !rootScroll && !held && this.startOrUpdateKernelScrollGlide(view, position[0]!, position[1]!)) {
              this.scrollSentByTarget.delete(this.doc)
            } else {
              this.cancelKernelScrollGlide(false)
              scrollInstantly(view, position[0]!, position[1]!); this.applied.set(this.doc, [view.scrollX, view.scrollY]); this.scrollSentByTarget.delete(this.doc)
            }
          }
        } else {
          this.clearAtRestAnchor()
          if (applyScrollAnchor(true)) this.deferredRoot = null
          else if (kernelRootChanged && !outdatedScroll && !this.targetScrollPending(this.doc)) {
            this.deferredRoot = [position[0]!, position[1]!]
          }
        }
        this.outdatedRoot = outdatedScroll && (Math.abs(view.scrollX - packet.scroll[0]!) >= 1 || Math.abs(view.scrollY - packet.scroll[1]!) >= 1)
        this.scheduleDeferredScrollFlush()
      }
      this.keepPlaceWhileScrolling()
      mark('apply_scroll')
      this.navigation.present(packet.snapshot_complete === true || packet.snapshot_viewport_complete === true)
      mark('apply_present')
      this.navigationPaint()
      this.frame.inert = !this.interactive
      this.navigation.syncBusyCursor()
      if (packet.document_id !== this.documentId) {
        this.documentAt = performance.now()
        this.previewUrl = undefined
        this.currentUrl = packet.url ?? ''
        this.currentSettled = packet.snapshot_complete === true || packet.snapshot_viewport_complete === true
        this.blobsHandedToHistory = false
      } else {
        if (packet.url) this.currentUrl = packet.url
        if (packet.snapshot_complete === true || packet.snapshot_viewport_complete === true) this.currentSettled = true
      }
      this.currentSize = [packet.css_width, packet.css_height]
      this.sequence = packet.sequence; this.documentId = packet.document_id
      for (const done of [...this.appliedWaiters]) done()
      // A focus taken by a pointer still pressed is pending input too (it is sent with its click or drag end).
      this.kernelFocus = packet.focused; this.kernelFocusVisible = packet.focus_visible === true; this.pageWheel = packet.page_wheel === true
      rangeRestored = restoreMirror2Range(this.doc, savedRange, node => this.ids.has(node), node => this.records.get(this.ids.get(node) ?? '')?.kind === 'mask')
      const selectionKey = packet.selection ? JSON.stringify({kind:'selection',anchor_id:packet.selection.anchor_id,anchor_offset:packet.selection.anchor_offset,focus_id:packet.selection.focus_id,focus_offset:packet.selection.focus_offset}) : ''
      if (this.selectionHold && (selectionKey === this.selectionHold.key || packet.sequence > this.selectionHold.until)) this.selectionHold = null
      const hold = this.focusHold
      if (hold && (packet.reset || packet.focused !== hold.previous || packet.sequence > hold.until)) this.clearFocusHold()
      if (this.pendingInputs || this.pointerFocus || this.focusHold || this.pointerDown) {
        this.focusWithheld = packet.focused
        this.selectionWithheld = !this.selectionHold && !rangeRestored ? { selection: packet.selection ?? null, key: selectionKey } : undefined
      } else {
        this.focusWithheld = undefined
        this.selectionWithheld = undefined
        this.takeFocus(packet.focused)
        if (!this.selectionHold && !rangeRestored) this.applySelection(packet.selection ?? null, selectionKey)
      }
      mark('apply_layout')
    } finally { this.applying = false }
    if (this.typeAhead.length) this.flushTypeAhead()
    if (packet.snapshot_complete === true && this.pendingSelectAll && !this.disposed) {
      const pending = this.pendingSelectAll
      this.pendingSelectAll = null
      if (pending.doc === this.doc) this.selectAll(pending.targetId)
    }
    if (rangeRestored) this.syncSelection(this.doc)
    if (rootScroll && (rootScroll[0] !== packet.scroll[0] || rootScroll[1] !== packet.scroll[1])) this.enqueue({kind:'scroll_to',node_id:null,x:rootScroll[0]!,y:rootScroll[1]!})
    else if (anchoredRoot && this.acceptsInput) this.enqueue({kind:'scroll_to',node_id:null,x:anchoredRoot[0],y:anchoredRoot[1]})
    const bodyId = this.doc?.body ? this.ids.get(this.doc.body) : undefined
    if (bodyScroll && bodyId && (bodyScroll[0] !== packetBodyScroll[0] || bodyScroll[1] !== packetBodyScroll[1])) {
      this.enqueue({ kind: 'scroll_to', node_id: bodyId, x: bodyScroll[0], y: bodyScroll[1] })
    }
    Object.assign(this.frame.dataset, { mirrorSequence: String(packet.sequence), mirrorDocument: packet.document_id, mirrorRegions: String(this.counts.tile), mirrorMasks: String(this.counts.mask), mirrorCssWidth: String(packet.css_width), mirrorCssHeight: String(packet.css_height) })
    this.regionSlots?.apply(packet)
    this.timed(packet.reset ? 'apply_reset' : 'apply_delta', started)
  }
  // The page's CSS animations continue where the kernel saw them, before this copy is shown. A sheet that arrives later starts
  // the animations it names then: their clocks have moved on by the time in between.
  private syncAnimations(packet: Mirror2Packet): void {
    const ops = packet.ops ?? [], built = packet.reset || ops.some(op => op.op === 'children')
    const continued = new Set(ops.flatMap(op => op.op === 'children' && op.continued ? op.nodes.map(record => this.dom.get(record.id)) : []))
    if (packet.reset || built && this.clocksUnread) this.clocksAt = performance.now()
    if (!packet.reset && !continued.size && (!this.clocksUnread || !built && !ops.some(op => op.op === 'css'))) return
    const frames = [...this.frameDocuments].map(id => this.dom.get(id)).filter((node): node is Document => node?.nodeType === 9)
    const listed = packet.reset ? { has: () => true } : continued
    this.clocksUnread -= syncMirror2Animations([this.doc!, ...frames, ...this.shadowRoots.values()], listed, performance.now() - this.clocksAt)
  }
  private reset(packet: Mirror2Packet, scrolls: Array<[Element, number, number]>): void {
    const doc = this.doc!
    this.composingId = null
    this.releaseMirrorPhoneKeyboard(true)
    this.clearLocalEcho(false)
    this.clearFocusHold(); this.focusWithheld = undefined; this.selectionWithheld = undefined
    this.clearRangeSync()
    this.clearSelectAllContextMenuSuppression()
    this.pendingSelectAll = null
    this.materializeRequested = false
    this.clearPickedIndexHolds()
    this.clearOptionHolds()
    this.clearAllCheckedHolds()
    this.regionSlots?.reset()
    for (const url of this.tileUrls.values()) if (url.startsWith('blob:')) URL.revokeObjectURL(url)
    this.tileTurns.clear(); this.tileUnder.clear()
    this.tileUrls.clear(); this.tileBoxes.clear(); this.clearTiles.clear(); this.dom.clear(); this.records.clear(); this.styled.clear(); this.kept.clear(); this.frameDocuments.clear(); this.shadowRoots.clear(); this.ids = new WeakMap(); this.counts = { tile: 0, mask: 0 }; this.clocksUnread = 0; this.currentProtected = false
    this.fontRequirements.clear(); this.fontRequirementsVersion++; this.gutters.clear(); this.guttersStale = true
    const records = packet.nodes ?? [], frames: Array<{ frame: HTMLIFrameElement; id: string }> = []
    const root = records[0]!
    const main = this.subtree(records, root.id)
    // The top document record maps onto the sandbox document itself.
    this.records.set(root.id, root); this.dom.set(root.id, doc); this.ids.set(doc, root.id)
    const built = this.build(main.slice(1), doc, frames, scrolls)
    const html = main[1] ? built.get(main[1].id) as Element | undefined : undefined
    if (html && packet.document_id !== this.documentId) { doc.documentElement.replaceWith(html); this.csp(doc) }
    else if (html) {
      const root = doc.documentElement
      // Keep the sandbox root stable; all content and attributes still come
      // exclusively from this validated snapshot, including protection resets.
      for (const attribute of [...root.attributes]) root.removeAttribute(attribute.name)
      for (const attribute of [...html.attributes]) root.setAttribute(attribute.name, attribute.value)
      root.replaceChildren(...html.childNodes)
      const id = main[1]!.id
      this.dom.set(id, root); this.ids.set(root, id)
      const style = this.styled.get(`${id}#style`); if (style?.kind === 'attr') style.node = root
      this.csp(doc)
    }
    if (root.adopted?.length) this.setStyled(root.id, { kind: 'adopted', raw: root.adopted as string[], node: doc, keys: [] })
    else { this.shadows.delete(doc); this.shadowKeys.delete(doc); doc.adoptedStyleSheets = [] }
    this.hydrateFrames(frames, records, scrolls)
  }
  private op(op: Mirror2Op, scrolls: Array<[Element, number, number]>): void {
    const node = this.dom.get(op.id)
    if (!node) return // removed earlier in this packet
    switch (op.op) {
      case 'gutter': this.gutters.set(op.id, { width: op.width, hidden: op.hidden }); this.guttersStale = true; break
      case 'fonts': this.fontRequirements.set(op.id, op.required); this.fontRequirementsVersion++; this.fontsAt = performance.now(); this.shadowFonts(node as Document, op.absent ?? []); break
      case 'children': {
        const frames: Array<{ frame: HTMLIFrameElement; id: string }> = []
        // A frame's child is its document: rebuild the frame's own document.
        if (this.records.get(op.id)?.kind === 'frame') {
          const nested = (node as HTMLIFrameElement).contentDocument
          if (nested) {
            this.forgetTree(nested)
            if (!op.nodes.length) nested.documentElement?.replaceChildren()
          }
          this.hydrateFrames([{ frame: node as HTMLIFrameElement, id: op.id }], op.nodes, scrolls)
          break
        }
        const doc = node.nodeType === 9 ? node as Document : node.ownerDocument!
        const fresh = this.build(op.nodes, doc, frames, scrolls)
        const container: Node = node
        const desired: Node[] = [], shadowIds: string[] = []
        for (const id of op.children) {
          const record = this.records.get(id)
          if (record?.kind === 'shadow') { shadowIds.push(id); continue }
          const child = fresh.get(id) ?? this.dom.get(id); if (child) desired.push(child)
        }
        // A kept descendant may still be inside a wrapper we are about to retire.
        // Move it first, including from a shadow root or frame, so its index survives.
        for (const child of desired) {
          let ancestor: Node | null = child.parentNode
          while (ancestor && ancestor !== container) ancestor = ancestor.parentNode
            ?? (ancestor.nodeType === 11 ? (ancestor as ShadowRoot).host ?? null
              : ancestor.nodeType === 9 ? (ancestor as Document).defaultView?.frameElement ?? null : null)
          if (ancestor === container && child.parentNode !== container) {
            container.appendChild(child)
          }
          const record = this.records.get(this.ids.get(child) ?? ''); if (record) record.parent = op.id
        }
        const keep = new Set(desired)
        const headPrefix: ChildNode[] = []
        // The renderer's own head nodes (the page policy and the scrollbar style) are not the page's:
        // a head update keeps them pinned at the front so @layer chariox-native-scrollbar stays first.
        // Forgotten before removal: a detached iframe no longer exposes its document.
        let detachedFullscreen = false
        for (const child of Array.from(container.childNodes)) {
          if (keep.has(child) || isRegionOverlay(child) || isTileInk(child)) continue
          if (!this.ids.has(child) && child.nodeType === 1 && (child as Element).matches?.('meta[http-equiv], style[data-chariox-native-scrollbar]')) { headPrefix.push(child); continue }
          if (child.nodeType === 1 && ((child as Element).hasAttribute?.('chariox-fullscreen') || Boolean((child as Element).querySelector?.('[chariox-fullscreen]')))) detachedFullscreen = true
          this.forgetTree(child); container.removeChild(child)
        }
        if (detachedFullscreen) {
          const detachedDoc = node.nodeType === 9 ? node as Document : node.ownerDocument
          if (detachedDoc) syncFullscreenPatches(detachedDoc)
          if (this.doc && detachedDoc !== this.doc) syncFullscreenPatches(this.doc)
        }
        const ordered = headPrefix.length ? [...headPrefix, ...desired] : desired
        for (let i = 0; i < ordered.length; i++) if (container.childNodes[i] !== ordered[i]) {
          container.insertBefore(ordered[i]!, container.childNodes[i] ?? null)
        }
        for (const id of shadowIds) { const record = this.records.get(id)!; const fragment = fresh.get(id); if (fragment && node.nodeType === 1) this.attachShadow(node as Element, record, fragment as DocumentFragment) }
        const ownerDoc = node.nodeType === 9 ? node as Document : node.ownerDocument
        if (ownerDoc && (node.nodeType === 9 || node === ownerDoc.documentElement) && ownerDoc.documentElement) {
          const headChildren = Array.from(ownerDoc.head?.children ?? [])
          if (!headChildren.some(el => !this.ids.has(el) && el.matches('meta[http-equiv]')) || !headChildren.some(el => !this.ids.has(el) && el.matches('style[data-chariox-native-scrollbar]'))) this.csp(ownerDoc)
        }
        // Changed options (also beneath an optgroup) reset a select's selection: restore its recorded state.
        const select = node.nodeType === 1 ? (node as Element).closest('select') : null, selected = select && this.records.get(this.ids.get(select) ?? '')?.form
        if (selected) this.form(select!, selected)
        this.hydrateFrames(frames, op.nodes, scrolls)
        break
      }
      case 'attr': {
        const element = node as Element; const record = this.records.get(op.id)!
        record.attrs ??= {}
        const keepSuppressedInputmode = op.name === 'inputmode' && isPhoneKeyboardActive() && this.phoneKeyboardSuppressed.has(element as HTMLElement)
        if (op.value === null) {
          delete record.attrs[op.name]
          if (op.name === 'style') this.styled.delete(`${op.id}#style`)
          if (keepSuppressedInputmode) { element.setAttribute('data-chariox-orig-inputmode', ''); element.setAttribute('inputmode', 'none') }
          else element.removeAttribute(op.name)
        } else {
          record.attrs[op.name] = op.value
          if (op.name === 'style') this.setStyled(op.id, { kind: 'attr', raw: op.value, node: element, keys: [] })
          else if (keepSuppressedInputmode) { element.setAttribute('data-chariox-orig-inputmode', op.value); element.setAttribute('inputmode', 'none') }
          else element.setAttribute(op.name, attrValue(element, op.name, op.value))
        }
        if (op.name === 'popover') {
          if (op.value !== null) this.fullscreenAddedPopoverAttr.delete(element)
          else if (record.state?.fullscreen) this.states.push(element)
        }
        if (op.name === 'style' && op.value === null) { this.opaqueLayout(record, element); keepRegionSurfaceLayout(element as HTMLElement) }
        if (op.name === 'style' && element === element.ownerDocument.documentElement) this.scrollAnchoring(element.ownerDocument)
        if (op.name === 'href' && record.res !== undefined && element.localName === 'use') this.image(op.id, element, record.res) // its sprite file + the new fragment
        if (op.name === 'chariox-sizes' && element.localName === 'img') this.image(op.id, element, record.res ?? null)
        if (op.name === 'chariox-density' && record.res !== undefined && element.localName === 'img') this.image(op.id, element, record.res)
        if (op.name === 'chariox-intrinsic' && record.res !== undefined && element.localName === 'img' && !this.resources.has(record.res)) this.image(op.id, element, record.res)
        if (op.name !== 'style' && record.kind === 'tile' && this.tileUrls.has(op.id)) this.paintTile(op.id, element as HTMLElement)
        if ((op.name === 'chariox-password' || op.name === 'type' || op.name === 'autocomplete' || op.name === 'inputmode')
          && this.phoneKeyboardTarget?.element === element
          && this.active() === element) {
          this.syncMirrorPhoneKeyboardContext(element as HTMLElement)
        }
        break
      }
      case 'text': node.textContent = op.text; this.records.get(op.id)!.text = op.text; break
      case 'css': { this.records.get(op.id)!.css = op.css; this.setStyled(op.id, { kind: 'css', raw: op.css, node: node as Element, keys: [] }); break }
      case 'adopted': this.setStyled(op.id, { kind: 'adopted', raw: op.sheets as string[], node: node as Document | ShadowRoot, keys: [] }); break
      case 'form': { const record = this.records.get(op.id)!, form = record.form = { value: '', checked: false, selected_index: -1, selection_start: null, selection_end: null, ...record.form, ...op.form }; this.form(node as Element, form); break }
      case 'scroll': scrolls.push([node as Element, op.scroll[0], op.scroll[1]]); break
      case 'size': { const style = (node as HTMLElement).style; const record = this.records.get(op.id)!; record.size = op.size; const fsBox = Boolean(record.state?.fullscreen) && node !== node.ownerDocument?.documentElement; style.setProperty('width', fsBox ? '100%' : `${op.size[0]}px`, 'important'); style.setProperty('height', fsBox ? '100%' : `${op.size[1]}px`, 'important'); if (record.kind === 'tile') this.paintTile(op.id, node as HTMLElement); break }
      case 'res': this.image(op.id, node as Element, op.res); break
      case 'fragment': { const record = this.records.get(op.id)!; if (op.fragment === null) delete record.fragment; else record.fragment = op.fragment; break }
      case 'state': { const record = this.records.get(op.id)!; record.state = { ...record.state, ...op.state }; this.states.push(node as Element); break }
    }
  }
  // Opaque region pixels paint as the element's own background: they scroll and
  // reflow with the mirrored layout instead of floating at a stale viewport box.
  private tile(tile: Mirror2Tile): void {
    const element = this.dom.get(tile.node_id) as HTMLElement | undefined; if (!element) return
    const shown = this.tileUrls.get(tile.node_id), shownBox = this.tileBoxes.get(tile.node_id)
    const record = this.records.get(tile.node_id)
    // Row 2842: kernel-driven eviction of an off-screen <video> still (CLEAR_STILL) immediately frees its blob
    // and clears its background-image so viewer and kernel stay in exact lockstep.
    if (tile.data_base64 === CLEAR_STILL && record?.kind === 'tile' && record.tag === 'video') {
      releasePatch(element)
      if (shown?.startsWith('blob:')) URL.revokeObjectURL(shown)
      const under = this.tileUnder.get(tile.node_id)
      if (under?.url.startsWith('blob:')) URL.revokeObjectURL(under.url)
      this.tileUrls.delete(tile.node_id); this.tileBoxes.delete(tile.node_id); this.clearTiles.delete(tile.node_id); this.tileTurns.delete(tile.node_id); this.tileUnder.delete(tile.node_id)
      this.restoreAuthored(record, element)
      return
    }
    // The sandbox paints a canvas through its CSS background. A small first
    // still can paint without a blob fetch. Canonicalize before putting it in CSS.
    const url = !shown && element.localName === 'canvas' && tile.data_base64.length <= BULK_ACK_BYTES
      ? `data:image/png;base64,${btoa(atob(tile.data_base64))}`
      : URL.createObjectURL(new Blob([bytesOf(tile.data_base64) as Uint8Array<ArrayBuffer>], { type: 'image/png' }))
    if (!shown || !shownBox) { this.showTile(tile, element, url); return }
    // Row 488 (NYT idle, "an image disappears for a moment and comes back"): a new still replaced the shown one's background,
    // which paints only once the new image is decoded (by the CSS image path, whatever was decoded before), so the tile was
    // empty for a frame. The new still now lies over the shown one, two background layers, until it has surely painted.
    const turn = ++this.tileSwaps; this.tileTurns.set(tile.node_id, turn)
    this.tileUnder.set(tile.node_id, { url: shown, box: shownBox })
    this.showTile(tile, element, url)
    setTimeout(() => {
      if (this.tileTurns.get(tile.node_id) === turn) {
        this.tileUnder.delete(tile.node_id)
        if (this.tileUrls.get(tile.node_id) === url && this.dom.get(tile.node_id) === element) this.paintTile(tile.node_id, element)
      }
      if (shown.startsWith('blob:')) URL.revokeObjectURL(shown)
    }, 1000)
  }
  private showTile(tile: Mirror2Tile, element: HTMLElement, url: string): void {
    if (element.dataset.mirrorRegionMode !== 'video') releasePatch(element)
    const first = !this.tileUrls.has(tile.node_id)
    this.tileUrls.set(tile.node_id, url)
    this.tileBoxes.set(tile.node_id, { x: tile.x, y: tile.y, width: tile.width, height: tile.height })
    const record = this.records.get(tile.node_id), clear = tile.data_base64 === CLEAR_STILL, wasClear = this.clearTiles.has(tile.node_id)
    if (clear) this.clearTiles.add(tile.node_id); else this.clearTiles.delete(tile.node_id)
    // A clear still after a painted one (or the reverse) restores the author's style before the tile's layout and paint.
    if ((first || clear !== wasClear) && record?.kind === 'tile') {
      // Remove the placeholder (or a poster's) by restoring author CSS.
      this.restoreAuthored(record, element)
    } else this.paintTile(tile.node_id, element)
  }
  /** Row 2780: crop the live navigation preview picture (composited via VideoSink snapshot when present,
   * falling back to `previewCanvas`) into each visible unbacked <video> tile right before hiding the
   * preview on handover, avoiding an empty/black flash until the first region-video frame arrives. */
  seedVideoTilesFromPreview(previewCanvas: HTMLCanvasElement, snapshotPreview?: (context: CanvasRenderingContext2D) => boolean): number {
    if (this.disposed || !this.doc) return 0
    const canvasW = previewCanvas.width, canvasH = previewCanvas.height
    const [viewW, viewH] = this.currentSize
    if (!(canvasW > 0 && canvasH > 0 && viewW > 0 && viewH > 0)) return 0
    const ownerDoc = previewCanvas.ownerDocument ?? this.container.ownerDocument
    if (!ownerDoc) return 0
    const scaleX = canvasW / viewW, scaleY = canvasH / viewH
    let seeded = 0
    let source: HTMLCanvasElement | null = null
    const resolveSource = (): HTMLCanvasElement => {
      if (source) return source
      if (snapshotPreview) {
        try {
          const surface = ownerDoc.createElement('canvas')
          surface.width = canvasW; surface.height = canvasH
          const sctx = surface.getContext('2d')
          if (sctx && snapshotPreview(sctx)) {
            source = surface
            return source
          }
          surface.width = 0; surface.height = 0
        } catch { /* fall back to previewCanvas */ }
      }
      source = previewCanvas
      return source
    }
    try {
      for (const [id, record] of this.records) {
        if (record.kind !== 'tile' || record.tag !== 'video' || record.ns) continue
        if (this.tileUrls.has(id) || this.posterUrl(record)) continue
        const element = this.dom.get(id) as HTMLElement | undefined
        if (!element || !element.isConnected || element.dataset.mirrorRegionMode === 'video' || typeof element.getBoundingClientRect !== 'function') continue
        const box = element.getBoundingClientRect()
        if (!(box.width >= 2 && box.height >= 2)) continue
        let viewX = box.left, viewY = box.top
        for (let frame = element.ownerDocument?.defaultView?.frameElement as HTMLElement | null | undefined; frame && frame !== this.frame; frame = frame.ownerDocument?.defaultView?.frameElement as HTMLElement | null | undefined) {
          const outer = frame.getBoundingClientRect(), style = frame.ownerDocument?.defaultView?.getComputedStyle(frame)
          viewX += outer.left + frame.clientLeft + (parseFloat(style?.paddingLeft ?? '') || 0)
          viewY += outer.top + frame.clientTop + (parseFloat(style?.paddingTop ?? '') || 0)
        }
        const visLeft = Math.max(0, viewX), visTop = Math.max(0, viewY)
        const visRight = Math.min(viewW, viewX + box.width), visBottom = Math.min(viewH, viewY + box.height)
        const visW = visRight - visLeft, visH = visBottom - visTop
        if (!(visW >= 2 && visH >= 2)) continue
        const sx = visLeft * scaleX, sy = visTop * scaleY, sw = visW * scaleX, sh = visH * scaleY
        const dw = Math.max(1, Math.round(sw)), dh = Math.max(1, Math.round(sh))
        try {
          const crop = ownerDoc.createElement('canvas')
          crop.width = dw; crop.height = dh
          const ctx = crop.getContext('2d')
          if (!ctx) continue
          ctx.drawImage(resolveSource(), sx, sy, sw, sh, 0, 0, dw, dh)
          const url = crop.toDataURL('image/png')
          if (!url.startsWith('data:image/png;base64,')) continue
          this.showTile({ node_id: id, x: visLeft - viewX, y: visTop - viewY, width: visW, height: visH, data_base64: '' }, element, url)
          seeded++
        } catch { /* tainted or unavailable canvas context leaves existing tile untouched */ }
      }
    } finally {
      const scratch = source as HTMLCanvasElement | null
      if (scratch && scratch !== previewCanvas) { scratch.width = 0; scratch.height = 0 }
    }
    return seeded
  }
  private paintTile(id: string, element: HTMLElement): void {
    const tile = this.tileBoxes.get(id), url = this.tileUrls.get(id), under = this.tileUnder.get(id); if (!tile || !url) return
    // The clear still paints nothing: the author's background shows through the canvas, as it does natively.
    if (this.clearTiles.has(id)) { paintTileInk(element, tile, null); return }
    const outside = tileOutsideBox(tile, this.records.get(id)?.size ?? [0, 0])
    paintTileInk(element, tile, outside ? url : null, outside ? under?.url : undefined); if (outside) return
    const style = element.style, [left, top] = paddingOrigin(element)
    const layers: Array<[string, { x: number; y: number; width: number; height: number }]> = under ? [[url, tile], [under.url, under.box]] : [[url, tile]]
    style.setProperty('background-image', layers.map(([u]) => `url("${u}")`).join(', '), 'important'); style.setProperty('background-repeat', layers.map(() => 'no-repeat').join(', '), 'important')
    style.setProperty('background-origin', 'padding-box', 'important'); style.setProperty('background-clip', 'border-box', 'important')
    style.setProperty('background-position', layers.map(([, b]) => `${b.x - left}px ${b.y - top}px`).join(', '), 'important'); style.setProperty('background-size', layers.map(([, b]) => `${b.width}px ${b.height}px`).join(', '), 'important')
    keepRegionSurfaceLayout(element)
  }
  /** a retry owns the unsent edits before the old renderer retires, in order, with the selection and
   * focus changes they depend on, each pinned to its place in this replica (ids restart in the replacement mirror).
   * In-flight inputs stay with their original transport identity; scrolls are discarded. A click or range already written
   * has no outcome yet: `awaiting` carries it, so the edits handed over behind it follow its outcome (they are never aimed). */
  holdPendingTyping(hold: (action: Extract<Mirror2Action,{kind:'text'|'key'|'selection'|'click'|'focus'|'blur'}>, page: string, pin?: Pin, at?: PagePoint) => void, awaiting?: (outcome: Promise<void>) => void): void {
    const queued = this.queue; this.queue = []
    this.pendingInputs -= queued.filter(item => !pointerOnly(item.action)).length; this.progressed()
    const outstanding = [...this.focusOutcomes], latest = outstanding.at(-1)?.[1]
    if (latest) {
      // Handed over again (a later credit failure, the teardown), the same outstanding edits are the same outcome: the hold keeps its first place.
      let outcome = this.handoffOutcomes.get(latest)
      if (!outcome) {
        outcome = Promise.all(outstanding.map(([reply]) => reply)).then(() => { if (latest.refusedThrough) throw latest.error ?? new Error('browser input refused') })
        this.handoffOutcomes.set(latest, outcome)
      }
      awaiting?.(outcome)
    }
    // A region click goes out through the display transport and is not handed over, so the unaddressed edits behind it
    // (they would land in the previously focused field) are dropped up to the next independent click, focus or range.
    let orphaned = false
    for (const entry of queued) {
      if (entry.region) { orphaned = true; continue }
      const action=mirrorTransportAction(entry.action); if(!action||!['text','key','selection','click','focus','blur'].includes(action.kind))continue
      if (unaddressed(entry.action)) { if (orphaned || this.focusBoundary && entry.serial <= this.focusBoundary.refusedThrough) { this.onInputDropped?.('focus_refused'); continue } }
      else orphaned = false
      hold(action as Parameters<typeof hold>[0], entry.epoch.document_id, this.pin(action), this.point(action))
    }
  }
  /** Where the nodes an action addresses sit in this replica; the pin finds them in a replacement mirror. */
  pin(action: Mirror2Action): Pin | undefined {
    const fields = ADDRESSED[action.kind]; if (!fields) return undefined
    const where = fields.map(field => this.locate((action as Record<string, string>)[field]!))
    return resolve => {
      const next = { ...action } as Record<string, unknown>
      for (const [at, field] of fields.entries()) { const found = where[at] && resolve(where[at]!); if (!found) return null; next[field] = found }
      return next as HeldAction
    }
  }
  /** Where a primary click falls on the page this replica shows; a video that takes over has no nodes to find it by. */
  point(action: Mirror2Action): PagePoint | undefined {
    if (action.kind !== 'click' || (action as { button?: string }).button) return undefined
    const element = this.dom.get(action.node_id) as Element | undefined, width = this.frame.offsetWidth, height = this.frame.offsetHeight
    if (!element?.getBoundingClientRect || !width || !height) return undefined
    const box = element.getBoundingClientRect()
    let x = box.left + action.x, y = box.top + action.y
    for (let frame = element.ownerDocument.defaultView?.frameElement as HTMLElement | null | undefined; frame && frame !== this.frame; frame = frame.ownerDocument.defaultView?.frameElement as HTMLElement | null | undefined) {
      const outer = frame.getBoundingClientRect(), style = frame.ownerDocument.defaultView!.getComputedStyle(frame)
      x += outer.left + frame.clientLeft + (parseFloat(style.paddingLeft) || 0); y += outer.top + frame.clientTop + (parseFloat(style.paddingTop) || 0)
    }
    return x >= 0 && y >= 0 && x < width && y < height ? { x: x / width, y: y / height } : undefined
  }
  private locate(id: string): NodeLocator | null {
    const node = this.dom.get(id) ?? null
    return node && this.doc ? locateNode(this.doc, node) : null
  }
  resolve(locator: NodeLocator): string | null {
    const node = this.doc ? findNode(this.doc, locator) : null
    return node ? this.ids.get(node) ?? null : null
  }
  isTextEditable(nodeId: string): boolean {
    const node = this.dom.get(nodeId)
    return !!node && node.nodeType === 1 && isTextEditableTarget(node as Element)
  }
  close(options?:{preserveFrame?:boolean;holdTyping?:Parameters<BrowserMirror2Renderer['holdPendingTyping']>[0]}): void {
    // A copy that failed by itself is closed before the view that takes over asks where the button came down.
    const pressed = options?.preserveFrame ? this.pressedAt : undefined
    this.releaseMirrorPhoneKeyboard(true)
    if(options?.preserveFrame&&options.holdTyping)this.holdPendingTyping(options.holdTyping)
    this.composingId = null
    this.clearLocalEcho(false)
    this.scrollCooldownSuppressed = false
    this.clearFocusHold(); this.focusWithheld = undefined; this.selectionWithheld = undefined
    this.clearEditableCaret()
    this.clearRangeSync()
    this.clearSelectAllContextMenuSuppression()
    this.pendingSelectAll = null
    this.materializeRequested = false
    this.onMaterialize = undefined
    this.clearPickedIndexHolds()
    this.clearOptionHolds()
    this.clearAllCheckedHolds()
    this.cancelPendingMove(); if (this.leaveTimer !== undefined) { clearTimeout(this.leaveTimer); this.leaveTimer = undefined }
    this.previewUrl = undefined
    this.regionSlots?.close(Boolean(options?.preserveFrame)); this.cursorAsk?.close(); this.cursorRegion = null; this.pointerReported = false; this.disposed = true; clearTimeout(this.placeTimer); this.clearDeferredScrollFlush(); this.clearAtRestAnchor(); this.cancelKernelScrollGlide(false); this.deferredRoot = null; this.onEmptyPaint = undefined; this.onTiming = undefined; if (!this.retention) { this.sheetCache.clear(); this.fontCache.clear() } this.sheets.clear(); this.clearPickedHolds(); this.releasePointer(); this.pressedAt = pressed; this.queue=[]; this.pendingInputs=0; this.progressed(); this.wheel.close(); this.scrollTargets.clear(); if (this.scrollFrame) { cancelAnimationFrame(this.scrollFrame); this.scrollFrame = 0 }
    const owner = this.container.ownerDocument
    owner.removeEventListener('keydown', this.holdKeys, true)
    owner.removeEventListener('pointerdown', this.arrestWheelOnThumb, true)
    owner.removeEventListener('pointerup', this.releasePointer, true)
    owner.removeEventListener('pointercancel', this.releasePointer, true)
    try { owner.defaultView?.removeEventListener('blur', this.releasePointer) } catch { /* detached or cross-origin window during teardown */ }
    if(options?.preserveFrame) {this.navigation.preserve();return}
    this.doc = null
    for (const url of [...this.resources.values(), ...this.sprites.values()]) if (url.startsWith('blob:')) URL.revokeObjectURL(url)
    for (const url of this.tileUrls.values()) if (url.startsWith('blob:')) URL.revokeObjectURL(url)
    this.tileTurns.clear(); this.tileUnder.clear()
    URL.revokeObjectURL(this.absentFont); this.clearPlaceholders(); this.wheel.close(); this.sprites.clear(); this.deferred.clear(); this.resources.clear(); this.slices.clear(); this.tileUrls.clear(); this.tileBoxes.clear(); this.clearTiles.clear(); this.dom.clear(); this.records.clear(); this.styled.clear(); this.shadowRoots.clear(); this.navigation.close()
  }
}

export interface Mirror2Transport { prioritize?():()=>void; receiving?(): boolean; protocolVersion: number; request(request: unknown, options?: {onWritten?:()=>void}): Promise<unknown> }
// Protocol 489: the kernel deflates packet bodies in the subscription's
// context (sync flush per packet, a fresh context per reset), so the viewer
// inflates them strictly in sequence order. Inflation is bounded before parsing.
export class Mirror2Inflater {
  private writer: WritableStreamDefaultWriter<BufferSource>
  private reader: ReadableStreamDefaultReader<Uint8Array>
  constructor() { const stream = new DecompressionStream('deflate-raw'); this.writer = stream.writable.getWriter(); this.reader = stream.readable.getReader() }
  async inflate(packet: unknown, size: unknown): Promise<string> {
    if (!(typeof packet === 'string' || packet instanceof Uint8Array) || !Number.isSafeInteger(size) || (size as number) < 2 || (size as number) > 256 * 1024 * 1024) throw Error('mirror packet bounds')
    void this.writer.write((typeof packet === 'string' ? bytesOf(packet) : packet) as Uint8Array<ArrayBuffer>).catch(() => {})
    const body = new Uint8Array(size as number); let at = 0
    while (at < body.length) { const { done, value } = await this.reader.read(); if (done || value.length > body.length - at) throw Error('mirror packet bounds'); body.set(value, at); at += value.length }
    return new TextDecoder('utf-8', { fatal: true }).decode(body)
  }
  close(): void { void this.writer.abort().catch(() => {}); void this.reader.cancel().catch(() => {}) }
}
type Binding = { tab_id: string; generation: number; device_scale_factor: 1 | 2; layout_width?: number; layout_height?: number }
const GAP_MS = 500
// The id fields of the actions that address page nodes; these ids are valid only in the mirror that issued them.
const ADDRESSED: Partial<Record<Mirror2Action['kind'], string[]>> = { click: ['node_id'], focus: ['node_id'], blur: ['node_id'], selection: ['anchor_id', 'focus_id'] }
// The oldest outstanding credit is answered within its wait; one overdue by this much was orphaned by the transport.
const LOST_MS = 1000
// A viewer with no input and no page change for this long is idle: one credit, parked for the idle wait.
const IDLE_AFTER_MS = 3000
// A snapshot the kernel has not marked complete (still draining, or a page whose load never finishes) keeps the
// full window only this long after the last change, so a stuck `readyState` cannot keep the view from going idle.
const INCOMPLETE_SNAPSHOT_IDLE_AFTER_MS = 15_000
// Credit-gated push: `credits` long-poll requests stay outstanding; packets
// apply strictly in sequence. A lasting gap or repeated failure asks for a fresh snapshot.
function mirrorTransportAction(action:Mirror2Input):Mirror2Action|null {
  if (action.kind === 'drag') return null
  if (!('modifiers' in action)) return action
  return { kind: 'key', key: mirrorChordKey(action) }
}
type Renderer = Pick<BrowserMirror2Renderer, 'ready' | 'apply' | 'close' | 'frame'> & Partial<Pick<BrowserMirror2Renderer, 'pressedAt' | 'holdPendingTyping' | 'pin' | 'point' | 'resolve' | 'isTextEditable' | 'settleInput' | 'bindRegions' | 'painted' | 'acceptsInput' | 'onEmptyPaint' | 'onTiming' | 'knownSheets' | 'knownFonts' | 'setInteractive' | 'readyForHandover' | 'viewportFilled' | 'holdForHandover' | 'handover' | 'requireNativeFonts' | 'documentId' | 'onInputDropped' | 'sequence' | 'rootScrollIncluded' | 'onPositionDue' | 'onMaterialize' | 'pressesLink' | 'visitedLinks' | 'frameCursor' | 'typeAheadGate' | 'typeFor' | 'seenDocument' | 'shownDocument' | 'releaseTypeAhead' | 'takeTypeAhead' | 'showHistoryPreview' | 'cancelHistoryPreview' | 'onContextMenu' | 'pasteText' | 'deleteSelection' | 'selectAll'>>
// A failure streak that outlives this with no packet is terminal (the runtime then
// shows protected video and retries later); shorter streaks back off.
const FAILING_MS = 15_000
// A renderer that answers late (a page still parsing) is busy, not failing: its timeouts get the longer bound.
const BUSY_FAILING_MS = 120_000
// Both are a kernel that answers late: its renderer timed out, or its serialized credits outlast the viewer's own request timeout.
const cdpTimeout = (error: unknown): boolean => /browser_cdp_timeout|kernel request timed out/.test(String((error as Error | undefined)?.message ?? error))
export async function attachBrowserMirror2(transport: Mirror2Transport, container: HTMLElement, binding: Binding, handlers: { failure(error: unknown): void; preparing?(packet: Mirror2Packet): void; beforeApply?(packet: Mirror2Packet): Promise<void> | undefined; prepareReset?(packet: Mirror2Packet): boolean; inputFailure?(error: unknown, kind: string): void; heldTyping?(action:Mirror2Action,page:string,pin?:Pin,at?:PagePoint):void; regions?(slots: Mirror2RegionSlot[]): void; regionInput?(id: string, action: Mirror2Action): Mirror2RegionSend | false; packet?(packet: Mirror2Packet): void; presented?(packet: Mirror2Packet): void; linkPress?(): void; timing?(sample:Mirror2Timing):void; diagnostic?(stage:string,error:unknown,sequence?:number):void }, { credits = CREDIT_WINDOW, liveCredits = undefined as (() => number) | undefined, waitMs = 2000, idleWaitMs = undefined as number | undefined, failingMs = FAILING_MS, busyFailingMs = BUSY_FAILING_MS, preserveFrameOnFailure=false, prefetch = false, retention = undefined as Mirror2Retention | undefined, preattachedSubscription = undefined as Record<string, unknown> | undefined, renderer: createRenderer = (container: HTMLElement, send: ConstructorParameters<typeof BrowserMirror2Renderer>[1], retained?: Mirror2Retention): Renderer => new BrowserMirror2Renderer(container, send, undefined, retained) } = {}) {
  if (!Number.isInteger(transport.protocolVersion) || transport.protocolVersion < browserMirror2MinimumProtocolVersion) throw Error('DOM mirror v2 requires protocol 550')
  const request = async (command: unknown, onWritten?:()=>void): Promise<any> => { const response = await transport.request({ KernelBrowser: { command } },onWritten?{onWritten}:undefined) as { KernelBrowser?: { result?: unknown } }; if (!response.KernelBrowser?.result) throw Error('invalid mirror response'); return response.KernelBrowser.result }
  const releaseHold = transport.prioritize?.() ?? (() => {})
  let priorityReleased = false
  const releasePriority = () => { if (!priorityReleased) { priorityReleased = true; releaseHold() } }
  let subscription_id = ''
  let layoutDelta = false
  // Up to eight credits while the page or the viewer is active (four once packets are big), one when idle (one heartbeat per wait).
  let closed = false, inflight = 0, applied = 0, sentAck = 0, needAckThrough = 0, wantReset = true, resetOutstanding = false, wantResend = false, resendOutstanding = false, wantMaterialize = false, activeAt = -Infinity, gapSince = 0, failures = 0, failingSince = 0, failGeneration = 0
  let refillTimer: ReturnType<typeof setTimeout> | undefined
  const buffered = new Map<number, Mirror2WirePacket>()
  const included = new Map<number, number>() // by packet sequence: the viewer's newest page scroll answered when it was asked for
  // The credits in flight follow the size of recent replies: all `credits` while they are small, the floor once they are big.
  let typical = 0
  // Row 486: a hidden (warm) view keeps one long poll instead of a window: the kernel admits 64 pending controller replies
  // for every viewer together, and a dozen warm Tabs with eight credits each crossed it during fast switching.
  const supportsLeft = transport.protocolVersion >= 1117
  const pageView = container.ownerDocument?.defaultView
  const onPhoneScreen = () => Boolean(pageView && kioskWindow(pageView, pageView.location?.href ?? ''))
  onPhoneScreen()
  const cap = (): number => Math.max(1, Math.min(credits, liveCredits?.() ?? credits))
  const window = (): number => Math.min(cap(), Math.max(Math.min(CREDIT_FLOOR, cap()), Math.floor(CREDIT_BYTES / Math.max(typical, 1))))
  let answeredSheets = '', answeredFonts = '' // the retained-sheet and retained-font lists the kernel last answered a credit for
  const outstanding: Array<{ reset: boolean, wait: number, oldestAt: number }> = [] // credits in flight, oldest first
  // In sequence order: inflate in the context, then restore what a compact delta implies.
  let inflater: Mirror2Inflater | null = null, base: Mirror2Packet | null = null
  const expand = async (wire: Mirror2WirePacket): Promise<Mirror2Packet> => {
    if (wire.reset) { inflater?.close(); inflater = null }
    let body: Mirror2WirePacket = wire
    if (wire.encoding !== undefined) {
      if (wire.encoding !== 'deflate') throw Error('mirror packet bounds')
      const text = await (inflater ??= new Mirror2Inflater()).inflate(wire.packet ?? wire.packet_base64, wire.packet_bytes)
      body = JSON.parse(text) as Mirror2WirePacket
      if (body.sequence !== wire.sequence || Boolean(body.reset) !== Boolean(wire.reset)) throw Error('foreign mirror packet')
    }
    const media = { resources: wire.resources ?? [], tiles: wire.tiles ?? [] }
    if (wire.reset) {
      const packet = decodeMirror2Packet({ ...body, ...media } as Mirror2Packet)
      if (packet.subscription_id !== subscription_id || packet.tab_id !== binding.tab_id || packet.generation !== binding.generation) throw Error('foreign mirror packet')
      return packet
    }
    if (!base) throw Error('mirror lost base')
    const header = (name: 'scroll' | 'focused' | 'focus_visible' | 'page_wheel' | 'media_playing' | 'selection' | 'fragment' | 'snapshot_complete' | 'snapshot_viewport_complete' | 'font_failures') => Object.hasOwn(body, name) ? body[name] : base![name] ?? (name === 'snapshot_complete' || name === 'focus_visible' || name === 'page_wheel' || name === 'media_playing' ? false : name === 'font_failures' ? [] : null)
    return decodeMirror2Packet({ ...body, ...media, subscription_id, tab_id: binding.tab_id, generation: binding.generation, document_id: base.document_id, base_sequence: wire.sequence - 1, reset: false,
      css_width: layoutDelta && Object.hasOwn(body, 'css_width') ? body.css_width : base.css_width, css_height: layoutDelta && Object.hasOwn(body, 'css_height') ? body.css_height : base.css_height, device_scale_factor: base.device_scale_factor, scroll: header('scroll'), ...(base.scroll_ack !== undefined || Object.hasOwn(body, 'scroll_ack') ? { scroll_ack: Object.hasOwn(body, 'scroll_ack') ? body.scroll_ack : base.scroll_ack } : {}), focused: header('focused'), focus_visible: header('focus_visible'), page_wheel: header('page_wheel'), media_playing: header('media_playing'), selection: header('selection'), fragment: header('fragment'), snapshot_complete: header('snapshot_complete'), ...(base.snapshot_viewport_complete !== undefined || Object.hasOwn(body, 'snapshot_viewport_complete') ? { snapshot_viewport_complete: header('snapshot_viewport_complete') } : {}), font_failures: header('font_failures') } as Mirror2Packet)
  }
  // Prepare the sandbox iframe in parallel with mirror_subscribe so first paint does not wait serially for both.
  // undo/redo keep the mirror's frame, focus and epoch admission.
  const renderer = createRenderer(container, async (action, epoch, onWritten, retried) => { activeAt = performance.now(); if (action.kind === 'click' && retried !== true && renderer.pressesLink?.(action.node_id)) handlers.linkPress?.()
    // The input leaves first on the wire (after async encryption): only refill an idle window once the input
    // has actually been written, and after a brief gap when a credit is already waiting in the kernel so redundant
    // mirror_next packets never overtake the click or inflate its TCP segment burst on lossy links.
    let refilled = false
    const refill = () => {
      if (refilled || closed) return
      refilled = true
      if (inflight > 0) {
        clearTimeout(refillTimer)
        refillTimer = setTimeout(() => { refillTimer = undefined; if (!closed) fill() }, 10)
      } else fill()
    }
    const pending = request(action.kind === 'drag' ? { op: 'input', tab_id: binding.tab_id, generation: binding.generation, input: action } : { op: 'mirror_input', tab_id: binding.tab_id, generation: binding.generation, document_id: epoch.document_id, subscription_id, sequence: epoch.sequence, action: mirrorTransportAction(action)! }, () => { onWritten?.(); refill() })
    void pending.then(refill, refill) // the caller below handles a refusal; this branch must not raise it a second time
    try { const reply = await pending; if(retried===true)handlers.diagnostic?.('mirror_input_retried','input_retried',epoch.sequence); return reply } catch(error) { if(!closed){handlers.diagnostic?.('mirror_input_refused',error,epoch.sequence);if(retried===false&&staleMirrorInput(error))throw new Mirror2InputStale(error);handlers.inputFailure?.(error, action.kind)} throw error } }, retention)
  const retentionToken = retention ? Symbol('mirror2-retention') : undefined
  const releaseRetention = () => { if (retentionToken) retention?.release(retentionToken) }
  retention?.begin()
  const initSheets = renderer.knownSheets?.() ?? [], initFonts = renderer.knownFonts?.() ?? []
  const preattached = preattachedSubscription && typeof preattachedSubscription.subscription_id === 'string' && preattachedSubscription.subscription_id.length > 0 && preattachedSubscription.tab_id === binding.tab_id && preattachedSubscription.generation === binding.generation ? preattachedSubscription : undefined
  if (retentionToken && transport.protocolVersion >= 1024 && !preattached) retention?.pin(retentionToken, initSheets, initFonts)
  const subscribe = { op: 'mirror_subscribe', ...binding, wire: 2, font_requirements:true, ...(transport.protocolVersion >= 567 ? {font_absent:true} : {}), ...(transport.protocolVersion >= webFeatureMinimumProtocolVersion ? {viewport_first:true, visited_links:true} : {}), ...(transport.protocolVersion >= browserLayoutDeltaProtocolVersion ? {layout_delta:true} : {}), ...(transport.protocolVersion >= browserChildSpliceProtocolVersion ? {child_splice:true} : {}), ...(transport.protocolVersion >= 1024 ? { inline_initial_packet: true, ...(initSheets.length ? { known_sheets: initSheets } : {}), ...(initFonts.length ? { known_fonts: initFonts } : {}) } : {}), ...(prefetch && transport.protocolVersion >= browserPrefetchMinimumProtocol ? { prefetch: true } : {}), ...(handlers.preparing ? {navigation_preview:true} : {}) }
  const subscribePromise = preattached ? Promise.resolve(preattached) : request(subscribe)
  subscribePromise.catch(() => {})
  const readyPromise = renderer.ready()
  readyPromise.catch(() => {})
  let subscribed: any
  try {
    subscribed = await subscribePromise
    subscription_id = subscribed.subscription_id as string
    // Row 487: a kernel that accepted `layout_delta` names a new page size in a delta's header (the copy here was already laid
    // out at it by the surface); others re-snapshot, and their deltas keep the base's size.
    layoutDelta = subscribed.layout_delta === true
  } catch (error) {
    releasePriority()
    releaseRetention()
    renderer.close()
    throw error
  }
  renderer.visitedLinks = subscribed.visited_links === true
  renderer.requireNativeFonts?.(subscribed.font_requirements === true)
  if (supportsPointerCursor(transport.protocolVersion)) renderer.frameCursor = async (x, y) => String(((await request({ op: 'pointer_cursor', tab_id: binding.tab_id, generation: binding.generation, x, y })) as { cursor?: unknown }).cursor)
  if (handlers.regions) renderer.bindRegions?.(subscription_id, handlers.regions, (id, action) => handlers.regionInput?.(id, action) ?? false)
  renderer.onInputDropped = why => handlers.diagnostic?.('mirror_input_dropped', `input_${why}`, renderer.sequence ?? 0)
  renderer.onPositionDue = () => { if (!closed && applied > 0) { credit(true); askOn() } }
  if (transport.protocolVersion >= 1102) {
    renderer.onMaterialize = () => {
      if (closed || !applied) return
      wantMaterialize = true
      activeAt = performance.now()
      credit()
    }
  }
  renderer.onTiming = sample => { if (sample.stage === 'mirror_navigation_paint') releasePriority(); handlers.timing?.(sample) }
  try { await readyPromise } catch (error) { releasePriority(); releaseRetention(); renderer.close(); await request({ op: 'mirror_close', subscription_id, generation: binding.generation }).catch(() => {}); throw error }
  // Notify consumers when the empty-page timer presents the last applied
  // frame. A silent/stalled credit must not keep the previous View attached.
  renderer.onEmptyPaint = () => {
    if (!closed && renderer.painted !== false) releasePriority()
    if (!closed && base && !base.fallback && (base.snapshot_complete === true || base.snapshot_viewport_complete === true) && renderer.painted !== false && renderer.frame.dataset.mirrorSequence === String(base.sequence)) handlers.presented?.(base)
  }
  let chain: Promise<void> = Promise.resolve()
  // Packets apply one at a time. A failed application rejects only its own
  // caller (which asks for a reset); later packets still drain.
  const drain = (): Promise<void> => { const run = chain.then(async () => {
    for (let wire = [...buffered.values()].find(p => p.reset || p.sequence === applied + 1); wire; wire = [...buffered.values()].find(p => p.reset || p.sequence === applied + 1)) {
      for (const seq of buffered.keys()) if (seq <= wire.sequence) buffered.delete(seq)
      const next = await expand(wire)
      if (closed) return
      if (next.fallback === 'navigation_preview' && handlers.preparing) { renderer.holdForHandover?.(); handlers.preparing(next) }
      else if (!next.fallback) {
        // native fallback recovery can start with an
        // ordinary reset. Hold it before any prefix reaches the visible view.
        if (next.reset && handlers.prepareReset?.(next) === true) renderer.holdForHandover?.()
        await handlers.beforeApply?.(next)
        await renderer.apply(next, included.get(next.sequence))
      }
      // Only an applied packet ends a failure streak (a reply that cannot be applied does not).
      base = next; failures = 0; failingSince = 0
      if (next.fallback && next.fallback !== 'navigation_preview' || renderer.painted === undefined) releasePriority()
      if (next.reset || next.fallback === 'navigation_preview' || next.ops?.length || next.resources.length || next.tiles.length) activeAt = performance.now()
      applied = next.sequence
      for (const seq of included.keys()) if (seq <= applied) included.delete(seq)
      if (next.fallback !== 'navigation_preview' && (wireBytes(wire) >= BULK_ACK_BYTES || next.snapshot_complete === false && next.snapshot_viewport_complete !== true)) {
        needAckThrough = Math.max(needAckThrough, applied)
      }
      if (next.reset) { wantReset = false; wantResend = false; wantMaterialize = false }
      if (next.fallback !== 'navigation_preview' || !handlers.preparing) handlers.packet?.(next)
      // Whole-page fallback ends this subscription. A reset on a later credit would
      // rebuild the held page while the viewer is still opening its video.
      if (next.fallback && next.fallback !== 'navigation_preview') {
        closed = true; buffered.clear(); inflater?.close()
        return
      }
    }
    if (buffered.size > CREDIT_WINDOW) { buffered.clear(); wantReset = true }
    // A gap is a reply lost with a dropped socket (or one overtaken by milliseconds: its duplicate is ignored):
    // the missing packet is asked for at once (protocol 501 resend). A gap that outlives its resend resets.
    if (buffered.size && transport.receiving?.()) setTimeout(() => { if (!closed) void drain().catch(() => { wantReset = true; fill() }) }, GAP_MS)
    if (!buffered.size) gapSince = 0
    else if (!gapSince && !transport.receiving?.()) {
      const since = gapSince = performance.now(); wantResend = true; fill()
      const check = (): void => { if (gapSince !== since || !buffered.size || closed) return; if (resendOutstanding || transport.receiving?.()) { setTimeout(check, GAP_MS); return } buffered.clear(); gapSince = 0; wantReset = true; fill() }
      setTimeout(check, GAP_MS)
    }
  }); chain = run.catch(() => { buffered.clear(); gapSince = 0 }); return run }
  // A retired subscription or generation never recovers by itself.
  // Stopping local credits and releasing the kernel subscription are separate: the latter happens once.
  let remoteClosed: Promise<void> | null = null
  const closeRemote = (): Promise<void> => remoteClosed ??= request({ op: 'mirror_close', subscription_id, generation: binding.generation }).then(() => {}, () => {})
  const unavailable = (error: unknown): boolean => error instanceof Error && ((error as Error & {code?:unknown}).code === 'local_browser_unavailable' || /\b(?:browser_unavailable|browser_display_unavailable|stale_browser_generation)\b/.test(error.message))
  const terminal = (error: unknown): boolean => unavailable(error) || (error instanceof Error && ((error as Error & {code?:unknown}).code === 'user_domain_stale_reference' || /stale or foreign mirror|MD-2: (?:browser operation failed: |host browser operation failed; refresh state or check host browser readiness \()[A-Za-z0-9_ .:-]*\bmirror_subscription_retired\b/.test(error.message)))
  const retired = (error: unknown): boolean => error instanceof Error && /MD-2: (?:browser operation failed: |host browser operation failed; refresh state or check host browser readiness \()Error stale_document_reference\b/.test(error.message)
  const fatal = (error: unknown): boolean => error instanceof Error && /(invalid|unsafe|foreign|executable|active|protected|mirror resource digest|mirror packet bounds)/.test(error.message)
  const idle = (): boolean => performance.now() - activeAt > (!base || base.snapshot_complete === true || base.snapshot_viewport_complete === true ? IDLE_AFTER_MS : INCOMPLETE_SNAPSHOT_IDLE_AFTER_MS)
  const credit = (position = false): void => {
    const reset = wantReset && !resetOutstanding, resend = !reset && wantResend && !resendOutstanding && applied > 0, materialize = !reset && wantMaterialize && applied > 0, generation = failGeneration
    if (reset) resetOutstanding = true
    if (resend) { resendOutstanding = true; wantResend = false }
    if (materialize) wantMaterialize = false
    inflight++
    let answered = false
    // A credit whose request the transport neither answers nor fails (a socket replaced without failing it) would
    // hold its packet until the request timeout: once it is the oldest and overdue, a resend fetches that packet.
    // The kernel starts a queued credit's wait when its predecessor is answered: the oldest is overdue a wait after that.
    // A quiet page with nothing else in flight parks its one credit for the idle wait: one heartbeat per wait,
    // and the kernel answers it the moment the page changes.
    const flush = position && !reset && !resend, wait = flush ? 0 : !reset && !resend && !wantReset && !wantResend && applied > 0 && inflight === 1 && buffered.size === 0 && idle() ? idleWaitMs ?? 5 * waitMs : waitMs
    const entry = { reset, wait, oldestAt: outstanding.length ? 0 : performance.now() }; outstanding.push(entry)
    // The kernel reads the list only for a reset: it comes with each reset credit and again once it changed (until a credit with it is answered).
    const sheets = renderer.knownSheets?.() ?? [], signature = sheets.join(), listSheets = sheets.length > 0 && (reset || !applied || signature !== answeredSheets)
    const fonts = renderer.knownFonts?.() ?? [], fontSignature = fonts.join(), listFonts = fonts.length > 0 && (reset || !applied || fontSignature !== answeredFonts)
    if (retentionToken && (listSheets || listFonts)) retention?.pin(retentionToken, listSheets ? sheets : undefined, listFonts ? fonts : undefined)
    const overdue = (): void => { if (closed || !outstanding.includes(entry)) return; if (outstanding[0] !== entry || entry.reset || transport.receiving?.()) { setTimeout(overdue, LOST_MS); return } const left = entry.oldestAt + entry.wait + LOST_MS - performance.now(); if (left > 0) { setTimeout(overdue, left); return } if (!resendOutstanding && applied) { wantResend = true; fill() } }
    setTimeout(overdue, wait + LOST_MS)
    const afterSequence = reset ? 0 : applied
    if (afterSequence > sentAck) sentAck = afterSequence
    // A resend can return an older packet from history: it includes no scroll for certain.
    const includes = resend ? 0 : renderer.rootScrollIncluded
    // A visible idle page also has just one poll. Mark the hidden poll explicitly
    // so the host can wake a visible page without waiting for overlapping requests.
    // On the phone's own screen (kiosk=1), visible polls send left:false so the host remembers
    // this tab was viewed on the phone even if the stream later closes without rest({ left: true }).
    const warm = !flush && supportsLeft && liveCredits?.() === 1
    const phoneVisible = !flush && !warm && supportsLeft && onPhoneScreen()
    request({ op: 'mirror_next', subscription_id, generation: binding.generation, after_sequence: afterSequence, drift_nodes: [], ...(listSheets ? { known_sheets: sheets } : {}), ...(listFonts ? { known_fonts: fonts } : {}), wait_ms: wait, ...(resend ? { resend: true } : {}), ...(flush ? { flush: true } : {}), ...(warm ? { left: true } : phoneVisible ? { left: false } : {}), ...(materialize ? { materialize: true } : {}) })
      .then(async (packet: Mirror2WirePacket) => {
        if (closed) return
        answered = true
        if (listSheets) answeredSheets = signature
        if (listFonts) answeredFonts = fontSignature
        if (!packet || packet.wire !== 2 || !Number.isSafeInteger(packet.sequence) || packet.sequence <= 0) throw Error('foreign mirror packet')
        if (packet.reset) resetOutstanding = false
        typical += (wireBytes(packet) - typical) / 4
        // A replayed or late copy of an applied packet is not a gap.
        if (packet.sequence > applied) { buffered.set(packet.sequence, packet); if (includes !== undefined && !included.has(packet.sequence)) included.set(packet.sequence, includes) }
        await drain()
      })
      .catch(error => {
        // A credit that failed (a dropped socket, a relay re-authentication) asks for a resend: the kernel may still
        // hold its long poll, which the resend's hurry ends, and the packet that poll issued comes back from history
        // (no full snapshot). A reply that could not be applied asks for a reset.
        // Credits sent before a failure that fail too (the same socket) count as that one failure for the backoff.
        if (reset) resetOutstanding = false
        if (materialize && !answered && !retired(error)) wantMaterialize = true
        // A credit refused because a navigation retired its document was answered, not lost: the next credit
        // takes the new document's reset. A resend would fetch that reset again behind the one in flight.
        if (retired(error)) return
        if (generation === failGeneration) { failures++; failGeneration++; if(!closed) handlers.diagnostic?.(answered ? "mirror_apply_retry" : "mirror_credit_retry",error,applied) }
        if (answered) wantReset = true; else wantResend = true
        failingSince ||= performance.now()
        if (!closed && (fatal(error) || terminal(error) || performance.now() - failingSince > (cdpTimeout(error) ? busyFailingMs : failingMs))) { closed = true; releasePriority(); releaseRetention(); handlers.diagnostic?.(fatal(error) ? "mirror_fatal" : terminal(error) ? "mirror_binding_retired" : "mirror_failing_streak",error,applied); inflater?.close(); renderer.close({preserveFrame:preserveFrameOnFailure,holdTyping:(action,page,pin,at)=>{const held=mirrorTransportAction(action);if(held)handlers.heldTyping?.(held,page,pin,at)}}); if (unavailable(error)) remoteClosed ??= Promise.resolve(); handlers.failure(error); if (!unavailable(error)) void closeRemote() }
      })
      .finally(() => { outstanding.splice(outstanding.indexOf(entry), 1); if (outstanding[0] && !outstanding[0].oldestAt) outstanding[0].oldestAt = performance.now(); if (resend) resendOutstanding = false; inflight--; if (!closed) { if (failures) setTimeout(fill, Math.min(4000, 250 * 2 ** (failures - 1))); else queueMicrotask(fill) } })
  }
  // Row 1905: a flush marks the page hidden, so a visible page immediately asks again.
  const askOn = (): void => { if (applied > 0 && liveCredits?.() !== 1) { activeAt = performance.now(); fill() } }
  // Pipelined credits start once a snapshot is applied; a reset or a resend is a single credit and never waits
  // behind credits in flight (the kernel ends their wait).
  const fill = (): void => {
    // Row 1905: a hidden copy keeps to its one question; what it misses it asks for once that is answered or it is shown again.
    const quiet = inflight > 0 && liveCredits?.() === 1
    if (!closed && applied && wantReset && !resetOutstanding && !quiet) credit()
    else if (!closed && applied && wantResend && !resendOutstanding && !quiet) credit()
    // A packet received before its base (a small one overtaking a large one) still holds its credit: the kernel
    // never runs further ahead of the applied base than the window.
    while (!closed && inflight + buffered.size < (wantReset || !applied || idle() ? 1 : window())) credit()
    // A bulk packet (>= 32 KB on the kernel) can shrink window() below inflight, withholding the after_sequence ack
    // the kernel waits on before sending continuation chunks. Send one credit to deliver that ack immediately.
    if (!closed && applied > 0 && !wantReset && !wantResend && needAckThrough > sentAck && applied >= needAckThrough && inflight < cap()) credit()
  }
  const inlinePacket = subscribed.initial_packet as Mirror2WirePacket | undefined
  if (inlinePacket && inlinePacket.wire === 2 && Number.isSafeInteger(inlinePacket.sequence) && inlinePacket.sequence > 0) {
    if (!preattached && initSheets.length) answeredSheets = initSheets.join()
    if (!preattached && initFonts.length) answeredFonts = initFonts.join()
    typical += (wireBytes(inlinePacket) - typical) / 4
    buffered.set(inlinePacket.sequence, inlinePacket)
    wantReset = false
    void drain()
      .then(() => { if (!closed) fill() })
      .catch(error => {
        if (closed) return
        failures++; failGeneration++
        handlers.diagnostic?.('mirror_apply_retry', error, applied)
        wantReset = true
        failingSince ||= performance.now()
        if (fatal(error) || terminal(error) || performance.now() - failingSince > (cdpTimeout(error) ? busyFailingMs : failingMs)) {
          closed = true; releasePriority(); releaseRetention(); handlers.diagnostic?.(fatal(error) ? 'mirror_fatal' : terminal(error) ? 'mirror_binding_retired' : 'mirror_failing_streak', error, applied); inflater?.close(); renderer.close({ preserveFrame: preserveFrameOnFailure, holdTyping: (action, page, pin, at) => { const held = mirrorTransportAction(action); if (held) handlers.heldTyping?.(held, page, pin, at) } }); if (unavailable(error)) remoteClosed ??= Promise.resolve(); handlers.failure(error); if (!unavailable(error)) void closeRemote()
        } else setTimeout(fill, Math.min(4000, 250 * 2 ** (failures - 1)))
      })
  } else {
    fill()
  }
  // A page that hangs answers no flush either: hiding and showing it again and again must not leave one behind each time.
  // A hide that finds one still open is told once that is answered, if the page is still hidden then.
  let ending = false, hideUntold: { left: boolean } | null = null
  const endWaits = (mirror: { synchronize(options?: { left?: boolean }): Promise<Mirror2Packet>; rest(options?: { left?: boolean }): void }, left = false): void => {
    if (ending) return
    ending = true
    void mirror.synchronize(left ? { left: true } : undefined).catch(() => {}).finally(() => {
      ending = false
      const pending = hideUntold
      hideUntold = null
      if (pending && liveCredits?.() === 1) mirror.rest(pending)
    })
  }
  const firstWait=setTimeout(()=>{if(!closed&&!applied)handlers.diagnostic?.("mirror_first_packet_wait","no_applied_packet",0)},8000)
  return {
    renderer,
    // A fresh drain is queued after all earlier credits. Call only after native
    // input receipts; unlike resend it never reuses an old observer packet.
    async synchronize(options?: { left?: boolean }): Promise<Mirror2Packet> {
      if (closed) throw Error('mirror closed')
      const includes = renderer.rootScrollIncluded
      const leftArg = supportsLeft ? (options?.left ? { left: true } : onPhoneScreen() ? { left: false } : {}) : {}
      const asked = request({op:'mirror_next',subscription_id,generation:binding.generation,after_sequence:applied,drift_nodes:[],wait_ms:0,flush:true,...leftArg})
      askOn()
      const wire = await asked as Mirror2WirePacket
      if (!wire || wire.wire !== 2 || !Number.isSafeInteger(wire.sequence) || wire.sequence <= 0) throw Error('foreign mirror packet')
      if (wire.sequence > applied) { buffered.set(wire.sequence,wire); if (includes !== undefined) included.set(wire.sequence,includes) }
      await drain()
      const deadline = performance.now()+8000
      while (!closed && applied < wire.sequence && performance.now()<deadline) await new Promise(resolve=>setTimeout(resolve,10))
      if (closed || applied < wire.sequence || !base) throw Error('mirror handover not synchronized')
      return base
    },
    async settleInput() {
      if(closed)throw Error('mirror closed')
      await renderer.settleInput?.()
      if(closed)throw Error('mirror closed')
    },
    wake() {
      if (closed) return
      activeAt = performance.now()
      hideUntold = null
      if (outstanding.some(entry => entry.wait > waitMs)) endWaits(this)
      fill()
    },
    /** Row 1905 / 2285: the page is hidden. One flush ends the questions of its window; `left: true` tells the kernel
     * the person left the page (Home or lit lock), while omitting it keeps activeTarget watched on a dark screen (Row 1826).
     * Before the first packet it would ask for the whole page a second time; the kernel counts such a copy as never seen anyway. */
    rest(options?: { left?: boolean }) {
      if (closed || !applied) return
      const left = options?.left === true
      if (ending) { hideUntold = { left }; return }
      hideUntold = null
      endWaits(this, left)
    },
    async close(options?:{preserveFrame?:boolean}) { clearTimeout(refillTimer); refillTimer = undefined; releasePriority(); releaseRetention(); clearTimeout(firstWait); if (!closed) { closed = true; inflater?.close() } renderer.close(options); await closeRemote() },
    takeover: () => request({ op: 'display_takeover', tab_id: binding.tab_id, generation: binding.generation }),
    release: () => request({ op: 'display_release', tab_id: binding.tab_id, generation: binding.generation }),
  }
}
