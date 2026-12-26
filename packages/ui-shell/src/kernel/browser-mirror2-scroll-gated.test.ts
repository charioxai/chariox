// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { attachBrowserMirror2, BrowserMirror2Renderer, validateMirror2Packet, type Mirror2Packet } from './browser-mirror2.js'

const pause = (ms: number) => new Promise(resolve => setTimeout(resolve, ms))

function mockRendererEnv() {
  const ownerListeners = new Map<string, Set<(e: unknown) => void>>()
  const iframe: Record<string, unknown> = {
    setAttribute: () => {},
    addEventListener: () => {},
    style: {},
    dataset: {},
    inert: false,
  }
  const ownerDoc = {
    body: { tagName: 'BODY' },
    createElement: () => iframe,
    addEventListener: (type: string, fn: (e: unknown) => void) => {
      if (!ownerListeners.has(type)) ownerListeners.set(type, new Set())
      ownerListeners.get(type)!.add(fn)
    },
    removeEventListener: (type: string, fn: (e: unknown) => void) => {
      ownerListeners.get(type)?.delete(fn)
    },
    defaultView: { addEventListener: () => {}, removeEventListener: () => {} },
  }
  iframe.ownerDocument = ownerDoc
  const container = {
    ownerDocument: ownerDoc,
    append: () => {},
    children: [],
    toggleAttribute: () => {},
    contains: () => true,
  }
  const sent: unknown[] = []
  const renderer = new BrowserMirror2Renderer(container as unknown as HTMLElement, async action => { sent.push(action) })
  const internal = renderer as unknown as {
    navigation: { painted: boolean; holding: boolean; replacing: boolean; present(v: boolean): void }
    bind(doc: unknown): void
    doc: unknown
    documentId: string
    kept: Map<string, Element>
    dom: Map<string, Node>
    records: Map<string, Record<string, unknown>>
    ids: WeakMap<Node, string>
    releaseKeptNode(id: string): void
    syncSelection(doc: unknown): void
    interactive: boolean
  }
  internal.navigation.painted = true
  internal.interactive = true
  internal.documentId = 'd1'

  const docListeners = new Map<string, Array<(e: unknown) => void>>()
  let activeElement: unknown = null
  let selection: unknown = null
  const body = { nodeType: 1, localName: 'body', childNodes: [] as unknown[], getRootNode: () => doc }
  const doc = {
    nodeType: 9,
    body,
    get activeElement() { return activeElement },
    defaultView: { frameElement: iframe, innerHeight: 700, scrollX: 0, scrollY: 0 },
    addEventListener: (type: string, fn: (e: unknown) => void) => {
      if (!docListeners.has(type)) docListeners.set(type, [])
      docListeners.get(type)!.push(fn)
    },
    getSelection: () => selection,
    createRange: () => ({
      selectNodeContents: () => {},
    }),
  }
  internal.doc = doc
  internal.bind(doc)

  const makeDeferredEl = (id: string, top: number, bottom: number) => {
    const attrs = new Map<string, string>([['data-mirror-deferred', '1']])
    const props = new Map<string, string>([['height', `${bottom - top}px`], ['margin-top', '0px'], ['margin-bottom', '0px']])
    const el = {
      nodeType: 1,
      localName: 'div',
      ownerDocument: doc,
      isConnected: true,
      style: {
        get length() { return props.size },
        setProperty: (k: string, v: string) => { props.set(k, v) },
        removeProperty: (k: string) => { props.delete(k) },
      },
      getAttribute: (k: string) => attrs.get(k) ?? null,
      setAttribute: (k: string, v: string) => { attrs.set(k, v) },
      removeAttribute: (k: string) => { attrs.delete(k) },
      getBoundingClientRect: () => ({ top, bottom, left: 0, right: 390, width: 390, height: bottom - top }),
    } as unknown as Element
    internal.kept.set(id, el)
    internal.dom.set(id, el)
    internal.ids.set(el, id)
    internal.records.set(id, { id, kind: 'element', tag: 'div', deferred: [0, top, 390, bottom - top, bottom - top, 0, 0] })
    return { el, attrs, props }
  }

  return {
    renderer,
    internal,
    sent,
    doc,
    ownerListeners,
    docListeners,
    setActive: (el: unknown) => { activeElement = el },
    setSelection: (s: unknown) => { selection = s },
    makeDeferredEl,
    dispatchDocKey: (ev: Record<string, unknown>) => {
      for (const fn of docListeners.get('keydown') ?? []) fn({
        shiftKey: false, ctrlKey: false, metaKey: false, altKey: false, isComposing: false, keyCode: 0, defaultPrevented: false,
        preventDefault: () => {},
        ...ev,
      })
    },
    dispatchOwnerKey: (ev: Record<string, unknown>) => {
      for (const fn of ownerListeners.get('keydown') ?? []) fn({
        target: ownerDoc.body,
        shiftKey: false, ctrlKey: false, metaKey: false, altKey: false, isComposing: false,
        preventDefault: () => {},
        ...ev,
      })
    },
  }
}

test('v7 protocol 1102: Ctrl+F and F3 trigger onMaterialize when deferred boxes exist, both in mirror doc and outer chrome', () => {
  const env1 = mockRendererEnv()
  let calls1 = 0
  env1.renderer.onMaterialize = () => { calls1++ }
  // Without deferred boxes, Ctrl+F does not trigger materialize.
  env1.dispatchDocKey({ key: 'f', ctrlKey: true })
  assert.equal(calls1, 0, 'no materialize when nothing is deferred')
  // With deferred boxes, Ctrl+F triggers materialize once.
  env1.makeDeferredEl('n50', 2000, 2400)
  env1.dispatchDocKey({ key: 'f', ctrlKey: true })
  assert.equal(calls1, 1, 'Ctrl+F requests full mirror when deferred boxes exist')
  env1.dispatchDocKey({ key: 'F3' })
  assert.equal(calls1, 1, 'duplicate search keys coalesce to one materialize request per document')

  // Outer chrome Ctrl+F / F3 while mirror is active also triggers materialize.
  const env2 = mockRendererEnv()
  let calls2 = 0
  env2.renderer.onMaterialize = () => { calls2++ }
  env2.makeDeferredEl('n51', 2000, 2400)
  env2.dispatchOwnerKey({ key: 'f', ctrlKey: true })
  assert.equal(calls2, 1, 'outer chrome Ctrl+F materializes active mirror')
})

test('v7 protocol 1102: Ctrl+A and selectAll trigger materialize for document selection but not inside a text input', () => {
  const env = mockRendererEnv()
  let calls = 0
  env.renderer.onMaterialize = () => { calls++ }
  env.makeDeferredEl('n50', 2000, 2400)

  // Ctrl+A inside an <input> must NOT materialize the whole document.
  env.setActive({ localName: 'input', type: 'text', value: 'hello', selectionStart: 0, selectionEnd: 5, closest: () => null })
  env.dispatchDocKey({ key: 'a', ctrlKey: true })
  assert.equal(calls, 0, 'Ctrl+A inside <input> does not materialize whole page')

  // Ctrl+A on the document triggers materialize.
  env.setActive(null)
  env.dispatchDocKey({ key: 'a', ctrlKey: true })
  assert.equal(calls, 1, 'Ctrl+A on document requests full mirror')

  // Programmatic selectAll() also triggers materialize when deferred boxes exist.
  const env2 = mockRendererEnv()
  let calls2 = 0
  env2.renderer.onMaterialize = () => { calls2++ }
  env2.makeDeferredEl('n60', 2500, 2900)
  env2.renderer.selectAll()
  assert.equal(calls2, 1, 'selectAll() requests full mirror when deferred boxes exist')
})

test('v7 protocol 1102: dragging a non-collapsed selection near a deferred box triggers materialize', () => {
  const env = mockRendererEnv()
  let calls = 0
  env.renderer.onMaterialize = () => { calls++ }
  env.makeDeferredEl('n70', 1200, 1600)

  // Selection far away from the deferred box does not trigger materialize.
  env.setSelection({
    isCollapsed: false,
    rangeCount: 1,
    getRangeAt: () => ({ getBoundingClientRect: () => ({ top: 0, bottom: 20, width: 100, height: 20 }) }),
  })
  env.internal.syncSelection(env.doc)
  assert.equal(calls, 0, 'selection well inside materialized region does not materialize whole page')

  // Dragging selection near the deferred box (within 1.5 * viewportHeight = 1050 px) triggers materialize.
  env.setSelection({
    isCollapsed: false,
    rangeCount: 1,
    getRangeAt: () => ({ getBoundingClientRect: () => ({ top: 100, bottom: 500, width: 300, height: 400 }) }),
  })
  env.internal.syncSelection(env.doc)
  assert.equal(calls, 1, 'dragging selection toward deferred box triggers materialize')
})

test('v7 protocol 1102: attachBrowserMirror2 sends materialize:true on mirror_next only when protocol >= 1102', async () => {
  for (const [proto, expectMaterialize] of [[1102, true], [1100, false]] as const) {
    const commands: Array<Record<string, unknown>> = []
    let seq = 0
    const transport = {
      protocolVersion: proto,
      request: async (req: unknown) => {
        const cmd = (req as { KernelBrowser: { command: Record<string, unknown> } }).KernelBrowser.command
        commands.push(cmd)
        if (cmd.op === 'mirror_subscribe') return { KernelBrowser: { result: { subscription_id: 's1' } } }
        if (cmd.op === 'mirror_next') {
          if (seq === 0) {
            seq = 1
            return {
              KernelBrowser: {
                result: {
                  wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
                  sequence: 1, base_sequence: null, reset: true, css_width: 390, css_height: 844,
                  device_scale_factor: 2, scroll: [0, 0], focused: null, selection: null,
                  root: 'n1', nodes: [[1, 0, 1], [1, 1, 'html']], ops: [], resources: [], tiles: [],
                  snapshot_complete: false, snapshot_viewport_complete: true,
                },
              },
            }
          }
          return new Promise(() => {})
        }
        return { KernelBrowser: { result: {} } }
      },
    }
    let capturedRenderer: { onMaterialize?: () => void } | null = null
    const mirror = await attachBrowserMirror2(
      transport as never,
      {} as HTMLElement,
      { tab_id: 't1', generation: 1, device_scale_factor: 2 },
      { failure: () => {} },
      {
        credits: 1,
        waitMs: 200,
        renderer: (() => {
          const r = { frame: { dataset: {} } as unknown as HTMLIFrameElement, ready: async () => {}, close: () => {}, apply: async () => {}, onMaterialize: undefined as (() => void) | undefined }
          capturedRenderer = r
          return r
        }) as never,
      },
    )
    await pause(20)
    assert.equal(Boolean(capturedRenderer!.onMaterialize), expectMaterialize, `protocol ${proto} wires onMaterialize=${expectMaterialize}`)
    capturedRenderer!.onMaterialize?.()
    await pause(20)
    const matCmds = commands.filter(c => c.op === 'mirror_next' && c.materialize === true)
    assert.equal(matCmds.length, expectMaterialize ? 1 : 0, `protocol ${proto} sends materialize=${expectMaterialize}`)
    await mirror.close()
  }
})

test('v7 wire validation: children op accepts partial:true and rejects non-boolean partial', () => {
  const basePacket: Mirror2Packet = {
    wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd',
    sequence: 2, base_sequence: 1, reset: false, css_width: 390, css_height: 844,
    device_scale_factor: 2, scroll: [0, 0], focused: null, selection: null,
    ops: [{ op: 'children', id: 'n2', children: ['n3'], nodes: [{ id: 'n3', parent: 'n2', kind: 'element', tag: 'div' }], continued: true, partial: true }],
    resources: [], tiles: [], snapshot_complete: false, snapshot_viewport_complete: true,
  }
  const previous = new Map([['n2', { id: 'n2', parent: 'n1', kind: 'element' as const, tag: 'div' }]])
  assert.doesNotThrow(() => validateMirror2Packet(basePacket, previous))
  const badPacket = structuredClone(basePacket)
  ;(badPacket.ops![0] as Record<string, unknown>).partial = 'yes'
  assert.throws(() => validateMirror2Packet(badPacket, previous))
})

test('v7 condition 3: releasing a deferred kept box above the viewport while snapshot_complete is false enables scroll anchoring and keeps partial boxes deferred until closed', async () => {
  const env = mockRendererEnv()
  const internal = env.internal as unknown as {
    currentSettled: boolean
    kept: Map<string, Element>
    keepPlace(on: boolean): void
    apply(packet: Mirror2Packet): Promise<void>
    op(op: unknown, scrolls: unknown[]): void
    navigation: { painted: boolean; holding: boolean; replacing: boolean; present(v: boolean): void; syncBusyCursor(): void }
    doc: Record<string, unknown>
    frame: Record<string, unknown>
    applied: WeakMap<object, [number, number]>
    scrollAnchoring(doc: unknown): void
    syncAnimations(packet: unknown): void
    targets(frag: unknown): void
    syncGutters(): void
    applyDeferredScrolls(force: boolean): void
    keepPlaceWhileScrolling(): void
    navigationPaint(): void
    takeFocus(id: unknown): void
    applySelection(sel: unknown, key: string): void
    pickScrollAnchors(doc: unknown, ops: unknown): unknown[]
  }
  const { attrs } = env.makeDeferredEl('n10', -1100, -800)
  ;(internal as unknown as { sequence: number }).sequence = 1
  internal.currentSettled = true
  let pickAnchorCalls = 0
  let keepPlaceArg: boolean | null = null
  internal.pickScrollAnchors = () => { pickAnchorCalls++; return [] }
  internal.keepPlace = (on: boolean) => { keepPlaceArg = on }
  internal.op = () => {}
  internal.targets = () => {}
  internal.syncAnimations = () => {}
  internal.syncGutters = () => {}
  internal.applyDeferredScrolls = () => {}
  internal.keepPlaceWhileScrolling = () => {}
  internal.navigationPaint = () => {}
  internal.takeFocus = () => {}
  internal.applySelection = () => {}
  ;(internal.doc as Record<string, unknown>).documentElement = { offsetHeight: 5000 }
  ;(internal.frame as Record<string, unknown>).contentWindow = env.doc.defaultView
  ;(internal.doc.defaultView as Record<string, unknown>).scrollTo = () => {}

  // 1) Partial children op on kept box n10 must NOT release n10 yet and must NOT drop data-mirror-deferred.
  await internal.apply({
    wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1',
    sequence: 2, base_sequence: 1, reset: false, css_width: 390, css_height: 844, device_scale_factor: 2,
    scroll: [0, 1200], focused: null, selection: null,
    ops: [{ op: 'children', id: 'n10', children: ['n11'], nodes: [{ id: 'n11', parent: 'n10', kind: 'element', tag: 'p' }], continued: true, partial: true }],
    resources: [], tiles: [], snapshot_complete: false, snapshot_viewport_complete: true,
  })
  assert.equal(attrs.get('data-mirror-deferred'), '1', 'partial children op preserves deferred box placeholder')
  assert.equal(internal.kept.has('n10'), true, 'partial children op keeps n10 in kept map')
  assert.equal(pickAnchorCalls, 0, 'partial children op does not anchor before release')

  // 2) Final non-partial children op on kept box n10 while snapshot_complete is STILL false
  //    MUST enable at-rest scroll anchoring (releasingKept) AND release n10!
  await internal.apply({
    wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1',
    sequence: 3, base_sequence: 2, reset: false, css_width: 390, css_height: 844, device_scale_factor: 2,
    scroll: [0, 1200], focused: null, selection: null,
    ops: [{ op: 'children', id: 'n10', children: ['n11', 'n12'], nodes: [{ id: 'n12', parent: 'n10', kind: 'element', tag: 'p' }], continued: true }],
    resources: [], tiles: [], snapshot_complete: false, snapshot_viewport_complete: true,
  })
  assert.equal(attrs.has('data-mirror-deferred'), false, 'non-partial children op clears data-mirror-deferred')
  assert.equal(internal.kept.has('n10'), false, 'non-partial children op releases n10 from kept map')
  assert.ok(pickAnchorCalls >= 1 || keepPlaceArg === true, 'releasing a kept box while snapshot_complete=false activates scroll anchoring')

  // 3) P3-1: final snapshot_complete:true packet with kept boxes and empty ops:[] must still anchor at rest.
  const { attrs: attrs2 } = env.makeDeferredEl('n20', -900, -700)
  pickAnchorCalls = 0
  keepPlaceArg = null
  await internal.apply({
    wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1',
    sequence: 4, base_sequence: 3, reset: false, css_width: 390, css_height: 844, device_scale_factor: 2,
    scroll: [0, 1200], focused: null, selection: null,
    ops: [], resources: [], tiles: [], snapshot_complete: true, snapshot_viewport_complete: true,
  })
  assert.equal(attrs2.has('data-mirror-deferred'), false, 'snapshot_complete releases remaining kept boxes')
  assert.ok(pickAnchorCalls >= 1 || keepPlaceArg === true, 'snapshot_complete with empty ops still activates at-rest scroll anchoring')
})

test('v7 review P3-3: failed mirror_next { materialize: true } credit re-arms materialize on retry', async () => {
  const commands: Array<Record<string, unknown>> = []
  let seq = 0, failedOnce = false
  const transport = {
    protocolVersion: 1102,
    request: async (req: unknown) => {
      const cmd = (req as { KernelBrowser: { command: Record<string, unknown> } }).KernelBrowser.command
      commands.push(cmd)
      if (cmd.op === 'mirror_subscribe') return { KernelBrowser: { result: { subscription_id: 's1' } } }
      if (cmd.op === 'mirror_next') {
        if (seq === 0) {
          seq = 1
          return {
            KernelBrowser: {
              result: {
                wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
                sequence: 1, base_sequence: null, reset: true, css_width: 390, css_height: 844,
                device_scale_factor: 2, scroll: [0, 0], focused: null, selection: null,
                root: 'n1', nodes: [[1, 0, 1], [1, 1, 'html']], ops: [], resources: [], tiles: [],
                snapshot_complete: false, snapshot_viewport_complete: true,
              },
            },
          }
        }
        if (cmd.materialize === true && !failedOnce) {
          failedOnce = true
          throw new Error('transient socket drop')
        }
        return new Promise(() => {})
      }
      return { KernelBrowser: { result: {} } }
    },
  }
  let capturedRenderer: { onMaterialize?: () => void } | null = null
  const mirror = await attachBrowserMirror2(
    transport as never,
    {} as HTMLElement,
    { tab_id: 't1', generation: 1, device_scale_factor: 2 },
    { failure: () => {} },
    {
      credits: 1,
      waitMs: 100,
      renderer: (() => {
        const r = { frame: { dataset: {} } as unknown as HTMLIFrameElement, ready: async () => {}, close: () => {}, apply: async () => {}, onMaterialize: undefined as (() => void) | undefined }
        capturedRenderer = r
        return r
      }) as never,
    },
  )
  await pause(20)
  capturedRenderer!.onMaterialize?.()
  await pause(450)
  const matCmds = commands.filter(c => c.op === 'mirror_next' && c.materialize === true)
  assert.ok(matCmds.length >= 2, `transient failure re-sent materialize:true (got ${matCmds.length} calls)`)
  await mirror.close()
})

test('v7 live-drill regression: reset() preserves attachBrowserMirror2 onMaterialize callback across navigations', () => {
  const env = mockRendererEnv()
  let calls = 0
  env.renderer.onMaterialize = () => { calls++ }
  ;(env.renderer as unknown as { reset(packet: unknown, scrolls: unknown[]): void }).reset({
    wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd-nav',
    sequence: 2, base_sequence: null, reset: true, css_width: 390, css_height: 844,
    device_scale_factor: 2, scroll: [0, 0], focused: null, selection: null,
    root: 'n1', nodes: [{ id: 'n1', kind: 'document', children: [] }], ops: [], resources: [], tiles: [],
    snapshot_complete: false, snapshot_viewport_complete: true,
  }, [])
  assert.equal(typeof env.renderer.onMaterialize, 'function', 'reset() must preserve onMaterialize callback')
  env.makeDeferredEl('n50', 2000, 2400)
  env.dispatchOwnerKey({ key: 'f', ctrlKey: true })
  assert.equal(calls, 1, 'Ctrl+F still triggers onMaterialize after a reset packet')
  Object.assign(env.renderer.frame as unknown as Record<string, unknown>, { removeEventListener: () => {}, remove: () => {} })
  env.renderer.close()
  assert.equal(env.renderer.onMaterialize, undefined, 'close() clears onMaterialize callback')
})

test('v7 review r2 P3: reset packet clears stale wantMaterialize after navigation', async () => {
  const commands: Array<Record<string, unknown>> = []
  let seq = 0, failedOnce = false, sentReset2 = false
  const pendingResolvers: Array<(v: unknown) => void> = []
  const transport = {
    protocolVersion: 1102,
    request: async (req: unknown) => {
      const cmd = (req as { KernelBrowser: { command: Record<string, unknown> } }).KernelBrowser.command
      commands.push(cmd)
      if (cmd.op === 'mirror_subscribe') return { KernelBrowser: { result: { subscription_id: 's1' } } }
      if (cmd.op === 'mirror_next') {
        if (seq === 0) {
          seq = 1
          return {
            KernelBrowser: {
              result: {
                wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
                sequence: 1, base_sequence: null, reset: true, css_width: 390, css_height: 844,
                device_scale_factor: 2, scroll: [0, 0], focused: null, selection: null,
                root: 'n1', nodes: [[1, 0, 1], [1, 1, 'html']], ops: [], resources: [], tiles: [],
                snapshot_complete: false, snapshot_viewport_complete: true,
              },
            },
          }
        }
        if (cmd.materialize === true && !failedOnce) {
          failedOnce = true
          throw new Error('MD-2: browser operation failed: Error stale_document_reference')
        }
        if (failedOnce && !sentReset2) {
          sentReset2 = true
          return {
            KernelBrowser: {
              result: {
                wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd2',
                sequence: 2, base_sequence: null, reset: true, css_width: 390, css_height: 844,
                device_scale_factor: 2, scroll: [0, 0], focused: null, selection: null,
                root: 'n1', nodes: [[1, 0, 1], [1, 1, 'html']], ops: [], resources: [], tiles: [],
                snapshot_complete: false, snapshot_viewport_complete: true,
              },
            },
          }
        }
        return new Promise(resolve => { pendingResolvers.push(resolve) })
      }
      return { KernelBrowser: { result: {} } }
    },
  }
  let capturedRenderer: { onMaterialize?: () => void } | null = null
  const mirror = await attachBrowserMirror2(
    transport as never,
    {} as HTMLElement,
    { tab_id: 't1', generation: 1, device_scale_factor: 2 },
    { failure: () => {} },
    {
      credits: 1,
      waitMs: 100,
      renderer: (() => {
        const r = { frame: { dataset: {} } as unknown as HTMLIFrameElement, ready: async () => {}, close: () => {}, apply: async () => {}, onMaterialize: undefined as (() => void) | undefined }
        capturedRenderer = r
        return r
      }) as never,
    },
  )
  try {
    await pause(20)
    capturedRenderer!.onMaterialize?.()
    await pause(20)
    // Deliver the new document's reset packet on the waiting credit.
    pendingResolvers.shift()?.({
      KernelBrowser: {
        result: {
          wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd2',
          sequence: 2, base_sequence: null, reset: true, css_width: 390, css_height: 844,
          device_scale_factor: 2, scroll: [0, 0], focused: null, selection: null,
          root: 'n1', nodes: [[1, 0, 1], [1, 1, 'html']], ops: [], resources: [], tiles: [],
          snapshot_complete: false, snapshot_viewport_complete: true,
        },
      },
    })
    sentReset2 = true
    await pause(120)
    const afterReset = commands.filter(c => c.op === 'mirror_next' && c.after_sequence === 2)
    assert.ok(afterReset.length >= 1, 'sent mirror_next credit after reset packet for d2')
    assert.equal(afterReset.some(c => c.materialize === true), false, 'reset packet for new document must clear stale wantMaterialize')
  } finally {
    await mirror.close()
  }
})

test('DPR1 kernel scroll echo does not snap back a DPR2 viewer fractional scroll position', async () => {
  const env = mockRendererEnv()
  const internal = env.internal as unknown as {
    dom: Map<string, Node>
    ids: WeakMap<Node, string>
    sendScrollPosition(target: Node): void
    applyElementScroll(el: Element, x: number, y: number, force?: boolean): void
    deferred: Map<Node, [number, number]>
    applyDeferredScrolls(force: boolean): void
  }
  const scrollerObj = {
    nodeType: 1,
    localName: 'div',
    ownerDocument: env.doc,
    isConnected: true,
    scrollLeft: 0,
    scrollTop: 47.5,
    scrollTo(opts: { left?: number; top?: number } | number, top?: number) {
      if (typeof opts === 'number') { scrollerObj.scrollLeft = opts; scrollerObj.scrollTop = top ?? 0 }
      else { scrollerObj.scrollLeft = opts.left ?? scrollerObj.scrollLeft; scrollerObj.scrollTop = opts.top ?? scrollerObj.scrollTop }
    },
  }
  const scroller = scrollerObj as unknown as Element
  internal.dom.set('n10', scroller)
  internal.ids.set(scroller, 'n10')

  // Viewer scrolled to 47.5 at DPR=2 and sent scroll_to(0, 47.5).
  internal.sendScrollPosition(scroller)
  await pause(10)
  assert.deepEqual(env.sent.at(-1), { kind: 'scroll_to', node_id: 'n10', x: 0, y: 47.5 })

  // DPR=1 kernel quantizes to 47 and echoes [0, 47] back after cooldown: viewer must stay at 47.5.
  internal.deferred.set(scroller, [0, 47])
  internal.applyDeferredScrolls(false)
  assert.equal(scroller.scrollTop, 47.5, 'DPR1 integer echo must not snap DPR2 viewer back from 47.5 to 47')

  // A real programmatic scroll >= 1px away (e.g. scrollTop = 0) still applies.
  internal.deferred.set(scroller, [0, 0])
  internal.applyDeferredScrolls(false)
  assert.equal(scroller.scrollTop, 0, 'genuine kernel scroll >= 1px away must still apply')

  // Reset (force=true) always applies the authoritative kernel position.
  scroller.scrollTop = 47.5
  internal.sendScrollPosition(scroller)
  await pause(10)
  internal.deferred.set(scroller, [0, 47])
  internal.applyDeferredScrolls(true)
  assert.equal(scroller.scrollTop, 47, 'reset packet (force=true) must apply authoritative scroll position')
})
