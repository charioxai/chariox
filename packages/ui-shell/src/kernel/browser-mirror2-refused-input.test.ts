// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A page input the kernel refuses is answered once, to the code that sent it. Raised a second time it would be an uncaught
// error on the page, and node:test fails on one of those.
import assert from 'node:assert/strict'
import test from 'node:test'
import { JSDOM } from 'jsdom'
import { attachBrowserMirror2, BrowserMirror2Renderer } from './browser-mirror2.js'
import { aimOf, Mirror2InputStale } from './browser-mirror2-reaim.js'
import { notePageSite } from './mirror-input-page.js'

for (const [name, message, stale] of [['stale', 'kernel_browser_failed: MP-11: stale mirror input epoch', true], ['refused', 'kernel_browser_failed: MD-2: browser operation failed: Error occluded_node', false]] as const)
  test(`row 1448 a ${name} page input goes back to its sender and raises no uncaught error`, async () => {
    const uncaught: unknown[] = [], refusals: unknown[] = []
    const onUncaught = (error: unknown) => { uncaught.push(error) }
    process.on('unhandledRejection', onUncaught)
    let send: any, inputs = 0
    const renderer: any = { frame: { dataset: {} }, ready: async () => {}, apply: async () => {}, close() {} }
    const mirror = await attachBrowserMirror2({
      protocolVersion: 1051,
      request: async (request: any) => {
        const { op } = request.KernelBrowser.command
        if (op === 'mirror_next') return new Promise<never>(() => {})
        if (op === 'mirror_input') { inputs++; throw Error(message) }
        return { KernelBrowser: { result: op === 'mirror_subscribe' ? { subscription_id: 's' } : { closed: true } } }
      },
    } as any, {} as HTMLElement, { tab_id: 't', generation: 1, device_scale_factor: 1 } as any,
    { failure() {}, inputFailure: error => { refusals.push(error) } }, { renderer: (_container, sender) => { send = sender; return renderer } })
    try {
      await assert.rejects(send({ kind: 'click', node_id: 'n2', x: 1, y: 1 }, { sequence: 1, document_id: 'd' }, undefined, false), (error: Error) => stale ? error instanceof Mirror2InputStale : error.message === message)
      await new Promise(resolve => setTimeout(resolve, 20))
      assert.equal(inputs, 1)
      assert.equal(refusals.length, stale ? 0 : 1)
      assert.deepEqual(uncaught, [])
    } finally { await mirror.close(); process.off('unhandledRejection', onUncaught) }
  })

test('Row 1840: stale click retry delivers unique match (including visited href change) on same-URL reload and drops repeated links (including 2->1) and different path', async () => {
  const runCase = async ({
    fromDoc,
    fromUrl,
    fromHtml,
    toDoc,
    toUrl,
    toHtml,
  }: {
    fromDoc: string
    fromUrl: string
    fromHtml: string
    toDoc: string
    toUrl: string
    toHtml: string
  }) => {
    notePageSite(fromDoc, fromUrl)
    notePageSite(toDoc, toUrl)
    const fromDom = new JSDOM(`<!doctype html><body>${fromHtml}</body>`)
    const toDom = new JSDOM(`<!doctype html><body>${toHtml}</body>`)
    const fromLink = fromDom.window.document.querySelector('a')!
    const toLinks = [...toDom.window.document.querySelectorAll('a')]
    const box = { left: 10, top: 10, x: 10, y: 10, width: 80, height: 24, right: 90, bottom: 34, toJSON() {} }
    fromLink.getBoundingClientRect = () => box
    toLinks.forEach(a => { a.getBoundingClientRect = () => box })
    toDom.window.document.elementFromPoint = () => toLinks[0] ?? null

    const iframe = {
      style: {},
      dataset: {},
      setAttribute: () => {},
      removeAttribute: () => {},
      remove: () => {},
      addEventListener: () => {},
      removeEventListener: () => {},
      contentWindow: toDom.window,
      contentDocument: toDom.window.document,
    }
    const container = {
      ownerDocument: {
        createElement: () => iframe,
        addEventListener: () => {},
        removeEventListener: () => {},
        defaultView: { addEventListener: () => {}, removeEventListener: () => {} },
      },
      children: [],
      append: () => {},
      toggleAttribute: () => {},
      contains: () => true,
      dispatchEvent: () => true,
    }
    const sent: Array<{ action: any; epoch: any }> = []
    let calls = 0
    const renderer = new BrowserMirror2Renderer(container as unknown as HTMLElement, async (action, epoch) => {
      calls++
      if (calls === 1) throw new Mirror2InputStale('stale')
      sent.push({ action, epoch })
    })
    const dropped: string[] = []
    renderer.onInputDropped = why => { dropped.push(why) }
    const internal = renderer as unknown as {
      doc: Document
      sequence: number
      documentId: string
      ids: WeakMap<Node, string>
      appliedWaiters: Set<() => void>
      deliver(next: unknown, written: () => void): Promise<unknown>
    }
    internal.doc = toDom.window.document
    internal.sequence = 1
    internal.documentId = fromDoc
    toLinks.forEach((a, i) => internal.ids.set(a, `n-new-${i}`))
    const aim = aimOf(fromLink, [20, 20], fromDom.window.document)

    const delivery = internal.deliver({
      resetSerial: 1,
      action: { kind: 'click', node_id: 'n-old-0', x: 10, y: 10 },
      epoch: { sequence: 1, document_id: fromDoc },
      aim,
    }, () => {})
    await new Promise(resolve => setTimeout(resolve, 10))
    internal.sequence = 2
    internal.documentId = toDoc
    for (const wake of [...internal.appliedWaiters]) wake()

    let failed = false
    try { await delivery } catch { failed = true }
    renderer.close()
    fromDom.window.close()
    toDom.window.close()
    return { sent, dropped, failed }
  }

  // 1. Same-URL reload with a unique matching mirror link: delivered on the new document.
  const delivered = await runCase({
    fromDoc: 'r1840-a1', fromUrl: 'https://a.example/one', fromHtml: '<a id="go" href="#">go on</a>',
    toDoc: 'r1840-a2', toUrl: 'https://a.example/one', toHtml: '<a id="go" href="#">go on</a>',
  })
  assert.equal(delivered.failed, false)
  assert.equal(delivered.sent.length, 1)
  assert.equal(delivered.sent[0]!.epoch.document_id, 'r1840-a2')
  assert.equal(delivered.sent[0]!.action.node_id, 'n-new-0')

  // 2. Same-URL reload where the mirror link's visited state changed ("#" -> ""): still delivered.
  const visited = await runCase({
    fromDoc: 'r1840-v1', fromUrl: 'https://a.example/feed', fromHtml: '<a href="#">Read story</a>',
    toDoc: 'r1840-v2', toUrl: 'https://a.example/feed', toHtml: '<a href="">Read story</a>',
  })
  assert.equal(visited.failed, false)
  assert.equal(visited.sent.length, 1)
  assert.equal(visited.sent[0]!.epoch.document_id, 'r1840-v2')

  // 3. Same-URL reload with two rows shrinking to one row: not unique in source doc -> dropped as ambiguous.
  const twoToOne = await runCase({
    fromDoc: 'r1840-s1', fromUrl: 'https://a.example/feed', fromHtml: '<a href="#">hide</a><a href="#">hide</a>',
    toDoc: 'r1840-s2', toUrl: 'https://a.example/feed', toHtml: '<a href="#">hide</a>',
  })
  assert.equal(twoToOne.failed, true)
  assert.equal(twoToOne.sent.length, 0)
  assert.ok(twoToOne.dropped.some(d => d.startsWith('ambiguous')))

  // 4. Same-URL reload with repeated identical links: dropped as ambiguous, never delivered.
  const repeated = await runCase({
    fromDoc: 'r1840-r1', fromUrl: 'https://a.example/feed', fromHtml: '<a href="#">hide</a><a href="#">hide</a>',
    toDoc: 'r1840-r2', toUrl: 'https://a.example/feed', toHtml: '<a href="#">hide</a><a href="#">hide</a>',
  })
  assert.equal(repeated.failed, true)
  assert.equal(repeated.sent.length, 0)
  assert.ok(repeated.dropped.some(d => d.startsWith('ambiguous')))

  // 5. Same-site different path (/one -> /two): still dropped as cross-document.
  const otherPath = await runCase({
    fromDoc: 'r1840-p1', fromUrl: 'https://a.example/one', fromHtml: '<a id="go" href="#">go on</a>',
    toDoc: 'r1840-p2', toUrl: 'https://a.example/two', toHtml: '<a id="go" href="#">go on</a>',
  })
  assert.equal(otherPath.failed, true)
  assert.equal(otherPath.sent.length, 0)
  assert.deepEqual(otherPath.dropped, ['document'])
})

function makeFocusHoldHarness() {
  const dom = new JSDOM('<!doctype html><body><input id="email" /><input id="pw" /></body>')
  const doc = dom.window.document
  doc.elementFromPoint = () => null
  const email = doc.querySelector<HTMLInputElement>('#email')!
  const pw = doc.querySelector<HTMLInputElement>('#pw')!
  const iframe = {
    style: {},
    dataset: {},
    setAttribute: () => {},
    removeAttribute: () => {},
    remove: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    contentWindow: dom.window,
    contentDocument: doc,
    ownerDocument: { activeElement: null as unknown, querySelector: () => null },
  }
  iframe.ownerDocument.activeElement = iframe
  const container = {
    ownerDocument: {
      createElement: () => iframe,
      addEventListener: () => {},
      removeEventListener: () => {},
      defaultView: { addEventListener: () => {}, removeEventListener: () => {} },
    },
    children: [],
    append: () => {},
    toggleAttribute: () => {},
    contains: () => true,
    dispatchEvent: () => true,
  }
  const renderer = new BrowserMirror2Renderer(container as unknown as HTMLElement, async () => ({ ok: true }))
  const internal = renderer as unknown as {
    doc: Document
    sequence: number
    documentId: string
    kernelFocus: string | null
    focusHold: { id: string; previous: string | null; until: number } | null
    dom: Map<string, Node>
    ids: WeakMap<Node, string>
    records: Map<string, { id: string; parent: string | null; kind: 'element' | 'document'; tag?: string }>
    holdFocus: (action: { kind: 'focus' | 'click' | 'selection'; node_id: string }, before: string | null, reply?: unknown) => void
    settleFocus: () => void
    apply: (packet: Record<string, unknown>) => Promise<void>
  }
  internal.doc = doc
  internal.sequence = 5
  internal.documentId = 'doc-focus-hold'
  internal.kernelFocus = 'n2'
  internal.dom.set('n1', doc)
  internal.dom.set('n2', email)
  internal.dom.set('n3', pw)
  internal.ids.set(doc, 'n1')
  internal.ids.set(email, 'n2')
  internal.ids.set(pw, 'n3')
  internal.records.set('n1', { id: 'n1', parent: null, kind: 'document' })
  internal.records.set('n2', { id: 'n2', parent: 'n1', kind: 'element', tag: 'input' })
  internal.records.set('n3', { id: 'n3', parent: 'n1', kind: 'element', tag: 'input' })
  const packet = (sequence: number, focused: string | null) => ({
    wire: 2,
    subscription_id: 'sub-1',
    tab_id: 't1',
    generation: 1,
    document_id: 'doc-focus-hold',
    sequence,
    base_sequence: sequence - 1,
    reset: false,
    ops: [],
    scroll: [0, 0],
    focused,
    selection: null,
    resources: [],
    tiles: [],
    css_width: 390,
    css_height: 684,
    device_scale_factor: 1,
  })
  return { dom, doc, email, pw, renderer, internal, packet }
}

test('viewer focus choice holds past 200 ms relay latency until the kernel answers it', async () => {
  const { dom, doc, pw, renderer, internal, packet } = makeFocusHoldHarness()
  try {
    pw.focus()
    internal.holdFocus({ kind: 'focus', node_id: 'n3' }, 'n2')
    assert.equal(internal.focusHold?.id, 'n3')

    // Simulate 800 ms relay delay with no kernel packet yet: must NOT snap focus back to #email!
    await new Promise(resolve => setTimeout(resolve, 800))
    assert.equal(doc.activeElement, pw, 'focus stays on #pw while waiting for kernel answer past 200 ms')
    assert.equal(internal.focusHold?.id, 'n3')

    // Once the kernel answers with a packet moving focus away from hold.previous, the hold clears and reconciles.
    await internal.apply(packet(6, 'n3'))
    assert.equal(internal.focusHold, null)
    assert.equal(doc.activeElement, pw)
  } finally {
    renderer.close()
    dom.window.close()
  }
})

for (const [label, packets] of [
  ['no packet arrives (quiet refusal)', 0],
  ['one packet keeps previous focus, then quiet', 1],
  ['eight packets keep previous focus, then quiet', 8],
] as const) {
  test(`focus hold reconciles back to kernel focus when ${label}`, async () => {
    const { dom, doc, email, pw, renderer, internal, packet } = makeFocusHoldHarness()
    try {
      pw.focus()
      internal.holdFocus({ kind: 'focus', node_id: 'n3' }, 'n2')
      assert.equal(internal.focusHold?.id, 'n3')
      for (let i = 1; i <= packets; i += 1) {
        await internal.apply(packet(5 + i, 'n2'))
      }
      assert.equal(doc.activeElement, pw, 'viewer keeps focus while hold window is active')
      await new Promise(resolve => setTimeout(resolve, 2200))
      assert.equal(internal.focusHold, null, 'focus hold expires after bounded window')
      assert.equal(doc.activeElement, email, 'focus reconciles back to kernel focus so typed secrets never land in #email')
    } finally {
      renderer.close()
      dom.window.close()
    }
  })
}

test('kernel mirror_focused reply reconciles a refused focus or button return immediately without waiting for timer', async () => {
  const { dom, doc, email, pw, renderer, internal } = makeFocusHoldHarness()
  try {
    pw.focus()
    internal.holdFocus({ kind: 'focus', node_id: 'n3' }, 'n2', { mirror_focused: 'n2' })
    internal.settleFocus()
    assert.equal(internal.focusHold, null, 'refused focus must not arm a 2 s hold once the kernel answered')
    assert.equal(doc.activeElement, email, 'focus reconciles back to #email immediately on kernel reply')
  } finally {
    renderer.close()
    dom.window.close()
  }
})

test('kernel mirror_focused reply confirming the new field still shields against stale in-flight packets', async () => {
  const { dom, doc, pw, renderer, internal, packet } = makeFocusHoldHarness()
  try {
    pw.focus()
    internal.holdFocus({ kind: 'focus', node_id: 'n3' }, 'n2', { mirror_focused: 'n3' })
    assert.equal(internal.focusHold?.id, 'n3', 'confirmed focus keeps bounded hold until stream catches up')
    await internal.apply(packet(6, 'n2'))
    assert.equal(doc.activeElement, pw, 'stale in-flight packet must not snap focus back to #email')
    await internal.apply(packet(7, 'n3'))
    assert.equal(internal.focusHold, null, 'confirming stream packet clears hold')
    assert.equal(doc.activeElement, pw)
  } finally {
    renderer.close()
    dom.window.close()
  }
})

test('packet changing selection on previous focus clears focusHold immediately on an idle page', async () => {
  const { dom, doc, email, pw, renderer, internal, packet } = makeFocusHoldHarness()
  try {
    ;(internal as unknown as { navigation: { present: () => void } }).navigation.present = () => {}
    const label = doc.createElement('div')
    const txt = doc.createTextNode('ALPHA BETA')
    label.appendChild(txt)
    doc.body.appendChild(label)
    internal.dom.set('n4', txt)
    internal.ids.set(txt, 'n4')
    pw.focus()
    internal.holdFocus({ kind: 'click', node_id: 'n3' }, 'n2')
    assert.equal(internal.focusHold?.id, 'n3')
    await internal.apply({
      ...packet(6, 'n2'),
      selection: { anchor_id: 'n4', anchor_offset: 6, focus_id: 'n4', focus_offset: 10 },
    })
    assert.equal(internal.focusHold, null, 'new selection on previous focus clears hold immediately')
    assert.equal(doc.activeElement, email, 'focus reconciles back to #email without waiting for 2 s timer')
  } finally {
    renderer.close()
    dom.window.close()
  }
})
