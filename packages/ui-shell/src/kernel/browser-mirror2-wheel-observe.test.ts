// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { BrowserMirror2Renderer } from './browser-mirror2.js'

const pause = (ms: number) => new Promise(resolve => setTimeout(resolve, ms))

function makeObserveEnv(latency = 0) {
  const rafs: Array<(t: number) => void> = []
  const origRaf = globalThis.requestAnimationFrame
  const origCaf = globalThis.cancelAnimationFrame
  globalThis.requestAnimationFrame = ((fn: FrameRequestCallback) => {
    rafs.push(fn)
    return rafs.length
  }) as typeof requestAnimationFrame
  globalThis.cancelAnimationFrame = (() => {}) as typeof cancelAnimationFrame

  const iframe: Record<string, unknown> = {
    setAttribute: () => {},
    removeAttribute: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    remove: () => {},
    style: {},
    dataset: {},
    inert: false,
    isConnected: true,
    contentWindow: null,
    contentDocument: null,
  }
  const ownerDoc = {
    body: { tagName: 'BODY' },
    createElement: () => iframe,
    addEventListener: () => {},
    removeEventListener: () => {},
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
  const sent: Array<Record<string, unknown>> = []
  const renderer = new BrowserMirror2Renderer(container as unknown as HTMLElement, async action => {
    sent.push(action as unknown as Record<string, unknown>)
    if (latency) await pause(latency)
  })
  const internal = renderer as unknown as {
    navigation: { painted: boolean; holding: boolean; present(v: boolean): void; syncBusyCursor(): void }
    bind(doc: unknown): void
    doc: unknown
    documentId: string
    sequence: number
    pageWheel: boolean
    currentSize: [number, number]
    dom: Map<string, Node>
    records: Map<string, Record<string, unknown>>
    ids: WeakMap<Node, string>
    interactive: boolean
    apply(packet: Record<string, unknown>): Promise<void>
  }
  internal.navigation.painted = true
  internal.interactive = true
  internal.documentId = 'd1'
  internal.sequence = 1
  internal.currentSize = [800, 600]

  const docListeners = new Map<string, Array<(e: unknown) => void>>()
  let scrollY = 0
  const attrsByEl = new WeakMap<object, Map<string, string>>()

  const makeEl = (id: string, tag: string, opts: { parent?: Record<string, unknown> | null; attrs?: Record<string, string>; rect?: { left: number; top: number; width: number; height: number } } = {}) => {
    const attrs = new Map<string, string>(Object.entries(opts.attrs ?? {}))
    const el: Record<string, unknown> = {
      nodeType: 1,
      localName: tag,
      isConnected: true,
      parentElement: opts.parent ?? null,
      parentNode: opts.parent ?? null,
      assignedSlot: null,
      scrollLeft: 0,
      scrollTop: 0,
      scrollHeight: 600,
      clientHeight: 600,
      scrollWidth: 800,
      clientWidth: 800,
      getBoundingClientRect: () => opts.rect ?? { left: 0, top: 0, width: 800, height: 100 },
      getAttribute: (name: string) => attrs.get(name) ?? null,
      setAttribute: (name: string, value: string) => { attrs.set(name, value) },
      removeAttribute: (name: string) => { attrs.delete(name) },
      hasAttribute: (name: string) => attrs.has(name),
      style: { setProperty() {}, removeProperty() {}, getPropertyValue: () => '', getPropertyPriority: () => '' },
      children: [],
      childNodes: [],
      getRootNode: () => doc,
      ownerDocument: null,
      matches: () => false,
    }
    attrsByEl.set(el, attrs)
    internal.dom.set(id, el as unknown as Node)
    internal.records.set(id, { id, kind: 'element', tag, attrs: { ...(opts.attrs ?? {}) } })
    internal.ids.set(el as unknown as Node, id)
    return el
  }

  const docEl = makeEl('n1', 'html', { attrs: { 'chariox-wheel': '2' }, rect: { left: 0, top: 0, width: 800, height: 3000 } })
  Object.defineProperty(docEl, 'scrollTop', { get: () => scrollY, set: (v: number) => { scrollY = v } })
  docEl.scrollHeight = 3000
  docEl.clientHeight = 600
  docEl.scrollTo = ({ top }: { top?: number }) => { if (typeof top === 'number') scrollY = top }

  const body = makeEl('n2', 'body', { parent: docEl, rect: { left: 0, top: 0, width: 800, height: 3000 } })
  const p1 = makeEl('n3', 'p', { parent: body, rect: { left: 10, top: 20, width: 400, height: 40 } })
  const p2 = makeEl('n4', 'p', { parent: body, rect: { left: 10, top: 80, width: 400, height: 40 } })
  const editor = makeEl('n5', 'div', { parent: body, attrs: { 'chariox-wheel': '1' }, rect: { left: 10, top: 140, width: 400, height: 120 } })
  const list = makeEl('n6', 'div', { parent: body, attrs: { 'chariox-wheel': '2' }, rect: { left: 10, top: 280, width: 400, height: 120 } })

  const view = {
    frameElement: iframe,
    innerHeight: 600,
    innerWidth: 800,
    get scrollX() { return 0 },
    get scrollY() { return scrollY },
    scrollTo: (a: number | { left?: number; top?: number }, b?: number) => {
      if (typeof a === 'object' && a !== null) { if (typeof a.top === 'number') scrollY = a.top }
      else if (typeof b === 'number') scrollY = b
    },
    getComputedStyle: (el: unknown) => {
      const base: Record<string, string> = {
        overflowX: 'visible', overflowY: el === docEl ? 'auto' : 'visible',
        position: 'static', display: 'block', visibility: 'visible',
        overscrollBehavior: 'auto', overscrollBehaviorX: 'auto', overscrollBehaviorY: 'auto',
        scrollSnapType: 'none', contain: 'none', zoom: '1', overflowAnchor: 'auto',
        writingMode: 'horizontal-tb', direction: 'ltr', flexDirection: 'row', flexWrap: 'nowrap',
        scrollPaddingTop: '0px', scrollMarginTop: '0px',
      }
      return new Proxy(base, { get: (t, k) => (typeof k === 'string' && k in t ? t[k] : '') })
    },
  }
  const doc: Record<string, unknown> = {
    nodeType: 9,
    documentElement: docEl,
    scrollingElement: docEl,
    body,
    activeElement: null,
    defaultView: view,
    elementFromPoint: () => p1,
    addEventListener: (type: string, fn: (e: unknown) => void) => {
      if (!docListeners.has(type)) docListeners.set(type, [])
      docListeners.get(type)!.push(fn)
    },
    getSelection: () => null,
    querySelector: () => null,
    querySelectorAll: () => [],
    getElementById: () => null,
    createRange: () => ({ selectNodeContents() {}, getBoundingClientRect: () => ({ top: 0, left: 0, bottom: 0, right: 0, width: 0, height: 0 }) }),
    createTreeWalker: () => ({ nextNode: () => null }),
    getAnimations: () => [],
  }
  for (const el of [docEl, body, p1, p2, editor, list]) el.ownerDocument = doc
  iframe.contentWindow = view
  iframe.contentDocument = doc
  internal.doc = doc
  internal.bind(doc)

  const emit = (type: string, event: Record<string, unknown>) => {
    for (const fn of docListeners.get(type) ?? []) fn(event)
  }
  const wheelEvent = (target: Record<string, unknown>, path: Array<Record<string, unknown>>, deltaY: number, extra: Record<string, unknown> = {}) => {
    const ev: Record<string, unknown> = {
      target,
      clientX: 40,
      clientY: 40,
      deltaX: 0,
      deltaY,
      deltaMode: 0,
      ctrlKey: false,
      shiftKey: false,
      buttons: 0,
      defaultPrevented: false,
      preventDefault() { ev.defaultPrevented = true },
      composedPath: () => [...path, doc, view],
      ...extra,
    }
    return ev
  }
  const cleanup = () => {
    renderer.close()
    globalThis.requestAnimationFrame = origRaf
    globalThis.cancelAnimationFrame = origCaf
  }
  return {
    renderer, internal, sent, doc, view, docEl, body, p1, p2, editor, list, emit, wheelEvent,
    getScrollY: () => scrollY,
    setScrollY: (y: number) => { scrollY = y },
    flushRafs: (t = performance.now() + 200) => { while (rafs.length) rafs.shift()!(t) },
    cleanup,
  }
}

test('chariox-wheel="2" keeps local 60fps scroll, delivers coalesced real scroll actions, and skips scroll_to', async () => {
  const env = makeObserveEnv(15)
  try {
    // Two rapid wheel ticks over different children (p1, p2) inside demoted <html chariox-wheel="2">.
    env.emit('wheel', env.wheelEvent(env.p1, [env.p1, env.body, env.docEl], 120))
    env.emit('wheel', env.wheelEvent(env.p2, [env.p2, env.body, env.docEl], 120))
    env.emit('wheel', env.wheelEvent(env.p1, [env.p1, env.body, env.docEl], 120))
    await pause(25)
    env.flushRafs()

    assert.ok(env.getScrollY() > 0, 'demoted observe mode must scroll locally right away without waiting on kernel')
    // Simulate the browser's async native scroll echo for the exact wheel-written position.
    env.emit('scroll', { target: env.doc })
    await pause(170)
    env.flushRafs()
    env.emit('scroll', { target: env.doc })
    await pause(45)

    const scrollTos = env.sent.filter(a => a.kind === 'scroll_to')
    const wheels = env.sent.filter(a => a.kind === 'scroll')
    assert.equal(scrollTos.length, 0, 'observe-mode wheel ticks must not emit scroll_to')
    assert.ok(wheels.length >= 1 && wheels.length <= 2, `observe-mode ticks over different children should coalesce (got ${wheels.length})`)
    const totalDy = wheels.reduce((n, a) => n + Number(a.delta_y), 0)
    assert.equal(totalDy, 360, 'all wheel deltas must still reach Chrome')
  } finally {
    env.cleanup()
  }
})

test('inner chariox-wheel="1" beats outer chariox-wheel="2" and sync-forwards without local scroll', async () => {
  const env = makeObserveEnv(0)
  try {
    env.emit('wheel', env.wheelEvent(env.editor, [env.editor, env.body, env.docEl], 120))
    await pause(5)
    assert.equal(env.getScrollY(), 0, 'embedded chariox-wheel="1" must not scroll locally')
    const wheels = env.sent.filter(a => a.kind === 'scroll')
    assert.equal(wheels.length, 1)
    assert.equal(wheels[0]!.node_id, 'n5')
    assert.equal(wheels[0]!.delta_y, 120)
  } finally {
    env.cleanup()
  }
})

test('non-wheel scrollbar drag sends pure scroll_to even after observed wheeling or page_wheel promotion', async () => {
  const env = makeObserveEnv(0)
  try {
    // First wheel in observe mode.
    env.emit('wheel', env.wheelEvent(env.p1, [env.p1, env.body, env.docEl], 120))
    await pause(5)
    env.sent.length = 0

    // Now simulate a scrollbar thumb drag to y=1400 (native scroll event at a new position).
    env.setScrollY(1400)
    env.emit('scroll', { target: env.doc })
    await pause(5)

    const scrollTos = env.sent.filter(a => a.kind === 'scroll_to')
    assert.equal(scrollTos.length, 1, 'scrollbar drag must send pure scroll_to')
    assert.equal(scrollTos[0]!.node_id, null)
    assert.equal(scrollTos[0]!.y, 1400)
    assert.equal(env.sent.filter(a => a.kind === 'scroll').length, 0)
  } finally {
    env.cleanup()
  }
})

test('re-promotion (page_wheel false->true or chariox-wheel 2->1) cancels local wheel ease and snaps back to Chrome prevented scroll', async () => {
  const env = makeObserveEnv(0)
  try {
    // Part A: page_wheel false -> true snaps back from optimistic local scroll to Chrome's prevented y=600.
    env.setScrollY(600)
    env.emit('wheel', env.wheelEvent(env.p1, [env.p1, env.body, env.docEl], 120))
    await pause(35)
    env.flushRafs()
    assert.ok(env.getScrollY() > 600, 'optimistic local scroll advances ahead of y=600')

    await env.internal.apply({
      wire: 2,
      subscription_id: 's1',
      tab_id: 't1',
      generation: 1,
      document_id: 'd1',
      sequence: 2,
      base_sequence: 1,
      reset: false,
      css_width: 800,
      css_height: 600,
      device_scale_factor: 1,
      scroll: [0, 600],
      focused: null,
      focus_visible: false,
      page_wheel: true,
      media_playing: false,
      selection: null,
      fragment: null,
      snapshot_complete: true,
      font_failures: [],
      resources: [],
      tiles: [],
      ops: [{ op: 'attr', id: 'n1', name: 'chariox-wheel', value: null }],
    })
    assert.equal(env.getScrollY(), 600, 'page_wheel promotion must snap immediately back to prevented scroll y=600')
    assert.equal(env.internal.pageWheel, true)

    // Part B: subtree chariox-wheel '2' -> '1' snaps back chained outer scroll to y=0.
    env.internal.pageWheel = false
    env.setScrollY(0)
    env.emit('wheel', env.wheelEvent(env.list, [env.list, env.body, env.docEl], 120))
    await pause(35)
    env.flushRafs()
    assert.ok(env.getScrollY() > 0, 'chained local scroll moved outer document')

    await env.internal.apply({
      wire: 2,
      subscription_id: 's1',
      tab_id: 't1',
      generation: 1,
      document_id: 'd1',
      sequence: 3,
      base_sequence: 2,
      reset: false,
      css_width: 800,
      css_height: 600,
      device_scale_factor: 1,
      scroll: [0, 0],
      focused: null,
      focus_visible: false,
      page_wheel: false,
      media_playing: false,
      selection: null,
      fragment: null,
      snapshot_complete: true,
      font_failures: [],
      resources: [],
      tiles: [],
      ops: [{ op: 'attr', id: 'n6', name: 'chariox-wheel', value: '1' }],
    })
    assert.equal(env.getScrollY(), 0, 'subtree chariox-wheel 2->1 promotion must snap outer page back to prevented scroll y=0')
  } finally {
    env.cleanup()
  }
})

test('observe-mode Shift+wheel and scroll-snap turns forward via scroll with preventDefault and never emit scroll_to', async () => {
  const env = makeObserveEnv(0)
  try {
    // 1. Make root horizontally scrollable so Shift+wheel returns 'native' from Mirror2Wheel.take().
    env.docEl.scrollWidth = 2400
    const origGetStyle = env.view.getComputedStyle
    let snapY = false
    env.view.getComputedStyle = (el: unknown) => {
      const base = origGetStyle(el) as Record<string, string>
      if (el === env.docEl) {
        const merged: Record<string, string> = { ...base, overflowX: 'auto', scrollSnapType: snapY ? 'y mandatory' : 'none' }
        return new Proxy(merged, { get: (t, k) => (typeof k === 'string' && k in t ? t[k] : '') })
      }
      return base
    }

    // Start an observed vertical glide first, then send Shift+wheel (native path):
    // must preventDefault (no native scroll_to), settle without emitting scroll_to, and forward delta_x: 120.
    env.emit('wheel', env.wheelEvent(env.p1, [env.p1, env.body, env.docEl], 120))
    await pause(25)
    env.flushRafs()
    env.sent.length = 0

    const shiftEv = env.wheelEvent(env.p1, [env.p1, env.body, env.docEl], 120, { shiftKey: true })
    env.emit('wheel', shiftEv)
    await pause(10)

    assert.equal(shiftEv.defaultPrevented, true, 'observe-mode Shift+wheel must preventDefault to avoid native scroll_to echo')
    assert.equal(env.sent.filter(a => a.kind === 'scroll_to').length, 0, 'observe-mode Shift+wheel must never emit scroll_to')
    const shiftWheels = env.sent.filter(a => a.kind === 'scroll')
    assert.equal(shiftWheels.length, 1)
    assert.equal(shiftWheels[0]!.delta_x, 120)
    assert.equal(shiftWheels[0]!.delta_y, 0)

    // 2. Scroll-snap scroller (scroll-snap-type: y mandatory) returns 'native' from Mirror2Wheel.take():
    // must preventDefault and forward real scroll without emitting scroll_to.
    env.sent.length = 0
    snapY = true
    const snapEv = env.wheelEvent(env.p1, [env.p1, env.body, env.docEl], 120)
    env.emit('wheel', snapEv)
    await pause(10)

    assert.equal(snapEv.defaultPrevented, true, 'observe-mode snap-scroller wheel must preventDefault')
    assert.equal(env.sent.filter(a => a.kind === 'scroll_to').length, 0, 'observe-mode snap-scroller wheel must never emit scroll_to')
    const snapWheels = env.sent.filter(a => a.kind === 'scroll')
    assert.equal(snapWheels.length, 1)
    assert.equal(snapWheels[0]!.delta_y, 120)

    // 3. Genuine scrollbar drag afterwards still sends pure scroll_to.
    env.sent.length = 0
    env.setScrollY(1400)
    env.emit('scroll', { target: env.doc })
    await pause(10)
    const drags = env.sent.filter(a => a.kind === 'scroll_to')
    assert.equal(drags.length, 1)
    assert.equal(drags[0]!.y, 1400)
  } finally {
    env.cleanup()
  }
})

test('observe-mode coalescing does not merge different scrollers inside demoted <html chariox-wheel="2">', async () => {
  const env = makeObserveEnv(25)
  try {
    // Make list (n6) an overflow scroll container without its own chariox-wheel attr (inherits html="2").
    ;(env.list.removeAttribute as (name: string) => void)('chariox-wheel')
    let listY = 0
    Object.defineProperty(env.list, 'scrollTop', { get: () => listY, set: (v: number) => { listY = v } })
    env.list.scrollHeight = 1200
    env.list.clientHeight = 120
    env.list.scrollTo = ({ top }: { top?: number }) => { if (typeof top === 'number') listY = top }
    const origStyle = env.view.getComputedStyle
    env.view.getComputedStyle = (el: unknown) => {
      const base = origStyle(el) as Record<string, string>
      if (el === env.list) {
        const merged: Record<string, string> = { ...base, overflowY: 'auto' }
        return new Proxy(merged, { get: (t, k) => (typeof k === 'string' && k in t ? t[k] : '') })
      }
      return base
    }

    // First wheel primes the 2-in-flight pump window; then back-to-back ticks queue over #list and outer #p1.
    env.emit('wheel', env.wheelEvent(env.p1, [env.p1, env.body, env.docEl], 60))
    env.emit('wheel', env.wheelEvent(env.p2, [env.p2, env.body, env.docEl], 60))
    env.emit('wheel', env.wheelEvent(env.list, [env.list, env.body, env.docEl], 120))
    env.emit('wheel', env.wheelEvent(env.p1, [env.p1, env.body, env.docEl], 100))
    await pause(90)

    const wheels = env.sent.filter(a => a.kind === 'scroll')
    const listWheel = wheels.find(a => a.node_id === 'n6')
    assert.ok(listWheel, 'overflow list wheel must not be merged away into outer page wheel')
    assert.equal(listWheel!.delta_y, 120, 'overflow list delta must stay separate from outer page delta')
    const outerTotal = wheels.filter(a => a.node_id !== 'n6').reduce((n, a) => n + Number(a.delta_y), 0)
    assert.equal(outerTotal, 220, 'outer page deltas must preserve exact sum without absorbing #list delta')
  } finally {
    env.cleanup()
  }
})

test('in-flight observe-mode scroll prevents intermediate Chrome packets from snapping back on click handoff', async () => {
  const env = makeObserveEnv(0)
  // Replace send with a controllable gate so observe-mode scroll stays in flight past local glide end.
  let releaseScroll!: () => void
  const scrollGate = new Promise<void>(resolve => { releaseScroll = resolve })
  const gatedSent: Array<Record<string, unknown>> = []
  ;(env.internal as unknown as { send: (action: Record<string, unknown>) => Promise<void> }).send = async action => {
    gatedSent.push(action)
    if (action.kind === 'scroll') await scrollGate
  }
  try {
    env.emit('wheel', env.wheelEvent(env.p1, [env.p1, env.body, env.docEl], 240))
    await pause(25)
    env.flushRafs(performance.now() + 300)
    assert.ok(env.getScrollY() > 0, 'local glide advances scrollY')
    const scrolledTo = env.getScrollY()

    // While observe-mode scroll is still in flight, Chrome reports stale scroll [0, 0].
    await env.internal.apply({
      wire: 2,
      subscription_id: 's1',
      tab_id: 't1',
      generation: 1,
      document_id: 'd1',
      sequence: 2,
      base_sequence: 1,
      reset: false,
      css_width: 800,
      css_height: 600,
      device_scale_factor: 1,
      scroll: [0, 0],
      focused: null,
      focus_visible: false,
      page_wheel: false,
      media_playing: false,
      selection: null,
      fragment: null,
      nodes: [],
      resources: [],
      tiles: [],
      ops: [],
    })
    // Trigger handoffScrollToKernel() via a click while the observe-mode scroll is still in flight.
    ;(env.internal as unknown as { handoffScrollToKernel(): void }).handoffScrollToKernel()
    assert.equal(env.getScrollY(), scrolledTo, 'click handoff must not snap back to stale [0,0] while observe-mode scroll is in flight')

    releaseScroll()
    await pause(10)
    assert.equal(gatedSent.filter(a => a.kind === 'scroll').length, 1)
  } finally {
    releaseScroll()
    env.cleanup()
  }
})

test('observe-mode native Shift+wheel settling an active overflow list glide never emits trailing scroll_to', async () => {
  const env = makeObserveEnv(0)
  try {
    let listY = 0
    Object.defineProperty(env.list, 'scrollTop', { get: () => listY, set: (v: number) => { listY = v } })
    env.list.scrollHeight = 1200
    env.list.clientHeight = 120
    env.list.scrollWidth = 1200
    env.list.clientWidth = 400
    env.list.scrollTo = ({ top }: { top?: number }) => { if (typeof top === 'number') listY = top }
    const origStyle = env.view.getComputedStyle
    env.view.getComputedStyle = (el: unknown) => {
      const base = origStyle(el) as Record<string, string>
      if (el === env.list) {
        const merged: Record<string, string> = { ...base, overflowX: 'auto', overflowY: 'auto' }
        return new Proxy(merged, { get: (t, k) => (typeof k === 'string' && k in t ? t[k] : '') })
      }
      return base
    }

    // Start an active glide on overflow #list (not yet finished), then interrupt with Shift+wheel (taken === 'native').
    env.emit('wheel', env.wheelEvent(env.list, [env.list, env.body, env.docEl], 120))
    await pause(5)
    env.sent.length = 0

    const shiftEv = env.wheelEvent(env.list, [env.list, env.body, env.docEl], 120, { shiftKey: true })
    env.emit('wheel', shiftEv)
    // Browser fires async scroll event for #list at the settled scrollTop written by Mirror2Wheel.settle().
    env.emit('scroll', { target: env.list })
    await pause(10)

    assert.equal(shiftEv.defaultPrevented, true, 'Shift+wheel must preventDefault in observe mode')
    assert.equal(env.sent.filter(a => a.kind === 'scroll_to').length, 0, 'settling active overflow list glide on Shift+wheel must not emit trailing scroll_to')
    const wheels = env.sent.filter(a => a.kind === 'scroll')
    assert.equal(wheels.length, 1)
    assert.equal(wheels[0]!.node_id, 'n6')
    assert.equal(wheels[0]!.delta_x, 120)
  } finally {
    env.cleanup()
  }
})
