// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// independent client validation of a mirror v2 packet before any DOM,
// Blob or stylesheet is created. The kernel sanitizer is not trusted alone.
import type { Mirror2Op, Mirror2Packet, Mirror2Record } from './browser-mirror2-types.js'
export const mirror2SandboxCsp = "default-src 'none'; script-src 'none'; connect-src 'none'; img-src blob: data:; font-src blob:; style-src 'unsafe-inline'; media-src 'none'; frame-src 'self' about:; base-uri 'none'; form-action 'none'; object-src 'none'"
const id = /^n[1-9][0-9]{0,15}$/
const FORBIDDEN_HTML = new Set('script noscript template meta base link object embed applet frame frameset portal fencedframe param'.split(' '))
export const mirror2SvgTags = new Set('svg g path circle ellipse rect line polyline polygon text tspan textPath use defs symbol clipPath mask marker pattern linearGradient radialGradient stop title desc a image switch view filter feBlend feColorMatrix feComponentTransfer feComposite feConvolveMatrix feDiffuseLighting feDisplacementMap feDistantLight feDropShadow feFlood feFuncA feFuncB feFuncG feFuncR feGaussianBlur feMerge feMergeNode feMorphology feOffset fePointLight feSpecularLighting feSpotLight feTile feTurbulence style'.split(' '))
export const mirror2MathTags = new Set('math mi mo mn ms mtext mrow mfrac msqrt mroot msub msup msubsup munder mover munderover mtable mtr mtd mspace mstyle mpadded mphantom menclose semantics annotation merror'.split(' '))
const DENY_ATTR = new Set('src srcset href xlink:href action formaction srcdoc ping data codebase nonce integrity poster background lowsrc dynsrc manifest autofocus target download http-equiv is sizes imagesrcset imagesizes chariox-target chariox-undefined chariox-fullscreen'.split(' '))
const STATE_KEYS = new Set(['popover_open', 'modal', 'indeterminate', 'defined', 'custom_invalid', 'fullscreen'])
function validState(state: unknown): boolean {
  if (!state || typeof state !== 'object' || Array.isArray(state)) return false
  const record = state as Record<string, unknown>
  for (const name in record) {
    if (!Object.hasOwn(record, name)) continue
    if (!STATE_KEYS.has(name) || typeof record[name] !== 'boolean') return false
  }
  return true
}
function validStateForRecord(record: Pick<Mirror2Record, 'kind' | 'ns'>, state: unknown): boolean {
  if (!validState(state)) return false
  if (record.kind === 'element' && record.ns === undefined) return true
  if (record.kind === 'element' || record.kind === 'tile' || record.kind === 'frame') {
    for (const name in state as Record<string, unknown>) {
      if (Object.hasOwn(state as Record<string, unknown>, name) && name !== 'fullscreen') return false
    }
    return true
  }
  return false
}
const INPUT_TYPES = new Set('text search email url number tel checkbox radio range button submit reset date time datetime-local month week color hidden file image'.split(' '))
const MIME = new Set(['image/png', 'image/jpeg', 'image/gif', 'image/webp', 'image/avif', 'image/svg+xml', 'font/woff', 'font/woff2', 'font/ttf', 'font/otf'])
const fail = (why: string): never => { throw Error(`unsafe mirror ${why}`) }
const isObject = (value: unknown): boolean => !!value && typeof value === 'object' && !Array.isArray(value)
function finite(values: readonly unknown[]): boolean {
  for (let i = 0; i < values.length; i += 1) {
    const v = values[i]
    if (typeof v !== 'number' || !Number.isFinite(v) || Math.abs(v) > 1e7) return false
  }
  return true
}

const layoutSize = (value: unknown, min: number, max: number): boolean => Number.isSafeInteger(value) && (value as number) >= min && (value as number) <= max
// Single same-document fragment-ID character class shared with `apps/kernel/slice-linux-docker/docker/kernel-browser-mirror2-observer.mjs` (parity test enforced).
export const MIRROR2_FRAGMENT_BODY = '[\\p{L}\\p{N}_:.-]'
const SVG_FRAGMENT_REQ = new RegExp(`^#${MIRROR2_FRAGMENT_BODY}+$`, 'u')
const SVG_FRAGMENT_OPT = new RegExp(`^#${MIRROR2_FRAGMENT_BODY}*$`, 'u')
const ATTR_FRAGMENT_URL = new RegExp(`^\\s*url\\(\\s*(?:"(#${MIRROR2_FRAGMENT_BODY}+)"|'(#${MIRROR2_FRAGMENT_BODY}+)'|(#${MIRROR2_FRAGMENT_BODY}+))\\s*\\)\\s*$`, 'u')
const CSS_URL_ALL = /url\s*\(/gi
const CSS_URL_ALLOWED = new RegExp(`url\\("(?:mr:r[0-9]{1,9}|#${MIRROR2_FRAGMENT_BODY}*)"\\)`, 'gu')
const CSS_FORBIDDEN = /@import|expression\s*\(|javascript:|-moz-binding|(?:^|[;{\s])behavior\s*:/i
// A CSS-escaped function name (`u\72l(`) would still fetch: none may remain.
// Scan linearly from each backslash instead of using a backtracking regex so large stylesheets
// with Tailwind escapes or long identifier runs stay O(N).
function hasCssEscapedCall(css: string): boolean {
  let i = css.indexOf('\\')
  let seen: Set<number> | null = null
  while (i !== -1) {
    let j = i, retry = -1
    while (j < css.length) {
      if (seen?.has(j)) break
      const code = css.charCodeAt(j)
      if (code === 92 /* \ */) {
        if (j + 1 >= css.length) { j++; break }
        const next = css.charCodeAt(j + 1)
        if (next === 10 /* \n */) break
        if (seen) seen.add(j)
        if ((next >= 48 && next <= 57) || (next >= 65 && next <= 70) || (next >= 97 && next <= 102)) {
          j += 2
          let hex = 1
          while (hex < 6 && j < css.length) {
            const h = css.charCodeAt(j)
            if ((h >= 48 && h <= 57) || (h >= 65 && h <= 70) || (h >= 97 && h <= 102)) { j++; hex++ }
            else break
          }
          if (j < css.length && /\s/.test(css[j]!)) j++
        } else {
          if (next === 92 && retry === -1) {
            seen ??= new Set()
            seen.add(j)
            if (!seen.has(j + 1)) retry = j + 1
          }
          j += 2
        }
        continue
      }
      if ((code >= 97 && code <= 122) || (code >= 65 && code <= 90) || code === 95 || code === 45) { j++; continue }
      break
    }
    if (j > i && j < css.length && css.charCodeAt(j) === 40 /* ( */) return true
    i = retry !== -1 ? retry : css.indexOf('\\', Math.max(j, i + 1))
  }
  return false
}
// Every url() must be a kernel resource key or a same-document fragment.
export function validateMirror2Css(text: unknown): void {
  if (typeof text !== 'string' || text.length > 16 * 1024 * 1024) fail('CSS')
  const css = text as string
  const hasParen = css.indexOf('(') !== -1
  if (hasParen) {
    const all = css.match(CSS_URL_ALL)?.length ?? 0
    if (all !== 0 && all !== (css.match(CSS_URL_ALLOWED)?.length ?? 0)) fail('CSS')
  }
  if (CSS_FORBIDDEN.test(css)) fail('CSS')
  if (hasParen && css.indexOf('\\') !== -1 && hasCssEscapedCall(css)) fail('CSS')
}
// `visited`: protocol 629 subscriptions that negotiated `visited_links` also accept an empty link href (drawn :visited).
function validateAttrs(record: Mirror2Record, visited = false): void {
  const attrs = record.attrs
  if (attrs === undefined) return
  if (!isObject(attrs)) fail('attribute')
  for (const name in attrs) {
    if (!Object.hasOwn(attrs, name)) continue
    const value = attrs[name]
    const lower = name.toLowerCase()
    if (!/^[a-zA-Z_:][-a-zA-Z0-9_:.]*$/.test(name) || name.length > 256 || typeof value !== 'string' || value.length > 65536 || lower.startsWith('on') || /javascript:/i.test(value)) fail('attribute')
    if (lower === 'style') { validateMirror2Css(value); continue }
    if (lower === 'href') { if (!((value === '#' || visited && value === '') && !record.ns && (record.tag === 'a' || record.tag === 'area') || record.ns === 'svg' && SVG_FRAGMENT_OPT.test(value))) fail('link'); continue }
    // `class` is a CSS selector token list (never fetched by the browser) and commonly holds Tailwind arbitrary `url(...)` classes.
    if (DENY_ATTR.has(lower) || lower !== 'class' && /url\s*\(/i.test(value) && !ATTR_FRAGMENT_URL.test(value)) fail('attribute')
  }
  if (!record.ns && record.tag === 'input' && attrs.type !== undefined && !INPUT_TYPES.has(attrs.type.toLowerCase())) fail('form type')
  const editable = attrs.contenteditable
  if (editable !== undefined && editable !== 'true' && editable !== 'false' && editable !== 'plaintext-only') fail('editable state')
}
// Protocol 501: an external sprite file is used by <use> as a same-origin blob document, so the viewer validates
// it independently, parsed inert: SVG shapes, paint servers and styles only; href and url() only to fragments.
const SPRITE_TAGS = new Set([...mirror2SvgTags].filter(tag => !['image', 'a'].includes(tag)))
export function validMirror2Sprite(text: string, view: Window & typeof globalThis): boolean {
  if (text.length > 4 * 1024 * 1024) return false
  const doc = new view.DOMParser().parseFromString(text, 'image/svg+xml'), root = doc.documentElement, svg = 'http://www.w3.org/2000/svg'
  if (root?.namespaceURI !== svg || root.localName !== 'svg' || doc.doctype) return false
  const elements = [root, ...Array.from(root.querySelectorAll('*'))]
  if (elements.length > 20000) return false
  try {
    for (const element of elements) {
      if (element.namespaceURI !== svg || !SPRITE_TAGS.has(element.localName)) return false
      for (const node of Array.from(element.childNodes)) if (node.nodeType !== 1 && node.nodeType !== 3) return false
      if (element.localName === 'style') validateMirror2Css(element.textContent)
      for (const { name, value } of Array.from(element.attributes)) {
        const lower = name.toLowerCase()
        if (!/^[a-zA-Z_][-a-zA-Z0-9_.]*$/.test(name) && lower !== 'xmlns' && lower !== 'xmlns:xlink' || lower.startsWith('on') || /javascript:/i.test(value)) return false
        if (lower === 'href') { if (!SVG_FRAGMENT_REQ.test(value)) return false; continue }
        if (lower === 'style') { validateMirror2Css(value); continue }
        if (DENY_ATTR.has(lower) || /url\s*\(/i.test(value) && !ATTR_FRAGMENT_URL.test(value)) return false
      }
    }
    for (const node of Array.from(doc.childNodes)) if (node !== root) return false
  } catch { return false }
  return true
}
// Compact wire rows (see the kernel encoder): [idDelta, parentBack, tag | kindCode, attrs | 0, extra].
const KINDS = ['text', 'document', 'shadow', 'frame', 'mask', 'tile'] as const
export function decodeMirror2Records(rows: unknown, context: string | null): Mirror2Record[] {
  if (!Array.isArray(rows) || rows.length > 200000) fail('records')
  const out: Mirror2Record[] = []; let previous = 0
  ;(rows as unknown[]).forEach((row, i) => {
    if (!Array.isArray(row) || row.length < 3 || row.length > 5) fail('record')
    const [delta, back, head, attrs, extra] = row as [number, number, string | number, unknown, unknown]
    if (!Number.isSafeInteger(delta) || !Number.isSafeInteger(back) || back < 0 || back > i) fail('record')
    const number = previous + delta; if (!Number.isSafeInteger(number) || number < 1) fail('record'); previous = number
    const parent = back ? out[i - back]!.id : context
    if (head === 0) { if ((row as unknown[]).length !== 4 || typeof attrs !== 'string') fail('record'); out.push({ id: `n${number}`, parent, kind: 'text', text: attrs as string }); return }
    const kind = typeof head === 'string' ? 'element' : KINDS[head]
    if (!kind || kind === 'text') fail('record')
    if (attrs !== undefined && attrs !== 0 && (typeof attrs !== 'object' || attrs === null || Array.isArray(attrs))) fail('record')
    if (extra !== undefined && (typeof extra !== 'object' || extra === null || Array.isArray(extra))) fail('record')
    const record = { ...(extra as object ?? {}), id: `n${number}`, parent, kind } as Mirror2Record
    if (typeof head === 'string') record.tag = head
    if (attrs) record.attrs = attrs as Record<string, string>
    out.push(record)
  })
  return out
}
// Stylesheet digests resolve against this snapshot epoch's sheet table (the
// texts are validated wherever they are used, like inline texts).
export function resolveMirror2Sheets(packet: Mirror2Packet, known: Map<string, string>, retained?: ReadonlyMap<string, string>): Mirror2Packet {
  if (!isObject(packet)) fail('packet')
  if (packet.reset) { known.clear(); for (const [digest, text] of retained ?? []) known.set(digest, text) }
  if (packet.sheets !== undefined) {
    if (!packet.sheets || typeof packet.sheets !== 'object' || Array.isArray(packet.sheets) || Object.keys(packet.sheets).length > 4096) fail('sheets')
    for (const [digest, text] of Object.entries(packet.sheets)) { if (!/^[a-f0-9]{24}$/.test(digest) || typeof text !== 'string') fail('sheets'); known.set(digest, text) }
  }
  const text = (ref: unknown): string => { if (typeof ref !== 'string' || !known.has(ref)) fail('sheet reference'); return known.get(ref as string)! }
  const sheet = (item: string | { ref: string }): string => typeof item === 'string' ? item : item && typeof item === 'object' && Object.keys(item).length === 1 ? text(item.ref) : fail('sheet reference')
  const record = (r: Mirror2Record): Mirror2Record => {
    if (!isObject(r)) fail('node')
    if (r.adopted !== undefined && !Array.isArray(r.adopted)) fail('adopted')
    if (r.css_ref === undefined && !r.adopted?.some(item => typeof item !== 'string')) return r
    const { css_ref, ...rest } = r
    return { ...rest, ...(css_ref !== undefined ? { css: text(css_ref) } : {}), ...(r.adopted ? { adopted: r.adopted.map(sheet) } : {}) }
  }
  const { sheets: _sheets, ...out } = packet
  if (packet.nodes !== undefined) {
    if (!Array.isArray(packet.nodes)) fail('snapshot')
    out.nodes = packet.nodes.map(record)
  }
  if (packet.ops !== undefined) {
    if (!Array.isArray(packet.ops)) fail('ops')
    out.ops = packet.ops.map(op => {
      if (!isObject(op) || op.op === 'children' && !Array.isArray(op.nodes) || op.op === 'adopted' && !Array.isArray(op.sheets)) fail('op')
      return op.op === 'children' ? { ...op, nodes: op.nodes.map(record) } : op.op === 'css' && op.css_ref !== undefined ? { op: 'css', id: op.id, css: text(op.css_ref) } : op.op === 'adopted' ? { ...op, sheets: op.sheets.map(sheet) } : op
    })
  }
  return out
}
export function decodeMirror2Packet(packet: Mirror2Packet): Mirror2Packet {
  if (!isObject(packet)) fail('packet')
  const decoded = { ...packet }
  if (packet.nodes !== undefined) decoded.nodes = decodeMirror2Records(packet.nodes, null)
  if (packet.ops !== undefined) { if (!Array.isArray(packet.ops)) fail('ops'); decoded.ops = packet.ops.map(op => op?.op === 'children' ? { ...op, nodes: decodeMirror2Records(op.nodes, op.id) } : op) }
  return decoded
}
const RECORD_KEYS = new Set(['id', 'parent', 'kind', 'tag', 'ns', 'attrs', 'text', 'css', 'res', 'form', 'scroll', 'size', 'display', 'reason', 'adopted', 'state', 'fragment', 'document_mode', 'deferred'])
const RECORD_KINDS = new Set(['document', 'shadow', 'element', 'text', 'frame', 'mask', 'tile'])
export function validateMirror2Record(record: Mirror2Record, visited = false): void {
  if (!record || typeof record !== 'object') fail('node')
  for (const key in record) {
    if (Object.hasOwn(record, key) && !RECORD_KEYS.has(key)) fail('node')
  }
  if (!id.test(record.id) || record.parent !== null && !id.test(record.parent) || !RECORD_KINDS.has(record.kind)) fail('node')
  if (record.kind === 'element' || record.kind === 'frame' || record.kind === 'mask' || record.kind === 'tile') {
    const tag = record.tag ?? ''
    if (record.ns === 'svg') { if (!mirror2SvgTags.has(tag)) fail('element') }
    else if (record.ns === 'math') { if (!mirror2MathTags.has(tag)) fail('element') }
    else if (record.ns !== undefined || !/^[a-z][a-z0-9-]*$/.test(tag) || FORBIDDEN_HTML.has(tag)) fail('element')
    if (tag === 'iframe' && record.kind !== 'frame' && record.kind !== 'tile' || record.kind === 'frame' && tag !== 'iframe') fail('frame')
    if (tag === 'style' && (record.kind !== 'element' || typeof record.css !== 'string')) fail('style')
  } else if (record.tag !== undefined || record.attrs !== undefined) fail('node')
  if (record.css !== undefined) { if (record.tag !== 'style') fail('style'); validateMirror2Css(record.css) }
  validateAttrs(record, visited)
  if (record.text !== undefined && (record.kind !== 'text' || typeof record.text !== 'string' || record.text.length > 16 * 1024 * 1024)) fail('text')
  if (record.res !== undefined && !/^r[0-9]{1,9}$/.test(record.res)) fail('resource')
  if (record.scroll !== undefined && (!Array.isArray(record.scroll) || record.scroll.length !== 2 || !finite(record.scroll))) fail('scroll')
  if (record.size !== undefined && (!Array.isArray(record.size) || record.size.length !== 2 || !finite(record.size))) fail('geometry')
  if (record.form !== undefined && (!isObject(record.form) || typeof record.form.value !== 'string' || record.form.value.length > 65536 || typeof record.form.checked !== 'boolean' || !Number.isInteger(record.form.selected_index))) fail('form')
  if (record.adopted !== undefined) { if (!Array.isArray(record.adopted) || record.adopted.length > 256 || record.kind !== 'document' && record.kind !== 'shadow') fail('adopted'); record.adopted.forEach(validateMirror2Css) }
  if (record.kind === 'mask') {
    if (record.text !== undefined || record.res !== undefined || record.form !== undefined || record.css !== undefined || !record.size) fail('protected payload')
    if (record.attrs) {
      for (const name in record.attrs) {
        if (Object.hasOwn(record.attrs, name) && name !== 'class' && name !== 'id') fail('protected payload')
      }
    }
  }
  if (record.kind === 'tile' && !record.size) fail('tile')
  if (record.state !== undefined && !validStateForRecord(record, record.state)) fail('state')
  if (record.deferred !== undefined && (record.kind !== 'element' || record.ns !== undefined || !Array.isArray(record.deferred) || record.deferred.length !== 7 || !finite(record.deferred.filter((value, i) => i !== 4 || value !== null)) || record.deferred[4] !== null && record.deferred[4] < 0)) fail('deferred')
  if (record.document_mode !== undefined && (record.kind !== 'document' || record.document_mode !== 'quirks' && record.document_mode !== 'limited-quirks')) fail('document_mode')
  if (record.fragment !== undefined && (record.kind !== 'document' || !validFragment(record.fragment) || record.fragment === null)) fail('fragment')
}
// Pre-order: every parent precedes its children; leaves never parent nodes.
function validateTree(records: Mirror2Record[], known: (id: string) => Mirror2Record | undefined, root: string | null, visited = false): void {
  const seen = new Map<string, Mirror2Record>()
  for (const record of records) {
    validateMirror2Record(record, visited)
    if (seen.has(record.id)) fail('duplicate node')
    const parent = record.parent === null ? null : seen.get(record.parent) ?? (record.parent === root ? known(record.parent) : undefined)
    // An operation on a node this copy does not hold means the copy and the kernel's tree diverged, not that the packet is
    // hostile: nothing of it is applied and the next credit resynchronizes (MIRROR-ROBUST-STUCK, forbes/techcrunch consent trees).
    if (record.parent !== null && !parent) { if (record.parent === root) throw Error('mirror lost base'); fail('tree (missing or out-of-order parent)') }
    if (parent && (parent.kind === 'text' || parent.kind === 'mask' || parent.kind === 'tile')) fail('leaf')
    if (record.kind === 'shadow' && parent && parent.kind !== 'element') fail('shadow')
    if (record.kind === 'document' && parent && parent.kind !== 'frame') fail('document')
    seen.set(record.id, record)
  }
}
const validFragment = (value: unknown): boolean => value === null || typeof value === 'string' && value.length > 0 && value.length <= 2048
function validateOp(op: Mirror2Op, known: (id: string) => Mirror2Record | undefined, visited = false): void {
  if (!op || typeof op !== 'object' || !id.test(op.id)) fail('op')
  switch (op.op) {
    case 'children': if (!Array.isArray(op.children) || op.children.length > 200000 || op.children.some(c => !id.test(c)) || !Array.isArray(op.nodes) || op.continued !== undefined && op.continued !== true || op.partial !== undefined && op.partial !== true) fail('op'); validateTree(op.nodes, known, op.id, visited); break
    case 'attr': { const record = known(op.id); if (!record) break; validateAttrs({ ...record, attrs: op.value === null ? {} : { [op.name]: op.value } }, visited); if (typeof op.name !== 'string' || op.value !== null && typeof op.value !== 'string' || record.kind === 'mask') fail('op'); break }
    case 'text': if (typeof op.text !== 'string' || op.text.length > 16 * 1024 * 1024 || known(op.id) && known(op.id)!.kind !== 'text') fail('op'); break
    case 'css': validateMirror2Css(op.css); if (known(op.id) && known(op.id)!.tag !== 'style') fail('op'); break
    case 'adopted': if (!Array.isArray(op.sheets) || op.sheets.length > 256) fail('op'); op.sheets.forEach(validateMirror2Css); break
    case 'form': { // protocol 489: only the changed properties
      const form = op.form as Record<string, unknown>, selection = (v: unknown): boolean => v === null || Number.isInteger(v)
      const checks: Record<string, (v: unknown) => boolean> = { value: v => typeof v === 'string' && v.length <= 65536, checked: v => typeof v === 'boolean', selected_index: v => Number.isInteger(v), selection_start: selection, selection_end: selection }
      if (!form || typeof form !== 'object' || Array.isArray(form) || Object.entries(form).some(([name, value]) => !Object.hasOwn(checks, name) || !checks[name]!(value)) || known(op.id)?.kind === 'mask') fail('op')
      break
    }
    case 'scroll': case 'size': { const value = op.op === 'scroll' ? op.scroll : op.size; if (!Array.isArray(value) || value.length !== 2 || !finite(value)) fail('op'); break }
    case 'res': if (op.res !== null && !/^r[0-9]{1,9}$/.test(op.res)) fail('op'); break
    case 'state': { const target = known(op.id); if (!validState(op.state) || target && !validStateForRecord(target, op.state)) fail('op'); break }
    case 'fragment': if (!validFragment(op.fragment) || known(op.id) && known(op.id)!.kind !== 'document') fail('op'); break
    case 'fonts': if (Object.keys(op).some(key => !['op', 'id', 'required', 'absent'].includes(key)) || op.absent !== undefined && (!Array.isArray(op.absent) || op.absent.length > 64 || new Set(op.absent).size !== op.absent.length || op.absent.some(value => typeof value !== 'string' || !/^[^\x00-\x1f"'\\{}<>;`]{1,128}$/.test(value))) || known(op.id)?.kind !== 'document' || op.required !== null && (!Array.isArray(op.required) || op.required.length > 128 || new Set(op.required).size !== op.required.length || op.required.some(value => typeof value !== 'string' || !/^[a-f0-9]{64}$/.test(value)))) fail('fonts'); break
    case 'gutter': if (!Number.isFinite(op.width) || op.width < 0 || op.width > 256 || !Array.isArray(op.hidden) || op.hidden.length !== 2 || op.hidden.some(axis => typeof axis !== 'boolean') || known(op.id)?.kind !== 'document') fail('op'); break
    default: fail('op')
  }
}
// Protocol 629: a live-resized Tab is laid out at the person's browser area, up to the largest kernel page bound (BH: 3840 per side).
export function validateMirror2Packet(packet: Mirror2Packet, previous: ReadonlyMap<string, Mirror2Record>, visited = false): void {
  if (!isObject(packet) || packet.wire !== 2 || !Number.isSafeInteger(packet.sequence) || packet.sequence <= 0 || !layoutSize(packet.css_width, 320, 3840) || !layoutSize(packet.css_height, 200, 3840) || packet.css_width * packet.css_height > 3840 * 2400 || packet.device_scale_factor !== 1 && packet.device_scale_factor !== 2 || !Array.isArray(packet.resources) || !Array.isArray(packet.tiles) || packet.resources.length > 4096 || packet.tiles.length > 256) throw Error('mirror packet bounds')
  if (packet.focus_visible !== undefined && typeof packet.focus_visible !== 'boolean' || packet.page_wheel !== undefined && typeof packet.page_wheel !== 'boolean' || packet.media_playing !== undefined && typeof packet.media_playing !== 'boolean' || packet.snapshot_complete !== undefined && typeof packet.snapshot_complete !== 'boolean' || packet.snapshot_viewport_complete !== undefined && typeof packet.snapshot_viewport_complete !== 'boolean') fail('header')
  if (packet.font_failures !== undefined && (!Array.isArray(packet.font_failures) || packet.font_failures.length > 128 || new Set(packet.font_failures).size !== packet.font_failures.length || packet.font_failures.some(value => typeof value !== 'string' || !/^[a-f0-9]{64}$/.test(value)))) fail('header')
  if (!Array.isArray(packet.scroll) || packet.scroll.length !== 2 || !finite(packet.scroll) || packet.focused !== null && !id.test(packet.focused) || packet.fragment !== undefined && packet.fragment !== null && (typeof packet.fragment !== 'string' || packet.fragment.length > 2048)) fail('header')
  if (packet.scroll_ack !== undefined && (!Number.isSafeInteger(packet.scroll_ack) || packet.scroll_ack < 0)) fail('header')
  if (packet.document_mode !== undefined && (!packet.reset || packet.document_mode !== 'limited-quirks' && packet.document_mode !== 'quirks')) fail('header')
  if (packet.url !== undefined && (typeof packet.url !== 'string' || !packet.url || packet.url.length > 8192)) fail('header')
  if (packet.fallback !== undefined) { if (typeof packet.fallback !== 'string' || !/^[a-z_]{1,64}$/.test(packet.fallback)) fail('fallback'); return }
  const fresh = new Map<string, Mirror2Record>()
  const known = (key: string): Mirror2Record | undefined => fresh.get(key) ?? (packet.reset ? undefined : previous.get(key))
  if (packet.reset) {
    if (!Array.isArray(packet.nodes) || !packet.nodes.length || packet.nodes.length > 200000 || !isObject(packet.nodes[0]) || packet.nodes[0]!.kind !== 'document' || packet.nodes[0]!.parent !== null || packet.root !== packet.nodes[0]!.id) fail('snapshot')
    validateTree(packet.nodes!, () => undefined, null, visited)
    for (const record of packet.nodes!) fresh.set(record.id, record)
  }
  if (packet.ops !== undefined && !Array.isArray(packet.ops)) fail('ops')
  for (const op of packet.ops ?? []) { validateOp(op, known, visited); if (op.op === 'children') for (const record of op.nodes) fresh.set(record.id, record) }
  // A slice: offset/total in base64 characters (4-aligned), the whole within the resource bound.
  const slice = (r: typeof packet.resources[number]): boolean => r.offset === undefined && r.total === undefined || Number.isSafeInteger(r.offset) && Number.isSafeInteger(r.total) && r.offset! >= 0 && r.offset! % 4 === 0 && r.data_base64.length > 0 && r.offset! + r.data_base64.length <= r.total! && r.total! <= 6 * 1024 * 1024
  // A retained font carries its digest alone.
  const retained = (r: typeof packet.resources[number]): boolean => r.retained === undefined || r.retained === true && r.data_base64 === '' && r.offset === undefined && r.total === undefined && r.mime_type.startsWith('font/')
  for (const resource of packet.resources) if (!isObject(resource) || !/^r[0-9]{1,9}$/.test(resource.key) || !/^[a-f0-9]{64}$/.test(resource.resource_id) || !MIME.has(resource.mime_type) || typeof resource.data_base64 !== 'string' || !retained(resource) || resource.data_base64.length > 6 * 1024 * 1024 || !slice(resource)) throw Error('executable/oversized mirror resource')
  for (const tile of packet.tiles) if (!isObject(tile) || !id.test(tile.node_id) || !finite([tile.x, tile.y, tile.width, tile.height]) || tile.width <= 0 || tile.height <= 0 || typeof tile.data_base64 !== 'string' || tile.data_base64.length > 8 * 1024 * 1024 || known(tile.node_id) && known(tile.node_id)!.kind !== 'tile') throw Error('invalid mirror tile')
  if (packet.selection !== undefined && packet.selection !== null) { const s = packet.selection; if (!isObject(s) || !id.test(s.anchor_id) || !id.test(s.focus_id) || !Number.isInteger(s.anchor_offset) || !Number.isInteger(s.focus_offset) || s.anchor_offset < 0 || s.focus_offset < 0) fail('selection') }
}
