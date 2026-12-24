// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: a packet delivering multiple resources referenced by the same stylesheet must
// restyle that stylesheet once (not once per resource) and scan records once (not K times).
import test from 'node:test'
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { BrowserMirror2Renderer } from './browser-mirror2.js'
import type { Mirror2Packet, Mirror2Record, Mirror2Resource } from './browser-mirror2-types.js'

function sha256(bytes: Uint8Array): string {
  return createHash('sha256').update(bytes).digest('hex')
}

test('Row 1449: BrowserMirror2Renderer.apply() batches multi-resource restyles and record scans per packet', async () => {
  let styleText = ''
  let styleWrites = 0
  const attrsByNode = new Map<object, Map<string, string>>()
  const makeEl = (tag: string) => {
    const attrs = new Map<string, string>()
    const el: Record<string, unknown> = {
      nodeType: 1,
      localName: tag,
      isConnected: true,
      dataset: {},
      attributes: attrs,
      style: { setProperty: () => {}, removeProperty: () => {} },
      setAttribute: (k: string, v: string) => { attrs.set(k, v) },
      getAttribute: (k: string) => attrs.get(k) ?? null,
      removeAttribute: (k: string) => { attrs.delete(k) },
      hasAttribute: (k: string) => attrs.has(k),
      addEventListener: () => {},
      removeEventListener: () => {},
      append: () => {},
      prepend: () => {},
      after: () => {},
      appendChild: () => {},
      removeChild: () => {},
      remove: () => {},
      replaceWith: () => {},
      childNodes: [],
      children: [],
      matches: () => false,
      querySelector: () => null,
      querySelectorAll: () => [],
    }
    attrsByNode.set(el, attrs)
    if (tag === 'style') {
      Object.defineProperty(el, 'textContent', {
        get: () => styleText,
        set: (value: string) => { styleWrites++; styleText = value },
        configurable: true,
      })
    }
    return el
  }

  const fakeWin = {
    scrollX: 0,
    scrollY: 0,
    scrollTo: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    getSelection: () => null,
    requestAnimationFrame: (cb: FrameRequestCallback) => { cb(0); return 1 },
    cancelAnimationFrame: () => {},
  }
  const fakeDoc: Record<string, unknown> = {
    nodeType: 9,
    defaultView: fakeWin,
    documentElement: makeEl('html'),
    head: makeEl('head'),
    body: makeEl('body'),
    activeElement: null,
    adoptedStyleSheets: [],
    getAnimations: () => [],
    createElement: (tag: string) => { const el = makeEl(tag); el.ownerDocument = fakeDoc; return el },
    createTextNode: (text: string) => ({ nodeType: 3, textContent: text }),
    createDocumentFragment: () => ({ nodeType: 11, appendChild: () => {}, childNodes: [] }),
    addEventListener: () => {},
    removeEventListener: () => {},
    querySelector: () => null,
    querySelectorAll: () => [],
  }
  ;(fakeDoc.documentElement as Record<string, unknown>).ownerDocument = fakeDoc
  ;(fakeDoc.head as Record<string, unknown>).ownerDocument = fakeDoc
  ;(fakeDoc.body as Record<string, unknown>).ownerDocument = fakeDoc

  const iframe = makeEl('iframe')
  iframe.contentDocument = fakeDoc
  iframe.contentWindow = fakeWin
  iframe.ownerDocument = {
    createElement: () => iframe,
    addEventListener: () => {},
    removeEventListener: () => {},
  }
  const container = {
    ownerDocument: iframe.ownerDocument,
    append: () => {},
    children: [],
    toggleAttribute: () => {},
  }

  const renderer = new BrowserMirror2Renderer(container as unknown as HTMLElement, async () => {})
  const internal = renderer as unknown as {
    doc: unknown
    navigation: { painted: boolean }
    records: Map<string, Mirror2Record>
    dom: Map<string, unknown>
  }
  internal.doc = fakeDoc
  internal.navigation.painted = true

  const count = 12
  const css = Array.from({ length: count }, (_, i) => `.c${i}{background:url("mr:r${i + 1}")}`).join('\n')
  const resetPacket: Mirror2Packet = {
    wire: 2,
    subscription_id: 's1',
    tab_id: 't1',
    generation: 1,
    document_id: 'd1',
    sequence: 1,
    base_sequence: null,
    reset: true,
    snapshot_complete: true,
    root: 'n1',
    nodes: [
      { id: 'n1', parent: null, kind: 'document' },
      { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
      { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
      { id: 'n4', parent: 'n2', kind: 'element', tag: 'body' },
      { id: 'n5', parent: 'n3', kind: 'element', tag: 'style', css },
      { id: 'n6', parent: 'n4', kind: 'element', tag: 'img', res: 'r1' },
      { id: 'n7', parent: 'n4', kind: 'element', tag: 'img', res: 'r12' },
    ],
    ops: [],
    scroll: [0, 0],
    focused: null,
    selection: null,
    resources: [],
    tiles: [],
    css_width: 1280,
    css_height: 800,
    device_scale_factor: 1,
  }
  await renderer.apply(resetPacket)
  const img1 = internal.dom.get('n6') as object
  const img2 = internal.dom.get('n7') as object

  // Reset counters after initial reset; now deliver all 12 resources in one delta packet.
  styleWrites = 0
  let substituteCalls = 0
  const rendererInternals = renderer as unknown as { substitute: (raw: string) => string }
  const origSubstitute = rendererInternals.substitute.bind(renderer)
  rendererInternals.substitute = (raw: string) => {
    substituteCalls++
    return origSubstitute(raw)
  }
  let recordScans = 0
  const origIter = internal.records[Symbol.iterator].bind(internal.records)
  internal.records[Symbol.iterator] = function () {
    recordScans++
    return origIter()
  }

  const resources: Mirror2Resource[] = Array.from({ length: count }, (_, i) => {
    const bytes = new Uint8Array([137, 80, 78, 71, i + 1])
    return {
      key: `r${i + 1}`,
      resource_id: sha256(bytes),
      mime_type: 'image/png',
      data_base64: Buffer.from(bytes).toString('base64'),
    }
  })

  const packet: Mirror2Packet = {
    wire: 2,
    subscription_id: 's1',
    tab_id: 't1',
    generation: 1,
    document_id: 'd1',
    sequence: 2,
    base_sequence: 1,
    reset: false,
    ops: [],
    scroll: [0, 0],
    focused: null,
    selection: null,
    resources,
    tiles: [],
    css_width: 1280,
    css_height: 800,
    device_scale_factor: 1,
  }

  await renderer.apply(packet)

  assert.equal(substituteCalls, 1, `expected 1 substitute() pass for 12 resources in one packet, got ${substituteCalls}`)
  assert.equal(styleWrites, 1, `expected 1 restyle write for 12 resources in one packet, got ${styleWrites}`)
  assert.equal(recordScans, 1, `expected 1 records scan for 12 resources in one packet, got ${recordScans}`)
  assert.ok(!styleText.includes('mr:r'), 'all mr:r placeholders must be replaced')
  assert.ok((attrsByNode.get(img1)?.get('src') ?? '').startsWith('blob:'), 'img1 src must hydrate')
  assert.ok((attrsByNode.get(img2)?.get('src') ?? '').startsWith('blob:'), 'img2 src must hydrate')

  renderer.close()
})
