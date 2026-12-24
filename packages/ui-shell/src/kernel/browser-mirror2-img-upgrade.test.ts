// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: upgrading an already-painted <img> or SVG <image>/<use> to a pending resource key
// whose bytes have not arrived yet must keep displaying the existing resource until hydration.
import test from 'node:test'
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { BrowserMirror2Renderer } from './browser-mirror2.js'
import type { Mirror2Packet, Mirror2Resource } from './browser-mirror2-types.js'

function sha256(bytes: Uint8Array): string {
  return createHash('sha256').update(bytes).digest('hex')
}

function makeResource(key: string, tag: number): Mirror2Resource {
  const bytes = new Uint8Array([137, 80, 78, 71, tag])
  return {
    key,
    resource_id: sha256(bytes),
    mime_type: 'image/png',
    data_base64: Buffer.from(bytes).toString('base64'),
  }
}

test('Row 1449: BrowserMirror2Renderer.apply() preserves painted <img> and SVG <image> during pending upgrades', async () => {
  const attrsByNode = new Map<object, Map<string, string>>()
  const makeEl = (tag: string, ns?: string) => {
    const attrs = new Map<string, string>()
    const el: Record<string, unknown> = {
      nodeType: 1,
      localName: tag,
      namespaceURI: ns ?? 'http://www.w3.org/1999/xhtml',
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
    createElementNS: (ns: string, tag: string) => { const el = makeEl(tag, ns); el.ownerDocument = fakeDoc; return el },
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
  const container = { ownerDocument: iframe.ownerDocument, append: () => {}, children: [], toggleAttribute: () => {} }

  const renderer = new BrowserMirror2Renderer(container as unknown as HTMLElement, async () => {})
  const internal = renderer as unknown as {
    doc: unknown
    navigation: { painted: boolean }
    dom: Map<string, unknown>
  }
  internal.doc = fakeDoc
  internal.navigation.painted = true

  const basePacket: Omit<Mirror2Packet, 'sequence' | 'base_sequence' | 'reset' | 'resources' | 'ops' | 'nodes' | 'root'> = {
    wire: 2,
    subscription_id: 's1',
    tab_id: 't1',
    generation: 1,
    document_id: 'd1',
    scroll: [0, 0],
    focused: null,
    selection: null,
    tiles: [],
    css_width: 1280,
    css_height: 800,
    device_scale_factor: 2,
  }

  // 1) Initial snapshot with r1 hydrated
  await renderer.apply({
    ...basePacket,
    reset: true,
    snapshot_complete: true,
    root: 'n1',
    sequence: 1,
    base_sequence: null,
    resources: [makeResource('r1', 1)],
    nodes: [
      { id: 'n1', parent: null, kind: 'document' },
      { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
      { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
      { id: 'n4', parent: 'n2', kind: 'element', tag: 'body' },
      { id: 'n5', parent: 'n4', kind: 'element', tag: 'img', res: 'r1' },
      { id: 'n6', parent: 'n4', kind: 'element', tag: 'svg', ns: 'svg' },
      { id: 'n7', parent: 'n6', kind: 'element', tag: 'image', ns: 'svg', res: 'r1' },
    ],
    ops: [],
  })

  const img = internal.dom.get('n5') as object
  const svgImg = internal.dom.get('n7') as object
  const initialImgSrc = attrsByNode.get(img)?.get('src') ?? ''
  const initialSvgHref = attrsByNode.get(svgImg)?.get('href') ?? ''
  assert.ok(initialImgSrc.startsWith('blob:'), 'initial img src hydrated')
  assert.ok(initialSvgHref.startsWith('blob:'), 'initial svg image href hydrated')

  // 2) Upgrade to r2 + chariox-density=2 BEFORE r2 bytes arrive
  await renderer.apply({
    ...basePacket,
    reset: false,
    sequence: 2,
    base_sequence: 1,
    resources: [],
    ops: [
      { op: 'res', id: 'n5', res: 'r2' },
      { op: 'attr', id: 'n5', name: 'chariox-density', value: '2' },
      { op: 'res', id: 'n7', res: 'r2' },
    ],
  })

  assert.equal(attrsByNode.get(img)?.get('src'), initialImgSrc, 'img must retain previous painted src while r2 is in flight')
  assert.equal(attrsByNode.get(img)?.get('srcset'), undefined, 'img must not set a denser srcset on the old 1x blob')
  assert.equal(attrsByNode.get(svgImg)?.get('href'), initialSvgHref, 'svg <image> must retain previous href while r2 is in flight')

  // 3) r2 bytes arrive -> atomic swap to the denser srcset and new svg href
  await renderer.apply({
    ...basePacket,
    reset: false,
    sequence: 3,
    base_sequence: 2,
    resources: [makeResource('r2', 2)],
    ops: [],
  })

  const finalSrcset = attrsByNode.get(img)?.get('srcset') ?? ''
  const finalSvgHref = attrsByNode.get(svgImg)?.get('href') ?? ''
  // At density 2 the new bytes are the 20000w candidate of a 10000px size, and `src` stays set beside it.
  assert.match(finalSrcset, /^blob:\S+ 20000w$/)
  assert.equal(attrsByNode.get(img)?.get('src'), finalSrcset.split(' ')[0])
  assert.ok(finalSvgHref.startsWith('blob:') && finalSvgHref !== initialSvgHref, 'svg <image> updated to r2')

  // 4) Explicit removal (res: null) still clears both
  await renderer.apply({
    ...basePacket,
    reset: false,
    sequence: 4,
    base_sequence: 3,
    resources: [],
    ops: [
      { op: 'res', id: 'n5', res: null },
      { op: 'res', id: 'n7', res: null },
    ],
  })

  assert.equal(attrsByNode.get(img)?.get('src'), undefined)
  assert.equal(attrsByNode.get(img)?.get('srcset'), undefined)
  assert.equal(attrsByNode.get(svgImg)?.get('href'), undefined)

  renderer.close()
})
