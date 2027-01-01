// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { BrowserMirror2Renderer, attachBrowserMirror2 } from './browser-mirror2.js'
import { validateMirror2Packet } from './browser-mirror2-security.js'
import type { Mirror2Packet } from './browser-mirror2-types.js'

const pause = (ms: number) => new Promise(resolve => setTimeout(resolve, ms))

interface WheelTestEnv {
  renderer: BrowserMirror2Renderer
  sent: Array<{ action: Record<string, unknown>; epoch: { sequence: number; document_id: string }; written?: () => void; resolve: () => void; reject: (err: Error) => void }>
  doc: Record<string, unknown>
  view: { scrollX: number; scrollY: number; scrollTo: (xOrOpts: number | { left?: number; top?: number }, y?: number) => void }
  docEl: Record<string, unknown>
  carouselEl: Record<string, unknown>
  plainEl: Record<string, unknown>
  dispatchWheel: (target: unknown, init: Partial<{ deltaX: number; deltaY: number; deltaMode: number; shiftKey: boolean; ctrlKey: boolean; clientX: number; clientY: number }>) => { prevented: boolean }
  stepRaf: (ms?: number) => number
  pendingRafs: () => number
  applyPacket: (packet: Partial<Mirror2Packet>, includedScroll?: number) => Promise<void>
  now: () => number
  advanceTime: (ms: number) => void
  setAutoResolve: (delayMs: number | null) => void
}

function makeWheelHandoffEnv(): WheelTestEnv {
  let clock = 1000
  const origPerfNow = performance.now.bind(performance)
  const rafQueue = new Map<number, FrameRequestCallback>()
  let nextRaf = 1
  const reqRaf = (fn: FrameRequestCallback): number => {
    const id = nextRaf++
    rafQueue.set(id, fn)
    return id
  }
  const cancelRaf = (id: number): void => { rafQueue.delete(id) }

  let scrollX = 0
  let scrollY = 0
  const docListeners = new Map<string, Array<(e: unknown) => void>>()
  let hitAtPoint: unknown = null

  const iframe: Record<string, unknown> = {
    setAttribute: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    remove: () => {},
    style: {},
    dataset: {},
    inert: false,
    isConnected: true,
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 800, height: 600 }),
  }
  const ownerView = {
    addEventListener: () => {},
    removeEventListener: () => {},
    requestAnimationFrame: reqRaf,
    cancelAnimationFrame: cancelRaf,
  }
  const ownerDoc = {
    body: { tagName: 'BODY' },
    createElement: () => iframe,
    addEventListener: () => {},
    removeEventListener: () => {},
    defaultView: ownerView,
  }
  iframe.ownerDocument = ownerDoc
  const container = {
    ownerDocument: ownerDoc,
    append: () => {},
    children: [],
    toggleAttribute: () => {},
    contains: () => true,
  }

  let autoResolveDelay: number | null = 0
  const sent: WheelTestEnv['sent'] = []
  const renderer = new BrowserMirror2Renderer(container as unknown as HTMLElement, (action, epoch, written) => {
    return new Promise<void>((resolve, reject) => {
      const entry = { action: action as unknown as Record<string, unknown>, epoch, written, resolve, reject }
      sent.push(entry)
      if (autoResolveDelay !== null) {
        if (autoResolveDelay === 0) {
          queueMicrotask(() => { written?.(); resolve() })
        } else {
          queueMicrotask(() => { written?.() })
          setTimeout(() => resolve(), autoResolveDelay)
        }
      }
    })
  })

  const docEl: Record<string, unknown> = {
    nodeType: 1,
    localName: 'html',
    isConnected: true,
    parentElement: null,
    assignedSlot: null,
    scrollLeft: 0,
    get scrollTop() { return scrollY },
    set scrollTop(v: number) { scrollY = Math.max(0, Math.min(2400, v)) },
    scrollHeight: 3000,
    clientHeight: 600,
    scrollWidth: 800,
    clientWidth: 800,
    scrollTo: (xOrOpts: number | { left?: number; top?: number }, y?: number) => {
      if (typeof xOrOpts === 'object' && xOrOpts) {
        if (typeof xOrOpts.left === 'number') scrollX = Math.max(0, xOrOpts.left)
        if (typeof xOrOpts.top === 'number') scrollY = Math.max(0, Math.min(2400, xOrOpts.top))
      } else {
        if (typeof xOrOpts === 'number') scrollX = Math.max(0, xOrOpts)
        if (typeof y === 'number') scrollY = Math.max(0, Math.min(2400, y))
      }
    },
    getBoundingClientRect: () => ({ left: 0, top: -scrollY, width: 800, height: 3000 }),
    getAttribute: () => null,
    hasAttribute: () => false,
    getRootNode: () => doc,
    matches: () => false,
    offsetHeight: 3000,
  }
  const view = {
    frameElement: iframe,
    innerHeight: 600,
    innerWidth: 800,
    get scrollX() { return scrollX },
    get scrollY() { return scrollY },
    scrollTo: (xOrOpts: number | { left?: number; top?: number }, y?: number) => {
      if (typeof xOrOpts === 'object' && xOrOpts) {
        if (typeof xOrOpts.left === 'number') scrollX = Math.max(0, xOrOpts.left)
        if (typeof xOrOpts.top === 'number') scrollY = Math.max(0, Math.min(2400, xOrOpts.top))
      } else {
        if (typeof xOrOpts === 'number') scrollX = Math.max(0, xOrOpts)
        if (typeof y === 'number') scrollY = Math.max(0, Math.min(2400, y))
      }
    },
    getComputedStyle: () => ({ overflowY: 'auto', overflowX: 'visible', zoom: '1', writingMode: 'horizontal-tb', direction: 'ltr', scrollSnapType: 'none', overscrollBehavior: 'auto', position: 'static', display: 'block' }),
    requestAnimationFrame: reqRaf,
    cancelAnimationFrame: cancelRaf,
  }
  const doc: Record<string, unknown> = {
    nodeType: 9,
    documentElement: docEl,
    scrollingElement: docEl,
    body: docEl,
    activeElement: null,
    defaultView: view,
    elementFromPoint: () => hitAtPoint,
    addEventListener: (type: string, fn: (e: unknown) => void) => {
      if (!docListeners.has(type)) docListeners.set(type, [])
      docListeners.get(type)!.push(fn)
    },
    getSelection: () => null,
    hasFocus: () => true,
  }
  docEl.ownerDocument = doc
  iframe.contentWindow = view
  iframe.contentDocument = doc

  const internal = renderer as unknown as {
    navigation: { painted: boolean; holding: boolean; present: (v: boolean) => void; syncBusyCursor: () => void }
    bind(d: unknown): void
    doc: unknown
    documentId: string
    sequence: number
    records: Map<string, Record<string, unknown>>
    dom: Map<string, unknown>
    ids: WeakMap<object, string>
    interactive: boolean
    currentSize: [number, number]
    reset: (packet: Mirror2Packet, scrolls: unknown[]) => void
    op: (op: unknown, scrolls: unknown[]) => void
    syncAnimations: (packet: Mirror2Packet) => void
    targets: (fragment: string | null) => void
    scrollAnchoring: (d: Document) => void
    navigationPaint: () => void
    keepPlace: (keep: boolean) => void
    keepPlaceWhileScrolling: () => void
    syncGutters: () => void
    uaState: (el: Element) => void
    tile: (tile: unknown) => void
    apply: (packet: Mirror2Packet, includedScroll?: number) => Promise<void>
  }

  const makeEl = (id: string, attrs: Record<string, string> = {}, rect = { left: 0, top: 100, width: 800, height: 300 }) => {
    const el: Record<string, unknown> = {
      nodeType: 1,
      localName: 'div',
      isConnected: true,
      parentElement: docEl,
      parentNode: docEl,
      assignedSlot: null,
      scrollLeft: 0,
      scrollTop: 0,
      scrollHeight: rect.height,
      clientHeight: rect.height,
      scrollWidth: rect.width,
      clientWidth: rect.width,
      getBoundingClientRect: () => rect,
      getAttribute: (name: string) => attrs[name] ?? null,
      hasAttribute: (name: string) => Object.hasOwn(attrs, name),
      getRootNode: () => doc,
      ownerDocument: doc,
      matches: () => false,
    }
    internal.records.set(id, { id, kind: 'element', tag: 'div', attrs })
    internal.dom.set(id, el)
    internal.ids.set(el, id)
    return el
  }

  internal.records.set('n1', { id: 'n1', kind: 'document', parent: null })
  internal.dom.set('n1', doc)
  internal.ids.set(doc, 'n1')
  internal.records.set('n2', { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' })
  internal.dom.set('n2', docEl)
  internal.ids.set(docEl, 'n2')

  const plainEl = makeEl('n3', {}, { left: 0, top: 0, width: 800, height: 300 })
  const carouselEl = makeEl('n4', { 'chariox-wheel': '1' }, { left: 0, top: 300, width: 800, height: 300 })

  internal.doc = doc
  internal.documentId = 'd1'
  internal.sequence = 1
  internal.interactive = true
  internal.navigation.painted = true
  internal.navigation.present = () => {}
  internal.navigation.syncBusyCursor = () => {}
  internal.navigationPaint = () => {}
  internal.syncAnimations = () => {}
  internal.targets = () => {}
  internal.scrollAnchoring = () => {}
  internal.keepPlace = () => {}
  internal.keepPlaceWhileScrolling = () => {}
  internal.syncGutters = () => {}
  internal.reset = () => {}
  internal.currentSize = [800, 600]
  internal.bind(doc)

  // Patch global rAF & performance.now for deterministic frame stepping in this helper.
  const origRaf = globalThis.requestAnimationFrame
  const origCancelRaf = globalThis.cancelAnimationFrame
  globalThis.requestAnimationFrame = reqRaf
  globalThis.cancelAnimationFrame = cancelRaf
  performance.now = () => clock
  const origClose = renderer.close.bind(renderer)
  renderer.close = (opts?: Parameters<typeof renderer.close>[0]) => {
    try {
      return origClose(opts)
    } finally {
      performance.now = origPerfNow
      globalThis.requestAnimationFrame = origRaf
      globalThis.cancelAnimationFrame = origCancelRaf
    }
  }

  let seq = 1
  const applyPacket = async (partial: Partial<Mirror2Packet>, includedScroll?: number) => {
    seq += 1
    const packet: Mirror2Packet = {
      wire: 2,
      subscription_id: 's1',
      tab_id: 't1',
      generation: 1,
      document_id: 'd1',
      sequence: partial.sequence ?? seq,
      base_sequence: partial.reset ? null : (partial.sequence ?? seq) - 1,
      reset: partial.reset ?? false,
      css_width: 800,
      css_height: 600,
      device_scale_factor: 1,
      scroll: [0, scrollY],
      focused: null,
      selection: null,
      focus_visible: false,
      page_wheel: false,
      media_playing: false,
      snapshot_complete: true,
      resources: [],
      tiles: [],
      ops: [],
      ...(partial.reset ? { root: 'n1', nodes: [{ id: 'n1', parent: null, kind: 'document' as const }] } : {}),
      ...partial,
    }
    await internal.apply(packet, includedScroll)
  }

  const dispatchWheel = (target: unknown, init: Partial<{ deltaX: number; deltaY: number; deltaMode: number; shiftKey: boolean; ctrlKey: boolean; clientX: number; clientY: number }>) => {
    hitAtPoint = target
    let prevented = false
    const ev = {
      type: 'wheel',
      target,
      deltaX: init.deltaX ?? 0,
      deltaY: init.deltaY ?? 0,
      deltaMode: init.deltaMode ?? 0,
      shiftKey: init.shiftKey ?? false,
      ctrlKey: init.ctrlKey ?? false,
      clientX: init.clientX ?? 200,
      clientY: init.clientY ?? 350,
      buttons: 0,
      isTrusted: true,
      composedPath: () => [target, docEl, doc],
      preventDefault: () => { prevented = true },
    }
    for (const fn of docListeners.get('wheel') ?? []) fn(ev)
    return { prevented }
  }

  const stepRaf = (ms = 16): number => {
    clock += ms
    const batch = [...rafQueue.entries()]
    rafQueue.clear()
    for (const [, fn] of batch) fn(clock)
    return batch.length
  }

  return {
    renderer,
    sent,
    doc,
    view,
    docEl,
    carouselEl,
    plainEl,
    dispatchWheel,
    stepRaf,
    pendingRafs: () => rafQueue.size,
    applyPacket,
    now: () => clock,
    advanceTime: (ms: number) => { clock += ms },
    setAutoResolve: (delayMs: number | null) => { autoResolveDelay = delayMs },
  }
}

test('Row 3049 (1): local-to-forwarded wheel handoff keeps newest scroll and never discards packets carrying scroll_ack', async () => {
  const env = makeWheelHandoffEnv()
  try {
    env.setAutoResolve(null)
    // Initial reset establishes kernel scroll_ack support (scroll_ack: 0) at y = 1000.
    await env.applyPacket({ reset: true, sequence: 1, scroll: [0, 1000], scroll_ack: 0 } as Partial<Mirror2Packet>, 0)
    assert.equal(env.view.scrollY, 1000)

    // Scroll locally outside chariox-wheel to start a local scroll glide.
    env.dispatchWheel(env.plainEl, { deltaY: -24 })
    env.stepRaf(16)
    await pause(5)

    // Enter chariox-wheel="1": settles local scroll (scroll_to) and forwards wheel step (scroll).
    env.dispatchWheel(env.carouselEl, { deltaY: -24 })
    await pause(5)
    // Complete dispatched writes sequentially as pump() advances through scroll_to -> scroll.
    const flushed = new Set<unknown>()
    for (let round = 0; round < 5; round++) {
      for (const s of env.sent) {
        if (!flushed.has(s)) { flushed.add(s); s.written?.() }
      }
      await pause(5)
    }
    const scrollTos = env.sent.filter(s => s.action.kind === 'scroll_to')
    assert.ok(scrollTos.length >= 1, 'handoff must send scroll_to for settled local position')
    const totalRootScrollTos = env.sent.filter(s => s.action.kind === 'scroll_to' && s.action.node_id === null).length
    assert.ok(env.sent.some(s => s.action.kind === 'scroll' && s.action.delta_y === -24), 'handoff must forward wheel step behind scroll_to')

    const settledY = env.view.scrollY
    assert.ok(settledY < 1000, `expected settled local scroll < 1000, got ${settledY}`)

    // 1. A STALE packet sampled BEFORE the settle scroll_to (scroll_ack < totalRootScrollTos)
    // MUST STILL be rejected so the page never snaps back to 1000.
    await env.applyPacket({ sequence: 2, scroll: [0, 1000], scroll_ack: totalRootScrollTos - 1 } as Partial<Mirror2Packet>, 0)
    assert.equal(env.view.scrollY, settledY, 'stale pre-scroll_to packet must not snap viewport back')

    // 2. A FRESH packet from an ALREADY-PARKED credit (includedScroll = 0 < rootScrollExpected!)
    // whose kernel scroll_ack === totalRootScrollTos MUST be applied immediately — never discarded!
    const expectedAfterWheel = settledY - 24
    await env.applyPacket({ sequence: 3, scroll: [0, expectedAfterWheel], scroll_ack: totalRootScrollTos } as Partial<Mirror2Packet>, 0)
    // Allow any smooth kernel ease to finish.
    for (let i = 0; i < 12; i++) env.stepRaf(16)
    assert.equal(env.view.scrollY, expectedAfterWheel, 'packet carrying scroll_ack must be applied immediately without dropping parked credits')
  } finally {
    env.renderer.close()
  }
})

test('Row 3049 (1+5): +40ms RTT local-to-forwarded handoff never blocks settle scroll_to + scroll behind periodic scroll_to', async () => {
  const env = makeWheelHandoffEnv()
  try {
    env.setAutoResolve(null)
    await env.applyPacket({ reset: true, sequence: 1, scroll: [0, 1200], scroll_ack: 0 } as Partial<Mirror2Packet>, 0)

    // Local wheel generates periodic scroll_to #1 and #2 (simulated 40ms WAN: still unanswered).
    env.dispatchWheel(env.plainEl, { deltaY: -24 })
    await pause(5)
    assert.equal(env.sent.length, 1, 'first periodic scroll_to sent immediately')
    env.sent[0]!.written?.()
    env.stepRaf(16)
    env.dispatchWheel(env.plainEl, { deltaY: -24 })
    await pause(5)
    // Periodic local scroll_to must cap at 1 in flight so the second slot stays ready for handoff.
    assert.equal(env.sent.length, 1, 'periodic local scroll_to must not fill both input slots on a 40ms link')

    // Now pointer hits chariox-wheel="1" BEFORE the 40ms WAN reply for scroll_to #1 arrives!
    env.dispatchWheel(env.carouselEl, { deltaY: -24 })
    await pause(5)
    // Settle scroll_to writes immediately (slot 2 of scroll_to) and scroll writes right behind it!
    const settleEntry = env.sent.find((s, i) => i > 0 && s.action.kind === 'scroll_to')
    assert.ok(settleEntry, 'handoff settle scroll_to must dispatch immediately without waiting 40ms for periodic scroll_to')
    settleEntry!.written?.()
    await pause(5)
    const wheelEntry = env.sent.find(s => s.action.kind === 'scroll')
    assert.ok(wheelEntry, 'forwarded wheel step must dispatch immediately behind settle scroll_to at 0ms wait')
    assert.equal(wheelEntry!.action.delta_y, -24)
  } finally {
    env.renderer.close()
  }
})

test('Row 3049 (2): chariox-wheel="1" subtree that does not stop vertical scroll eases smoothly across frames without echoing scroll_to', async () => {
  const env = makeWheelHandoffEnv()
  try {
    await env.applyPacket({ reset: true, sequence: 1, scroll: [0, 1000], scroll_ack: 0 } as Partial<Mirror2Packet>, 0)
    // Wheel vertically over chariox-wheel="1" (e.g. horizontal-only swipe carousel).
    env.dispatchWheel(env.carouselEl, { deltaY: -24 })
    await pause(5)
    const beforeEchoCount = env.sent.length

    // Kernel did NOT preventDefault vertical wheel, so root scroll moves 1000 -> 976.
    await env.applyPacket({ sequence: 2, scroll: [0, 976], scroll_ack: 0 } as Partial<Mirror2Packet>, 0)
    const afterFirstSlice = env.view.scrollY
    assert.ok(afterFirstSlice < 1000 && afterFirstSlice > 976, `expected first eased slice strictly between 976 and 1000, got ${afterFirstSlice}`)

    // Subsequent rAF ticks advance smoothly across intermediate frames to 976.
    const frames = [afterFirstSlice]
    for (let i = 0; i < 10; i++) {
      env.stepRaf(16)
      frames.push(env.view.scrollY)
    }
    const distinct = new Set(frames.map(v => Math.round(v * 10)))
    assert.ok(distinct.size >= 3, `expected smooth multi-frame ease across rAFs, got frames ${JSON.stringify(frames)}`)
    assert.equal(env.view.scrollY, 976, 'ease must finish at exact kernel scroll position')
    await pause(5)
    assert.equal(env.sent.length, beforeEchoCount, 'kernel-driven scroll ease must never echo spurious scroll_to back to kernel')
  } finally {
    env.renderer.close()
  }
})

test('Row 3049 (3): chariox-wheel="1" that stops vertical wheel (always OR only sometimes) never scrolls the page behind it', async () => {
  const env = makeWheelHandoffEnv()
  try {
    await env.applyPacket({ reset: true, sequence: 1, scroll: [0, 500], scroll_ack: 0 } as Partial<Mirror2Packet>, 0)

    // (a) Always-preventing widget (map, zoom, vertical-wheel carousel): 5 ticks forwarded, kernel stays at 500.
    for (let i = 0; i < 5; i++) {
      const res = env.dispatchWheel(env.carouselEl, { deltaY: 60 })
      assert.equal(res.prevented, true, 'forwarded wheel must preventDefault locally')
      env.stepRaf(16)
    }
    await pause(5)
    assert.equal(env.view.scrollY, 500, 'viewer must never scroll the page behind an always-preventing widget')
    const forwardedTotal = env.sent.filter(s => s.action.kind === 'scroll').reduce((sum, s) => sum + Number(s.action.delta_y), 0)
    assert.equal(forwardedTotal, 300, 'all 5 vertical wheel ticks must reach the kernel widget')

    // (b) Intermittent / conditional preventer:
    // Tick 1 is NOT prevented (kernel moves 500 -> 524), tick 2 & tick 3 ARE prevented (kernel stays 524).
    env.sent.length = 0
    env.dispatchWheel(env.carouselEl, { deltaY: 24 })
    await pause(5)
    await env.applyPacket({ sequence: 2, scroll: [0, 524], scroll_ack: 0 } as Partial<Mirror2Packet>, 0)
    for (let i = 0; i < 10; i++) env.stepRaf(16)
    assert.equal(env.view.scrollY, 524, 'allowed tick 1 moves page to kernel position 524')

    // Tick 2 & tick 3 are prevented by the widget: both MUST still reach kernel, and viewer MUST stay at 524!
    env.dispatchWheel(env.carouselEl, { deltaY: 24 })
    env.stepRaf(16)
    env.dispatchWheel(env.carouselEl, { deltaY: 24 })
    env.stepRaf(16)
    await pause(5)
    assert.equal(env.view.scrollY, 524, 'viewer must NEVER scroll ahead on tick 2/3 when widget prevents intermittently')
    const intermittentSent = env.sent.filter(s => s.action.kind === 'scroll')
    assert.equal(intermittentSent.reduce((sum, s) => sum + Number(s.action.delta_y), 0), 72, 'every tick (including tick 2 and 3 after an allowed tick 1) must reach the kernel widget')
  } finally {
    env.renderer.close()
  }
})

test('Row 3049 (4): sideways swiping (deltaX and Shift+wheel) over chariox-wheel="1" rows forwards horizontal deltas cleanly', async () => {
  const env = makeWheelHandoffEnv()
  try {
    await env.applyPacket({ reset: true, sequence: 1, scroll: [0, 800], scroll_ack: 0 } as Partial<Mirror2Packet>, 0)

    // Direct horizontal swipe (trackpad / horizontal wheel)
    env.dispatchWheel(env.carouselEl, { deltaX: 80, deltaY: 0 })
    // Shift+vertical wheel (horizontal swipe with mouse wheel)
    env.dispatchWheel(env.carouselEl, { deltaX: 0, deltaY: 100, shiftKey: true })
    await pause(5)

    const scrolls = env.sent.filter(s => s.action.kind === 'scroll')
    assert.equal(scrolls.reduce((sum, s) => sum + Number(s.action.delta_x), 0), 180, 'horizontal deltas (raw deltaX + Shift+wheel) must reach kernel carousel')
    assert.equal(scrolls.reduce((sum, s) => sum + Number(s.action.delta_y), 0), 0, 'horizontal swipes must keep delta_y = 0')
    assert.equal(env.view.scrollY, 800, 'horizontal swipe must not move vertical root scroll')
  } finally {
    env.renderer.close()
  }
})

test('Row 3049: validateMirror2Packet accepts non-negative integer scroll_ack and rejects invalid values; delta expand preserves scroll_ack', async () => {
  const basePacket: Mirror2Packet = {
    wire: 2,
    subscription_id: 's1',
    tab_id: 't1',
    generation: 1,
    document_id: 'd1',
    sequence: 1,
    base_sequence: null,
    reset: true,
    css_width: 800,
    css_height: 600,
    device_scale_factor: 1,
    scroll: [0, 0],
    scroll_ack: 3,
    focused: null,
    selection: null,
    focus_visible: false,
    page_wheel: false,
    media_playing: false,
    snapshot_complete: true,
    root: 'n1',
    nodes: [{ id: 'n1', parent: null, kind: 'document' }],
    resources: [],
    tiles: [],
    ops: [],
  } as Mirror2Packet
  validateMirror2Packet(basePacket, new Map())
  for (const bad of [-1, 1.5, '3', null, NaN]) {
    assert.throws(
      () => validateMirror2Packet({ ...basePacket, scroll_ack: bad } as unknown as Mirror2Packet, new Map()),
      /unsafe mirror header/,
    )
  }

  // Delta expansion through attachBrowserMirror2 preserves scroll_ack from reset and updates it on delta.
  const seenAcks: Array<number | undefined> = []
  let turn = 0
  const transport = {
    protocolVersion: 550,
    request: async (request: { KernelBrowser: { command: Record<string, unknown> } }): Promise<unknown> => {
      const cmd = request.KernelBrowser.command
      if (cmd.op === 'mirror_subscribe') return { KernelBrowser: { result: { subscription_id: 's1' } } }
      if (cmd.op === 'mirror_close') return { KernelBrowser: { result: { closed: true } } }
      turn += 1
      if (turn === 1) return { KernelBrowser: { result: { ...basePacket, nodes: [[1, 0, 1], [1, 1, 'html']] } } }
      if (turn === 2) return { KernelBrowser: { result: { wire: 2, sequence: 2, scroll: [0, 120] } } }
      if (turn === 3) return { KernelBrowser: { result: { wire: 2, sequence: 3, scroll: [0, 240], scroll_ack: 4 } } }
      return new Promise(() => {})
    },
  }
  const failures: unknown[] = []
  const mirror = await attachBrowserMirror2(
    transport,
    {} as HTMLElement,
    { tab_id: 't1', generation: 1, device_scale_factor: 1 },
    { failure(err) { failures.push(err) } },
    {
      credits: 1,
      waitMs: 0,
      renderer: () => ({
        frame: {} as HTMLIFrameElement,
        ready: async () => {},
        close: () => {},
        apply: async (p: Mirror2Packet) => { seenAcks.push((p as Mirror2Packet & { scroll_ack?: number }).scroll_ack) },
      }) as unknown as BrowserMirror2Renderer,
    },
  )
  try {
    const deadline = Date.now() + 1000
    while (seenAcks.length < 3 && Date.now() < deadline) await pause(10)
    assert.deepEqual(failures, [], 'mirror attach must not fail')
    assert.deepEqual(seenAcks, [3, 3, 4], 'delta expansion must carry scroll_ack forward and update when changed')
  } finally {
    await mirror.close()
  }
})
