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
    tagName: 'HTML',
    childNodes: [],
    children: [],
    textContent: '',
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

test('Row 3049 (P1a): same-document reset with pre-reset scroll_to A in flight never lets stale packet between A and B snap scroll backward', async () => {
  const env = makeWheelHandoffEnv()
  try {
    env.setAutoResolve(null)
    // Establish document d1 at y = 800 with scroll_ack = 5.
    await env.applyPacket({ reset: true, sequence: 1, scroll: [0, 800], scroll_ack: 5 } as Partial<Mirror2Packet>, 0)
    assert.equal(env.view.scrollY, 800)

    // Scroll locally so pre-reset root scroll_to A is dispatched and stays in flight (rootScrollReplies.size === 1).
    env.dispatchWheel(env.plainEl, { deltaY: 120 })
    env.stepRaf(16)
    await pause(5)
    assert.equal(env.sent.length, 1, 'pre-reset scroll_to A must be in flight')
    const entryA = env.sent[0]!
    assert.equal(entryA.action.kind, 'scroll_to')
    entryA.written?.()
    // Advance local wheel target further to y = 1200 before same-doc reset arrives (920 + 280 = 1200).
    env.dispatchWheel(env.plainEl, { deltaY: 280 })

    // Same-document reset arrives while A is still in flight (scroll_ack = 5).
    // apply() keeps wheel target (1200), sets resetScrollAckUncertain = true, and enqueues post-reset scroll_to B(0, 1200).
    await env.applyPacket({ reset: true, sequence: 2, scroll: [0, 800], scroll_ack: 5 } as Partial<Mirror2Packet>, 0)
    assert.equal(env.view.scrollY, 1200, 'same-doc reset keeps viewer scroll target')
    await pause(5)

    // Both A and B complete their replies (rootScrollReplies.size -> 0), and local scrolling settles (handoff).
    env.stepRaf(16)
    for (let round = 0; round < 4; round++) {
      for (const s of env.sent) { s.written?.(); s.resolve() }
      await pause(5)
    }
    const entryB = env.sent.find((s, idx) => idx > 0 && s.action.kind === 'scroll_to')
    assert.ok(entryB, 'post-reset scroll_to B must dispatch')
    // Advance past local scroll cooldown so targetScrolling(doc) is false (same effect as handoff settleLocalScroll).
    env.advanceTime(2000)
    const internal = env.renderer as unknown as {
      rootScrollReplies: Set<unknown>
      targetScrolling: (target: unknown) => boolean
    }
    assert.equal(internal.rootScrollReplies.size, 0, 'all root scroll_to replies must be finished before P_stale')
    assert.equal(internal.targetScrolling(env.doc), false, 'local scrolling must be settled before P_stale')

    // Stale packet P_stale from a parked credit emitted AFTER A (scroll_ack: 5 -> 6, scroll: [0, 920]) and BEFORE B (6 -> 7):
    // scroll_ack === 6 equals pre-resync rootScrollAckExpected (6), but includedScroll (0) < rootScrollExpected!
    await env.applyPacket({ sequence: 3, scroll: [0, 920], scroll_ack: 6 } as Partial<Mirror2Packet>, 0)
    assert.equal(env.view.scrollY, 1200, 'stale packet between A and B must NOT snap viewport back from 1200 to 920')

    // Once the fresh packet that actually includes B arrives (scroll_ack: 7, includedScroll: 10 >= B.serial),
    // resetScrollAckUncertain clears and scroll_ack resyncs to 7.
    await env.applyPacket({ sequence: 4, scroll: [0, 1200], scroll_ack: 7 } as Partial<Mirror2Packet>, 10)
    assert.equal(env.view.scrollY, 1200)
    // Subsequent kernel-driven scroll (e.g. forwarded wheel at scroll_ack: 7) applies immediately!
    await env.applyPacket({ sequence: 5, scroll: [0, 1260], scroll_ack: 7 } as Partial<Mirror2Packet>, 10)
    assert.equal(env.view.scrollY, 1260, 'after clearing resetScrollAckUncertain, scroll_ack must resync so subsequent packets apply')
  } finally {
    env.renderer.close()
  }
})

test('Row 3049 (P1b): queued root scroll_to coalescing after same-doc reset restores rootScrollExpected so stale packets cannot snap back', async () => {
  const env = makeWheelHandoffEnv()
  try {
    env.setAutoResolve(null)
    await env.applyPacket({ reset: true, sequence: 1, scroll: [0, 800], scroll_ack: 5 } as Partial<Mirror2Packet>, 0)

    // Periodic scroll_to A is in flight (cap 1); a second local scroll queues Q1 in this.queue.
    env.dispatchWheel(env.plainEl, { deltaY: 120 })
    env.stepRaf(16)
    await pause(5)
    assert.equal(env.sent.length, 1, 'scroll_to A in flight')
    env.sent[0]!.written?.()

    env.dispatchWheel(env.plainEl, { deltaY: 120 })
    env.stepRaf(16)
    await pause(5)
    assert.equal(env.sent.length, 1, 'Q1 must remain queued behind A')

    // Same-doc reset arrives while A is in flight and Q1 is queued:
    // reset zeroes rootScrollExpected and sets resetScrollAckUncertain = true,
    // keeps wheel target (1040), and post-reset rootScroll coalesces into Q1.
    await env.applyPacket({ reset: true, sequence: 2, scroll: [0, 800], scroll_ack: 5 } as Partial<Mirror2Packet>, 0)
    assert.equal(env.view.scrollY, 1040)
    await pause(5)

    // Handoff to chariox-wheel="1" clears local scroll settle state while A and Q1 are still in flight.
    env.dispatchWheel(env.carouselEl, { deltaY: 24 })
    await pause(5)
    const settledY = env.view.scrollY

    // Stale packet with includedScroll = 0 arrives while A and Q1 are still in flight: must NOT snap back to 800!
    await env.applyPacket({ sequence: 3, scroll: [0, 800], scroll_ack: 5 } as Partial<Mirror2Packet>, 0)
    assert.equal(env.view.scrollY, settledY, 'coalesced post-reset scroll_to must keep rootScrollExpected > 0 so stale packet cannot snap back')
  } finally {
    env.renderer.close()
  }
})

test('Row 3049 (same-doc reset): parked delta before pre-reset scroll_to observation cannot clear resetScrollAckUncertain early', async () => {
  const env = makeWheelHandoffEnv()
  try {
    env.setAutoResolve(null)
    await env.applyPacket({ reset: true, sequence: 1, scroll: [0, 800], scroll_ack: 5 } as Partial<Mirror2Packet>, 0)

    // Scroll locally -> pre-reset scroll_to #1 is in flight (serial 1).
    env.dispatchWheel(env.plainEl, { deltaY: 120 })
    env.stepRaf(16)
    await pause(5)
    assert.equal(env.sent.length, 1)
    const entry1 = env.sent[0]!
    entry1.written?.()
    // Advance past local scroll cooldown so same-doc reset sees packet.scroll === view.scroll (no immediate #2 yet).
    const pos1 = env.view.scrollY
    env.advanceTime(2000)

    // Same-doc reset arrives while #1 is in flight; kernel already at pos1 with scroll_ack = 5.
    await env.applyPacket({ reset: true, sequence: 2, scroll: [0, pos1], scroll_ack: 5 } as Partial<Mirror2Packet>, 0)
    // #1's RPC reply finishes (rootScrollReplies.size -> 0), BEFORE any packet includes #1!
    entry1.resolve()
    await pause(5)

    // Parked earlier delta arrives with scroll_ack = 5, includedScroll = 0 (predating #1).
    // Must NOT clear resetScrollAckUncertain yet because #1's scroll_ack increment (5 -> 6) has NOT been observed!
    await env.applyPacket({ sequence: 3, scroll: [0, pos1], scroll_ack: 5 } as Partial<Mirror2Packet>, 0)

    // Now user scrolls further to trigger post-reset scroll_to #2 and settles (handoff).
    env.dispatchWheel(env.plainEl, { deltaY: 200 })
    for (let i = 0; i < 20; i++) env.stepRaf(16)
    await pause(5)
    const entry2 = env.sent.find((s, i) => i > 0 && s.action.kind === 'scroll_to')
    assert.ok(entry2, 'post-reset scroll_to #2 must dispatch')
    entry2!.written?.()
    entry2!.resolve()
    await pause(5)
    const pos2 = env.view.scrollY
    assert.ok(pos2 > pos1)
    env.advanceTime(2000)

    // Stale delta emitted AFTER #1 (scroll_ack = 6, scroll = [0, 900], includedScroll = 1 < #2.serial) arrives:
    // If resetScrollAckUncertain had been prematurely cleared at seq 3, rootScrollAckExpected would be 5+1=6
    // and this stale delta would snap the viewport backward from pos2 to 900!
    await env.applyPacket({ sequence: 4, scroll: [0, 900], scroll_ack: 6 } as Partial<Mirror2Packet>, 1)
    assert.equal(env.view.scrollY, pos2, 'stale delta carrying #1 scroll_ack must NOT snap viewport back to 900')
  } finally {
    env.renderer.close()
  }
})

test('Row 3049 (same-doc reset): queued pre-reset root scroll_to (not yet in flight at reset) keeps resetScrollAckUncertain until observed', async () => {
  const env = makeWheelHandoffEnv()
  try {
    env.setAutoResolve(null)
    await env.applyPacket({ reset: true, sequence: 1, scroll: [0, 800], scroll_ack: 5 } as Partial<Mirror2Packet>, 0)

    // Hold a non-root scroll_to in scrollToReplies (blocking periodic root scroll_to Q1 in this.queue while rootScrollReplies.size === 0).
    const internal = env.renderer as unknown as {
      enqueue: (action: Record<string, unknown>) => void
      rootScrollReplies: Set<unknown>
    }
    internal.enqueue({ kind: 'scroll_to', node_id: 'n3', x: 0, y: 50 })
    await pause(5)
    assert.equal(env.sent.length, 1, 'child scroll_to occupies the single periodic slot')
    const childEntry = env.sent[0]!
    childEntry.written?.()
    assert.equal(internal.rootScrollReplies.size, 0, 'rootScrollReplies must be empty')

    // Queue pre-reset root scroll_to Q1 (stays in this.queue because childEntry holds the periodic scroll_to slot).
    internal.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 900 })
    await pause(5)
    assert.equal(env.sent.length, 1, 'pre-reset root scroll_to Q1 must still be in queue, not in rootScrollReplies')

    // Same-doc reset arrives at scroll [0, 800] (no post-reset scroll_to enqueued yet): must set resetScrollAckUncertain = true!
    await env.applyPacket({ reset: true, sequence: 2, scroll: [0, 800], scroll_ack: 5 } as Partial<Mirror2Packet>, 0)

    // Now childEntry finishes and Q1 pops & executes on the kernel (advancing kernel scroll_ack 5 -> 6).
    childEntry.resolve()
    await pause(5)
    const entryQ1 = env.sent.find((s, idx) => idx > 0 && s.action.kind === 'scroll_to' && s.action.node_id === null)
    assert.ok(entryQ1, 'pre-reset queued root scroll_to Q1 dispatches after child completes')
    entryQ1!.written?.()
    entryQ1!.resolve()
    await pause(5)

    // Post-reset user scroll dispatches #2 (advancing kernel scroll_ack 6 -> 7) and settles.
    env.dispatchWheel(env.plainEl, { deltaY: 300 })
    for (let i = 0; i < 20; i++) env.stepRaf(16)
    await pause(5)
    const entry2 = env.sent.at(-1)!
    assert.equal(entry2.action.kind, 'scroll_to')
    entry2.written?.()
    entry2.resolve()
    await pause(5)
    const settledY = env.view.scrollY
    assert.equal(Math.round(settledY), 1100)
    env.advanceTime(2000)

    // Stale delta after Q1 (scroll_ack: 6, scroll: [0, 900], includedScroll: 2 < #2.serial) MUST be rejected!
    await env.applyPacket({ sequence: 3, scroll: [0, 900], scroll_ack: 6 } as Partial<Mirror2Packet>, 2)
    assert.equal(env.view.scrollY, settledY, 'queued pre-reset root scroll_to must not let stale scroll_ack=6 snap viewport back')
  } finally {
    env.renderer.close()
  }
})

test('Row 3049 (P2): forwarded-to-local wheel transition snaps remaining kernelScrollGlide tail before starting local wheel', async () => {
  const env = makeWheelHandoffEnv()
  try {
    await env.applyPacket({ reset: true, sequence: 1, scroll: [0, 1000], scroll_ack: 0 } as Partial<Mirror2Packet>, 0)

    // Forward a wheel step on chariox-wheel="1" and receive a kernel-driven scroll delta of -60 px (1000 -> 940).
    env.dispatchWheel(env.carouselEl, { deltaY: -60 })
    await pause(5)
    await env.applyPacket({ sequence: 2, scroll: [0, 940], scroll_ack: 0 } as Partial<Mirror2Packet>, 0)
    // Step only one frame so kernelScrollGlide is mid-ease (between 1000 and 940).
    env.stepRaf(16)
    assert.ok(env.view.scrollY > 940 && env.view.scrollY < 1000, `expected mid-ease scrollY in (940, 1000), got ${env.view.scrollY}`)

    // Pointer leaves chariox-wheel="1" and wheels locally by -40 px: should start from settled 940 (not mid-ease ~970),
    // reaching 900 without dropping the remaining 30px tail!
    env.dispatchWheel(env.plainEl, { deltaY: -40 })
    for (let i = 0; i < 20; i++) env.stepRaf(16)
    assert.equal(env.view.scrollY, 900, 'forwarded-to-local transition must preserve remaining kernelScrollGlide tail')
  } finally {
    env.renderer.close()
  }
})

test('Row 3049 (1x DPR small delta): stepKernelScrollGlide reaches 1-2px targets even when scrollTo truncates to integer pixels', async () => {
  const env = makeWheelHandoffEnv()
  try {
    // Simulate 1x DPR Chromium where window.scrollTo truncates fractional coordinates to integer pixels.
    const origScrollTo = env.view.scrollTo.bind(env.view)
    env.view.scrollTo = (xOrOpts: number | { left?: number; top?: number }, y?: number) => {
      if (typeof xOrOpts === 'number') {
        origScrollTo(Math.trunc(xOrOpts), Math.trunc(y ?? 0))
      } else {
        origScrollTo({
          ...(xOrOpts.left !== undefined ? { left: Math.trunc(xOrOpts.left) } : {}),
          ...(xOrOpts.top !== undefined ? { top: Math.trunc(xOrOpts.top) } : {}),
        })
      }
    }
    await env.applyPacket({ reset: true, sequence: 1, scroll: [0, 1000], scroll_ack: 0 } as Partial<Mirror2Packet>, 0)
    env.dispatchWheel(env.carouselEl, { deltaY: 2 })
    await pause(5)
    // Kernel moves by +2px (1000 -> 1002): on 1x DPR, prevY + 2 * alpha (< 1) truncates to 1000 unless stepped by >= 1px!
    await env.applyPacket({ sequence: 2, scroll: [0, 1002], scroll_ack: 0 } as Partial<Mirror2Packet>, 0)
    for (let i = 0; i < 10; i++) env.stepRaf(16)
    assert.equal(env.view.scrollY, 1002, '1x DPR integer scrollTo must still reach +2px target without hitting stuck')
  } finally {
    env.renderer.close()
  }
})

function makePointerGlideEnv(width: number, height: number) {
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
  const contextMenus: Array<Record<string, unknown>> = []

  const iframe: Record<string, unknown> = {
    setAttribute: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    remove: () => {},
    style: {},
    dataset: {},
    inert: false,
    isConnected: true,
    offsetWidth: width,
    offsetHeight: height,
    clientLeft: 0,
    clientTop: 0,
    getBoundingClientRect: () => ({ left: 0, top: 0, right: width, bottom: height, width, height }),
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

  let autoResolve = true
  const sent: Array<{ action: Record<string, unknown>; epoch: { sequence: number; document_id: string }; written?: () => void; resolve: (reply?: unknown) => void }> = []
  const renderer = new BrowserMirror2Renderer(container as unknown as HTMLElement, (action, epoch, written) => {
    return new Promise<unknown>(resolve => {
      const entry = { action: action as unknown as Record<string, unknown>, epoch, written, resolve }
      sent.push(entry)
      if (autoResolve) {
        queueMicrotask(() => {
          written?.()
          resolve(action.kind === 'click' && action.button === 'right' ? { context_menu: { handled: false } } : undefined)
        })
      }
    })
  })
  renderer.onContextMenu = info => { contextMenus.push(info as unknown as Record<string, unknown>) }

  const docEl: Record<string, unknown> = {
    nodeType: 1,
    localName: 'html',
    tagName: 'HTML',
    childNodes: [],
    children: [],
    textContent: '',
    isConnected: true,
    parentElement: null,
    parentNode: null,
    assignedSlot: null,
    scrollLeft: 0,
    get scrollTop() { return scrollY },
    set scrollTop(v: number) { scrollY = Math.max(0, Math.min(2400, v)) },
    scrollHeight: 3000,
    clientHeight: height,
    scrollWidth: width,
    clientWidth: width,
    scrollTo: (xOrOpts: number | { left?: number; top?: number }, y?: number) => {
      if (typeof xOrOpts === 'object' && xOrOpts) {
        if (typeof xOrOpts.left === 'number') scrollX = Math.max(0, xOrOpts.left)
        if (typeof xOrOpts.top === 'number') scrollY = Math.max(0, Math.min(2400, xOrOpts.top))
      } else {
        if (typeof xOrOpts === 'number') scrollX = Math.max(0, xOrOpts)
        if (typeof y === 'number') scrollY = Math.max(0, Math.min(2400, y))
      }
    },
    getBoundingClientRect: () => ({ left: 0, top: -scrollY, right: width, bottom: 3000 - scrollY, width, height: 3000 }),
    getAttribute: () => null,
    hasAttribute: () => false,
    closest: () => null,
    getRootNode: () => doc,
    matches: () => false,
    offsetHeight: 3000,
  }
  const view = {
    frameElement: iframe,
    innerHeight: height,
    innerWidth: width,
    get scrollX() { return scrollX },
    get scrollY() { return scrollY },
    focus: () => {},
    scrollTo: (xOrOpts: number | { left?: number; top?: number }, y?: number) => {
      if (typeof xOrOpts === 'object' && xOrOpts) {
        if (typeof xOrOpts.left === 'number') scrollX = Math.max(0, xOrOpts.left)
        if (typeof xOrOpts.top === 'number') scrollY = Math.max(0, Math.min(2400, xOrOpts.top))
      } else {
        if (typeof xOrOpts === 'number') scrollX = Math.max(0, xOrOpts)
        if (typeof y === 'number') scrollY = Math.max(0, Math.min(2400, y))
      }
    },
    getComputedStyle: (el: Record<string, unknown>) => ({
      overflowY: el === docEl ? 'auto' : 'visible',
      overflowX: 'visible',
      zoom: '1',
      writingMode: 'horizontal-tb',
      direction: 'ltr',
      scrollSnapType: 'none',
      overscrollBehavior: 'auto',
      position: 'static',
      display: 'block',
      cursor: 'default',
      userSelect: 'auto',
      touchAction: el.localName === 'canvas' ? 'none' : 'auto',
      getPropertyValue: () => '',
    }),
    requestAnimationFrame: reqRaf,
    cancelAnimationFrame: cancelRaf,
  }
  type FlowEl = Record<string, unknown> & {
    id: string
    docRect: { left: number; top: number; width: number; height: number }
    getBoundingClientRect: () => { left: number; top: number; right: number; bottom: number; width: number; height: number }
  }
  const interactiveElements: FlowEl[] = []
  let containerEl!: FlowEl
  const hitAt = (x: number, y: number): FlowEl => {
    for (let i = interactiveElements.length - 1; i >= 0; i--) {
      const el = interactiveElements[i]!
      const r = el.getBoundingClientRect()
      if (x >= r.left && x < r.right && y >= r.top && y < r.bottom) return el
    }
    return containerEl
  }
  const doc: Record<string, unknown> = {
    nodeType: 9,
    documentElement: docEl,
    scrollingElement: docEl,
    body: docEl,
    activeElement: null,
    defaultView: view,
    elementFromPoint: (x: number, y: number) => hitAt(x, y),
    addEventListener: (type: string, fn: (e: unknown) => void) => {
      if (!docListeners.has(type)) docListeners.set(type, [])
      docListeners.get(type)!.push(fn)
    },
    getSelection: () => null,
    hasFocus: () => true,
  }
  docEl.ownerDocument = doc
  docEl.parentNode = doc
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
    syncAnimations: (packet: Mirror2Packet) => void
    targets: (fragment: string | null) => void
    scrollAnchoring: (d: Document) => void
    navigationPaint: () => void
    keepPlace: (keep: boolean) => void
    keepPlaceWhileScrolling: () => void
    syncGutters: () => void
    apply: (packet: Mirror2Packet, includedScroll?: number) => Promise<void>
  }

  const makeFlowEl = (
    id: string,
    tag: string,
    attrs: Record<string, string>,
    docRect: { left: number; top: number; width: number; height: number },
    parent: Record<string, unknown>,
    registerHit = true,
  ): FlowEl => {
    const el: FlowEl = {
      id,
      nodeType: 1,
      localName: tag,
      tagName: tag.toUpperCase(),
      childNodes: [],
      children: [],
      textContent: '',
      isConnected: true,
      parentElement: parent,
      parentNode: parent,
      assignedSlot: null,
      scrollLeft: 0,
      scrollTop: 0,
      scrollHeight: docRect.height,
      clientHeight: docRect.height,
      scrollWidth: docRect.width,
      clientWidth: docRect.width,
      docRect,
      getBoundingClientRect: () => ({
        left: docRect.left - scrollX,
        top: docRect.top - scrollY,
        right: docRect.left - scrollX + docRect.width,
        bottom: docRect.top - scrollY + docRect.height,
        width: docRect.width,
        height: docRect.height,
      }),
      getAttribute: (name: string) => attrs[name] ?? null,
      hasAttribute: (name: string) => Object.hasOwn(attrs, name),
      closest: (selector: string) => {
        if (selector.includes('a[href]') && tag === 'a' && Object.hasOwn(attrs, 'href')) return el
        return null
      },
      matches: (selector: string) => selector.split(',').some(part => {
        const s = part.trim()
        if (s === 'a[href]') return tag === 'a' && Object.hasOwn(attrs, 'href')
        return s === tag
      }),
      getRootNode: () => doc,
      ownerDocument: doc,
      focus: () => {},
      setPointerCapture: () => {},
    }
    internal.records.set(id, { id, kind: 'element', tag, attrs })
    internal.dom.set(id, el)
    internal.ids.set(el, id)
    if (registerHit) interactiveElements.push(el)
    return el
  }

  internal.records.set('n1', { id: 'n1', kind: 'document', parent: null })
  internal.dom.set('n1', doc)
  internal.ids.set(doc, 'n1')
  internal.records.set('n2', { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' })
  internal.dom.set('n2', docEl)
  internal.ids.set(docEl, 'n2')

  containerEl = makeFlowEl('n3', 'div', {}, { left: 0, top: 0, width, height: 2400 }, docEl, false)
  const carouselEl = makeFlowEl('n4', 'div', { 'chariox-wheel': '1' }, { left: 0, top: 0, width, height: 2400 }, containerEl, false)
  // Place a 20px-high link, a 30px-high draggable widget, and a neighbor below them in document flow.
  const linkEl = makeFlowEl('n5', 'a', { href: 'https://example.com/target' }, { left: 20, top: 460, width: 160, height: 20 }, containerEl)
  const belowEl = makeFlowEl('n6', 'div', {}, { left: 20, top: 480, width: 160, height: 80 }, containerEl)
  const dragEl = makeFlowEl('n7', 'div', { draggable: 'true' }, { left: 200, top: 460, width: 120, height: 30 }, containerEl)
  const belowDragEl = makeFlowEl('n8', 'div', {}, { left: 200, top: 490, width: 120, height: 80 }, containerEl)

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
  internal.currentSize = [width, height]
  internal.bind(doc)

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
      css_width: width,
      css_height: height,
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

  const fire = (type: string, ev: Record<string, unknown>) => {
    for (const fn of docListeners.get(type) ?? []) fn(ev)
  }
  const pathOf = (el: FlowEl) => el === containerEl ? [containerEl, docEl, doc] : [el, containerEl, docEl, doc]
  const dispatchWheel = (deltaY: number) => {
    fire('wheel', {
      type: 'wheel',
      target: carouselEl,
      deltaX: 0,
      deltaY,
      deltaMode: 0,
      shiftKey: false,
      ctrlKey: false,
      clientX: 40,
      clientY: 40,
      buttons: 0,
      isTrusted: true,
      composedPath: () => [carouselEl, containerEl, docEl, doc],
      preventDefault: () => {},
    })
  }
  const stepRaf = (ms = 16): number => {
    clock += ms
    const batch = [...rafQueue.entries()]
    rafQueue.clear()
    for (const [, fn] of batch) fn(clock)
    return batch.length
  }

  const startActiveGlide = async () => {
    await applyPacket({ reset: true, sequence: 1, scroll: [0, 300], scroll_ack: 0 } as Partial<Mirror2Packet>, 0)
    dispatchWheel(100)
    await pause(5)
    await applyPacket({ sequence: 2, scroll: [0, 400], scroll_ack: 0 } as Partial<Mirror2Packet>, 0)
    // One frame into the ease: scrollY is strictly between 300 and 400 (about ~340..360), leaving >40px of glide remaining.
    stepRaf(16)
    const midY = view.scrollY
    assert.ok(midY > 300 && midY < 375, `expected active glide between 300 and 375, got ${midY}`)
    sent.length = 0
    return midY
  }

  return {
    renderer,
    view,
    sent,
    contextMenus,
    linkEl,
    belowEl,
    dragEl,
    belowDragEl,
    containerEl,
    hitAt,
    pathOf,
    fire,
    applyPacket,
    stepRaf,
    startActiveGlide,
    setAutoResolve: (v: boolean) => { autoResolve = v },
  }
}

for (const [label, width, height, pointerType] of [
  ['1440px desktop', 1440, 900, 'mouse'],
  ['390px mobile', 390, 844, 'touch'],
] as const) {
  test(`Row 3049 (${label}): click during forwarded-wheel glide lands on the element under the pointer without snapping away`, async () => {
    const env = makePointerGlideEnv(width, height)
    try {
      const midY = await env.startActiveGlide()
      // Visually, the 20px link (docY 460..480) stands at clientY = (460 - midY)..(480 - midY).
      const pressX = 60
      const pressY = (460 - midY) + 10
      const downTarget = env.hitAt(pressX, pressY)
      assert.equal(downTarget.id, env.linkEl.id, 'precondition: link stands under the pointer before press')

      env.setAutoResolve(false)
      env.fire('pointerdown', {
        type: 'pointerdown',
        target: downTarget,
        pointerId: 1,
        pointerType,
        button: 0,
        buttons: 1,
        clientX: pressX,
        clientY: pressY,
        screenX: pressX,
        screenY: pressY,
        isTrusted: true,
        composedPath: () => env.pathOf(downTarget),
        preventDefault: () => {},
      })
      assert.equal(env.view.scrollY, midY, 'pointerdown must arrest the glide in place without jumping the link away')

      // Even if a stale kernel packet from the old glide destination arrives mid-press, scroll must not jump.
      await env.applyPacket({ sequence: 3, scroll: [0, 400], scroll_ack: 0 } as Partial<Mirror2Packet>, 0)
      assert.equal(env.view.scrollY, midY, 'stale pre-arrest kernel packet must not jump the page during the press')

      const mousedownTarget = env.hitAt(pressX, pressY)
      env.fire('mousedown', {
        type: 'mousedown',
        target: mousedownTarget,
        button: 0,
        buttons: 1,
        clientX: pressX,
        clientY: pressY,
        isTrusted: true,
        composedPath: () => env.pathOf(mousedownTarget),
        preventDefault: () => {},
      })
      assert.equal(env.view.scrollY, midY, 'mousedown must not jump the page')

      const upTarget = env.hitAt(pressX, pressY)
      assert.equal(upTarget.id, env.linkEl.id, 'link must still be under the pointer on release')
      env.fire('pointerup', {
        type: 'pointerup',
        target: upTarget,
        pointerId: 1,
        pointerType,
        button: 0,
        buttons: 0,
        clientX: pressX,
        clientY: pressY,
        isTrusted: true,
        composedPath: () => env.pathOf(upTarget),
        preventDefault: () => {},
      })
      // As in Chromium: if pointerdown and pointerup hit different elements, click dispatches on their common ancestor.
      const clickTarget = downTarget === upTarget ? downTarget : env.containerEl
      env.fire('click', {
        type: 'click',
        target: clickTarget,
        button: 0,
        buttons: 0,
        detail: 1,
        clientX: pressX,
        clientY: pressY,
        isTrusted: true,
        composedPath: () => env.pathOf(clickTarget),
        preventDefault: () => {},
      })
      // Drain the input queue so scroll_to and click dispatch in FIFO order.
      for (let i = 0; i < 6; i++) {
        await pause(2)
        for (const item of env.sent) { item.written?.(); item.resolve() }
      }
      await pause(5)

      const scrollIdx = env.sent.findIndex(s => s.action.kind === 'scroll_to' && s.action.node_id === null)
      const clickIdx = env.sent.findIndex(s => s.action.kind === 'click' && s.action.button === undefined)
      assert.ok(scrollIdx >= 0, 'arrested glide must send scroll_to to align the kernel to the visible position')
      assert.ok(clickIdx > scrollIdx, 'scroll_to must precede click in the input queue')
      assert.equal(env.sent[scrollIdx]!.action.y, midY, 'scroll_to must carry the arrested visible scrollY')
      const clickAction = env.sent[clickIdx]!.action
      assert.equal(clickAction.node_id, env.linkEl.id, 'click must target the link that stood under the pointer')
      assert.equal(clickAction.x, 40, 'click x offset must stay relative to the link')
      assert.equal(clickAction.y, 10, 'click y offset must land inside the 20px link where the user pressed')
    } finally {
      env.renderer.close()
    }
  })

  test(`Row 3049 (${label}): right-click during forwarded-wheel glide lands on the element under the pointer`, async () => {
    const env = makePointerGlideEnv(width, height)
    try {
      const midY = await env.startActiveGlide()
      const pressX = 60
      const pressY = (460 - midY) + 10
      const downTarget = env.hitAt(pressX, pressY)
      assert.equal(downTarget.id, env.linkEl.id)

      env.fire('pointerdown', {
        type: 'pointerdown',
        target: downTarget,
        pointerId: 1,
        pointerType,
        button: 2,
        buttons: 2,
        clientX: pressX,
        clientY: pressY,
        isTrusted: true,
        composedPath: () => env.pathOf(downTarget),
        preventDefault: () => {},
      })
      assert.equal(env.view.scrollY, midY, 'secondary pointerdown must not snap the link out from under the pointer')

      const ctxTarget = env.hitAt(pressX, pressY)
      assert.equal(ctxTarget.id, env.linkEl.id, 'contextmenu must hit the link that stood under the pointer')
      env.fire('contextmenu', {
        type: 'contextmenu',
        target: ctxTarget,
        pointerType,
        button: 2,
        clientX: pressX,
        clientY: pressY,
        isTrusted: true,
        composedPath: () => env.pathOf(ctxTarget),
        preventDefault: () => {},
      })
      await pause(10)

      const scrollIdx = env.sent.findIndex(s => s.action.kind === 'scroll_to' && s.action.node_id === null)
      const rightClickIdx = env.sent.findIndex(s => s.action.kind === 'click' && s.action.button === 'right')
      assert.ok(scrollIdx >= 0, 'right-click during glide must align kernel scroll to visible position')
      assert.ok(rightClickIdx > scrollIdx, 'scroll_to must precede right-click')
      assert.equal(env.sent[scrollIdx]!.action.y, midY)
      const rightClick = env.sent[rightClickIdx]!.action
      assert.equal(rightClick.node_id, env.linkEl.id, 'right-click must target the pressed link')
      assert.equal(rightClick.x, 40)
      assert.equal(rightClick.y, 10, 'right-click y offset must stay inside the 20px link')
      assert.equal(env.contextMenus.length, 1)
      assert.equal(env.contextMenus[0]!.targetNodeId, env.linkEl.id)
      assert.equal(env.contextMenus[0]!.clientY, pressY)
    } finally {
      env.renderer.close()
    }
  })

  test(`Row 3049 (${label}): press-and-drag during forwarded-wheel glide grabs the widget under the pointer`, async () => {
    const env = makePointerGlideEnv(width, height)
    try {
      const midY = await env.startActiveGlide()
      // Draggable widget stands at docY 460..490, left 200..320; visually top = 460 - midY.
      const startX = 240
      const startY = (460 - midY) + 15
      const endX = 310
      const endY = startY + 20
      const downTarget = env.hitAt(startX, startY)
      assert.equal(downTarget.id, env.dragEl.id, 'precondition: draggable widget stands under the pointer')

      env.setAutoResolve(false)
      env.fire('pointerdown', {
        type: 'pointerdown',
        target: downTarget,
        pointerId: 1,
        pointerType,
        button: 0,
        buttons: 1,
        clientX: startX,
        clientY: startY,
        screenX: startX,
        screenY: startY,
        isTrusted: true,
        composedPath: () => env.pathOf(downTarget),
        preventDefault: () => {},
      })
      assert.equal(env.view.scrollY, midY, 'drag pointerdown must arrest the glide in place without shifting the widget')
      await pause(5)
      const arrestScroll = env.sent.find(s => s.action.kind === 'scroll_to' && s.action.node_id === null)
      assert.ok(arrestScroll, 'drag during glide must dispatch arrest scroll_to immediately')
      arrestScroll!.written?.()

      env.fire('pointermove', {
        type: 'pointermove',
        target: downTarget,
        pointerId: 1,
        pointerType,
        button: 0,
        buttons: 1,
        clientX: endX,
        clientY: endY,
        isTrusted: true,
        composedPath: () => env.pathOf(downTarget),
        preventDefault: () => {},
      })
      env.fire('pointerup', {
        type: 'pointerup',
        target: downTarget,
        pointerId: 1,
        pointerType,
        button: 0,
        buttons: 0,
        clientX: endX,
        clientY: endY,
        isTrusted: true,
        composedPath: () => env.pathOf(downTarget),
        preventDefault: () => {},
      })
      await pause(5)
      assert.equal(
        env.sent.some(s => s.action.kind === 'drag'),
        false,
        'drag must wait for the in-flight arrest scroll_to reply so direct viewport coordinates land on the widget',
      )
      for (let i = 0; i < 6; i++) {
        for (const item of env.sent) { item.written?.(); item.resolve() }
        await pause(2)
      }
      await pause(5)

      const scrollIdx = env.sent.findIndex(s => s.action.kind === 'scroll_to' && s.action.node_id === null)
      const dragIdx = env.sent.findIndex(s => s.action.kind === 'drag')
      assert.ok(scrollIdx >= 0, 'drag during glide must align kernel scroll to visible position')
      assert.ok(dragIdx > scrollIdx, 'scroll_to must precede drag so kernel coordinates match the grabbed widget')
      assert.equal(env.sent[scrollIdx]!.action.y, midY)
      const dragAction = env.sent[dragIdx]!.action
      assert.equal(dragAction.x, Math.round(startX), 'drag start x must match visual grab point')
      assert.equal(dragAction.y, Math.round(startY), 'drag start y must match visual grab point at arrested scrollY')
      assert.equal(dragAction.to_x, Math.round(endX), 'drag end x must match release point')
      assert.equal(dragAction.to_y, Math.round(endY), 'drag end y must match release point')
    } finally {
      env.renderer.close()
    }
  })
}

test('Row 3049: direct contextmenu without prior pointerdown during glide keeps target and offset intact', async () => {
  const env = makePointerGlideEnv(1440, 900)
  try {
    const midY = await env.startActiveGlide()
    const pressX = 60
    const pressY = (460 - midY) + 10
    const target = env.hitAt(pressX, pressY)
    assert.equal(target.id, env.linkEl.id)

    env.fire('contextmenu', {
      type: 'contextmenu',
      target,
      pointerType: 'mouse',
      button: 2,
      clientX: pressX,
      clientY: pressY,
      isTrusted: true,
      composedPath: () => env.pathOf(target),
      preventDefault: () => {},
    })
    await pause(10)

    assert.equal(env.view.scrollY, midY, 'direct contextmenu must not jump scroll before measuring offset')
    const scrollIdx = env.sent.findIndex(s => s.action.kind === 'scroll_to' && s.action.node_id === null)
    const rightClickIdx = env.sent.findIndex(s => s.action.kind === 'click' && s.action.button === 'right')
    assert.ok(scrollIdx >= 0 && rightClickIdx > scrollIdx)
    assert.equal(env.sent[rightClickIdx]!.action.node_id, env.linkEl.id)
    assert.equal(env.sent[rightClickIdx]!.action.y, 10)
  } finally {
    env.renderer.close()
  }
})
