// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3240: shadow roots sharing identical adopted stylesheets (e.g. Lit / web-component feeds
// like Reddit) must share immutable CSSStyleSheet instances per viewer window instead of calling
// new CSSStyleSheet() + replaceSync() for every shadow host.
import test from 'node:test'
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { BrowserMirror2Renderer } from './browser-mirror2.js'
import type { Mirror2Packet, Mirror2Record } from './browser-mirror2-types.js'

function sha256(bytes: Uint8Array): string {
  return createHash('sha256').update(bytes).digest('hex')
}

test('Row 3240: BrowserMirror2Renderer shares immutable adopted CSSStyleSheet instances across shadow roots', async () => {
  let constructedSheets = 0
  let replaceSyncCalls = 0
  const sheetTexts = new WeakMap<object, string>()

  class FakeCSSStyleSheet {
    cssRules: unknown[] = []
    constructor() { constructedSheets++ }
    replaceSync(text: string): void {
      replaceSyncCalls++
      sheetTexts.set(this, text)
    }
  }

  const fakeWin = {
    CSSStyleSheet: FakeCSSStyleSheet,
    scrollX: 0,
    scrollY: 0,
    scrollTo: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    getSelection: () => null,
    requestAnimationFrame: (cb: FrameRequestCallback) => { cb(0); return 1 },
    cancelAnimationFrame: () => {},
  }

  const shadowRoots: Array<{ adoptedStyleSheets: FakeCSSStyleSheet[] }> = []

  const makeEl = (tag: string, ownerDoc: Record<string, unknown>) => {
    const attrs = new Map<string, string>()
    const el: Record<string, unknown> = {
      nodeType: 1,
      localName: tag,
      ownerDocument: ownerDoc,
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
      insertBefore: () => {},
      removeChild: () => {},
      remove: () => {},
      replaceWith: () => {},
      replaceChildren: () => {},
      firstChild: null,
      nextSibling: null,
      parentNode: null,
      childNodes: [],
      children: [],
      matches: () => false,
      closest: () => null,
      querySelector: () => null,
      querySelectorAll: () => [],
      attachShadow: () => {
        const sr = {
          nodeType: 11,
          ownerDocument: ownerDoc,
          adoptedStyleSheets: [] as FakeCSSStyleSheet[],
          addEventListener: () => {},
          replaceChildren: () => {},
        }
        el.shadowRoot = sr
        shadowRoots.push(sr)
        return sr
      },
    }
    return el
  }

  const fakeDoc: Record<string, unknown> = {
    nodeType: 9,
    defaultView: fakeWin,
    activeElement: null,
    adoptedStyleSheets: [],
    getAnimations: () => [],
    addEventListener: () => {},
    removeEventListener: () => {},
    querySelector: () => null,
    querySelectorAll: () => [],
    createTextNode: (text: string) => ({ nodeType: 3, textContent: text }),
    createDocumentFragment: () => ({ nodeType: 11, appendChild: () => {}, childNodes: [] }),
  }
  fakeDoc.createElement = (tag: string) => makeEl(tag, fakeDoc)
  fakeDoc.documentElement = makeEl('html', fakeDoc)
  fakeDoc.head = makeEl('head', fakeDoc)
  fakeDoc.body = makeEl('body', fakeDoc)

  const iframe = makeEl('iframe', fakeDoc)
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
    apply: (packet: Mirror2Packet) => Promise<void>
  }
  internal.doc = fakeDoc
  internal.navigation.painted = true

  const sharedCssA = '.post-card{display:flex;background:url("mr:r1")}'
  const sharedCssB = '.design-tokens{--space-md:16px;--radius:8px}'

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
  await internal.apply(resetPacket)

  // Append 50 shadow-host web components sharing the exact same 2 adopted stylesheets.
  const hostCount = 50
  const childIds: string[] = []
  const newNodes: Mirror2Record[] = []
  for (let i = 0; i < hostCount; i++) {
    const hostId = `n${100 + i * 2}`
    const srId = `n${101 + i * 2}`
    childIds.push(hostId)
    newNodes.push(
      { id: hostId, parent: 'n4', kind: 'element', tag: 'div' },
      { id: srId, parent: hostId, kind: 'shadow', adopted: [sharedCssA, sharedCssB] },
    )
  }

  constructedSheets = 0
  replaceSyncCalls = 0
  const appendPacket: Mirror2Packet = {
    wire: 2,
    subscription_id: 's1',
    tab_id: 't1',
    generation: 1,
    document_id: 'd1',
    sequence: 2,
    base_sequence: 1,
    reset: false,
    snapshot_complete: true,
    ops: [{ op: 'children', id: 'n4', children: childIds, nodes: newNodes }],
    scroll: [0, 0],
    focused: null,
    selection: null,
    resources: [],
    tiles: [],
    css_width: 1280,
    css_height: 800,
    device_scale_factor: 1,
  }
  await internal.apply(appendPacket)

  assert.equal(shadowRoots.length, hostCount)
  // 1 shared scrollbar sheet + 2 unique component sheets = 3 total (not 1 + 100 = 101!)
  assert.equal(constructedSheets, 3, `expected 3 CSSStyleSheet constructions (1 scrollbar + 2 shared), got ${constructedSheets}`)
  assert.equal(replaceSyncCalls, 3, `expected 3 replaceSync calls, got ${replaceSyncCalls}`)
  // Every shadow root must share the exact same CSSStyleSheet instances
  const refA = shadowRoots[0]!.adoptedStyleSheets[1]
  const refB = shadowRoots[0]!.adoptedStyleSheets[2]
  for (let i = 1; i < hostCount; i++) {
    assert.equal(shadowRoots[i]!.adoptedStyleSheets[1], refA)
    assert.equal(shadowRoots[i]!.adoptedStyleSheets[2], refB)
  }

  // Delivering resource r1 hydrates sharedCssA -> only 1 new CSSStyleSheet construction/parse, shared by all 50 shadow roots.
  constructedSheets = 0
  replaceSyncCalls = 0
  const bytes = new Uint8Array([137, 80, 78, 71])
  const resourcePacket: Mirror2Packet = {
    wire: 2,
    subscription_id: 's1',
    tab_id: 't1',
    generation: 1,
    document_id: 'd1',
    sequence: 3,
    base_sequence: 2,
    reset: false,
    snapshot_complete: true,
    ops: [],
    scroll: [0, 0],
    focused: null,
    selection: null,
    resources: [{ key: 'r1', resource_id: sha256(bytes), mime_type: 'image/png', data_base64: Buffer.from(bytes).toString('base64') }],
    tiles: [],
    css_width: 1280,
    css_height: 800,
    device_scale_factor: 1,
  }
  await internal.apply(resourcePacket)

  assert.equal(constructedSheets, 1, `expected 1 CSSStyleSheet construction on resource hydrate, got ${constructedSheets}`)
  assert.equal(replaceSyncCalls, 1, `expected 1 replaceSync on resource hydrate, got ${replaceSyncCalls}`)
  const updatedA = shadowRoots[0]!.adoptedStyleSheets[1]
  assert.notEqual(updatedA, refA)
  const updatedAText = sheetTexts.get(updatedA!) ?? ''
  assert.ok(!updatedAText.includes('mr:r1'), `expected mr:r1 substituted, got: ${updatedAText}`)
  assert.ok(updatedAText.includes('blob:') || updatedAText.includes('data:image/png;base64,'), `expected blob: or data: URL, got: ${updatedAText}`)
  for (let i = 1; i < hostCount; i++) {
    assert.equal(shadowRoots[i]!.adoptedStyleSheets[1], updatedA)
    assert.equal(shadowRoots[i]!.adoptedStyleSheets[2], refB)
  }

  // Updating one shadow root's adopted sheet must NOT mutate the shared sheet used by the other 49 shadow roots.
  const mutateOnePacket: Mirror2Packet = {
    wire: 2,
    subscription_id: 's1',
    tab_id: 't1',
    generation: 1,
    document_id: 'd1',
    sequence: 4,
    base_sequence: 3,
    reset: false,
    snapshot_complete: true,
    ops: [{ op: 'adopted', id: 'n101', sheets: ['.only-first{color:red}', sharedCssB] }],
    scroll: [0, 0],
    focused: null,
    selection: null,
    resources: [],
    tiles: [],
    css_width: 1280,
    css_height: 800,
    device_scale_factor: 1,
  }
  await internal.apply(mutateOnePacket)
  assert.equal(sheetTexts.get(shadowRoots[0]!.adoptedStyleSheets[1]!), '.only-first{color:red}')
  assert.notEqual(shadowRoots[0]!.adoptedStyleSheets[1], updatedA)
  assert.equal(sheetTexts.get(updatedA!), updatedAText)
  for (let i = 1; i < hostCount; i++) {
    assert.equal(shadowRoots[i]!.adoptedStyleSheets[1], updatedA)
    assert.equal(shadowRoots[i]!.adoptedStyleSheets[2], refB)
  }
})
