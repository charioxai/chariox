// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3177 Part B: 1-in-flight newest-wins scroll_to gate (zero timer), slow-page back-pressure,
// non-scroll preemption, and fair oldest-first turn-taking across root + inner scrollers.
import test from 'node:test'
import assert from 'node:assert/strict'
import { BrowserMirror2Renderer } from './browser-mirror2.js'

type Mirror2Input = Parameters<ConstructorParameters<typeof BrowserMirror2Renderer>[1]>[0]

type Deferred = {
  action: Mirror2Input
  resolve: (value?: { accepted: true }) => void
  reject: (err: Error) => void
}

function makeRendererHarness() {
  const sent: Array<{ action: Mirror2Input; inFlightAtSend: number }> = []
  const inflight = new Set<Deferred>()
  let maxScrollInFlight = 0

  const makeEl = (tag: string) => ({
    nodeType: 1,
    localName: tag,
    isConnected: true,
    dataset: {} as Record<string, string>,
    style: { setProperty: () => {}, removeProperty: () => {}, getPropertyValue: () => '' },
    setAttribute: () => {},
    getAttribute: () => null,
    removeAttribute: () => {},
    hasAttribute: () => false,
    toggleAttribute: () => false,
    addEventListener: () => {},
    removeEventListener: () => {},
    append: () => {},
    appendChild: () => {},
    remove: () => {},
    replaceChildren: () => {},
    childNodes: [] as unknown[],
    children: [] as unknown[],
    matches: () => false,
    closest: () => null,
    querySelector: () => null,
    querySelectorAll: () => [],
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 1280, height: 800, right: 1280, bottom: 800 }),
  })

  const doc: Record<string, unknown> = {
    nodeType: 9,
    documentElement: makeEl('html'),
    body: makeEl('body'),
    head: makeEl('head'),
    defaultView: {
      scrollX: 0, scrollY: 0, innerWidth: 1280, innerHeight: 800,
      scrollTo: () => {}, addEventListener: () => {}, removeEventListener: () => {},
      getSelection: () => null, getComputedStyle: () => ({}),
      requestAnimationFrame: (cb: FrameRequestCallback) => { cb(0); return 1 },
      cancelAnimationFrame: () => {},
    },
    addEventListener: () => {},
    removeEventListener: () => {},
    createElement: (tag: string) => makeEl(tag),
    querySelector: () => null,
    querySelectorAll: () => [],
  }
  const frame = makeEl('iframe') as Record<string, unknown>
  frame.contentDocument = doc
  frame.contentWindow = doc.defaultView
  const container = makeEl('div') as Record<string, unknown>
  container.ownerDocument = {
    createElement: (tag: string) => tag === 'iframe' ? frame : makeEl(tag),
    addEventListener: () => {},
    removeEventListener: () => {},
    defaultView: doc.defaultView,
  }
  frame.ownerDocument = container.ownerDocument

  const renderer = new BrowserMirror2Renderer(container as unknown as HTMLElement, (action, _epoch, onWritten) => new Promise((resolve, reject) => {
    const def: Deferred = {
      action,
      resolve: (v) => { inflight.delete(def); resolve(v ?? { accepted: true }) },
      reject: (e) => { inflight.delete(def); reject(e) },
    }
    inflight.add(def)
    const scrollInFlight = [...inflight].filter(d => d.action.kind === 'scroll_to').length
    if (scrollInFlight > maxScrollInFlight) maxScrollInFlight = scrollInFlight
    sent.push({ action, inFlightAtSend: scrollInFlight })
    onWritten?.()
  }))
  // Seed minimal ready state (same painted surface as paintedRenderer in browser-mirror2.test.ts).
  const internal = renderer as unknown as {
    navigation: { painted: boolean }
    doc: unknown
    sequence: number
    documentId: string
    enqueue: (action: Mirror2Input) => void
  }
  internal.navigation.painted = true
  internal.doc = doc
  internal.sequence = 1
  internal.documentId = 'doc-1'

  const tick = () => new Promise<void>(r => setTimeout(r, 0))
  return {
    renderer,
    enqueue: (action: Mirror2Input) => internal.enqueue(action),
    sent,
    inflight,
    get maxScrollInFlight() { return maxScrollInFlight },
    tick,
  }
}

test('Row 3177 Part B: slow scroll_to keeps at most 1 in flight, coalesces newest, guarantees final position, and lets click preempt', async () => {
  const h = makeRendererHarness()
  try {
    // Prime slow-eval state: kernel reports eval_ms >= netRtt (local / slow page).
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 50 })
    await h.tick()
    ;[...h.inflight][0]!.resolve({ accepted: true, eval_ms: 80 } as { accepted: true })
    await h.tick()
    h.sent.length = 0

    // 1. Send first scroll_to -> goes in flight immediately.
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 100 })
    await h.tick()
    assert.equal(h.sent.length, 1)
    assert.equal((h.sent[0]!.action as { y: number }).y, 100)

    // 2. While slow #1 is still in flight, burst intermediate scroll positions on the same scroller.
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 200 })
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 300 })
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 450 })
    await h.tick()
    await h.tick()
    assert.equal(h.maxScrollInFlight, 1, 'at most 1 scroll_to in flight while page eval is slow')
    assert.equal(h.sent.length, 1, 'intermediate scroll_to stay gated until #1 finishes')

    // 3. Complete slow #1 -> newest final position (y=450) flushes immediately.
    const first = [...h.inflight][0]!
    first.resolve({ accepted: true, eval_ms: 80 } as { accepted: true })
    await h.tick()
    await h.tick()
    assert.equal(h.maxScrollInFlight, 1)
    const sentScrollYs = h.sent.filter(s => s.action.kind === 'scroll_to').map(s => (s.action as { y: number }).y)
    assert.deepEqual(sentScrollYs, [100, 450], 'coalesced intermediate positions dropped; final position guaranteed')

    // 4. While #2 (y=450) is in flight, a click arrives -> wakes pump and sends immediately without waiting on scroll_to reply.
    h.enqueue({ kind: 'click', node_id: 'n2', x: 50, y: 50 })
    await h.tick()
    await h.tick()
    const kinds = h.sent.map(s => s.action.kind)
    assert.ok(kinds.includes('click'), 'non-scroll click wakes pump and sends immediately behind in-flight scroll_to')
    assert.equal(h.maxScrollInFlight, 1, 'never exceeded 1 scroll_to in flight')
  } finally {
    for (const d of [...h.inflight]) d.resolve({ accepted: true })
    h.renderer.close()
  }
})

test('Row 3177 Part B: root and inner scroller take fair oldest-first turns without starving either final position', async () => {
  const h = makeRendererHarness()
  try {
    // Prime slow-eval state.
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 50 })
    await h.tick()
    ;[...h.inflight][0]!.resolve({ accepted: true, eval_ms: 80 } as { accepted: true })
    await h.tick()
    h.sent.length = 0

    // Root scroll starts in flight.
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 100 })
    await h.tick()
    assert.equal(h.sent.length, 1)

    // While root is in flight: inner scroller n5 moves first, then a long flick on root overwrites in place,
    // then inner n5 moves again (overwriting in place ahead of root).
    h.enqueue({ kind: 'scroll_to', node_id: 'n5', x: 0, y: 40 })
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 200 })
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 300 })
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 400 })
    h.enqueue({ kind: 'scroll_to', node_id: 'n5', x: 0, y: 85 })
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 550 })
    await h.tick()
    assert.equal(h.sent.length, 1, 'still only 1 scroll_to in flight')

    // Finish root #1 -> oldest queued scroller (inner n5 at its newest y=85) MUST go next, never starved by root.
    ;[...h.inflight][0]!.resolve({ accepted: true, eval_ms: 80 } as { accepted: true })
    await h.tick()
    await h.tick()
    assert.equal(h.sent.length, 2)
    assert.deepEqual(h.sent[1]!.action, { kind: 'scroll_to', node_id: 'n5', x: 0, y: 85 }, 'inner scroller gets its turn first at newest position')

    // Finish inner n5 -> root at its newest y=550 goes next.
    ;[...h.inflight][0]!.resolve({ accepted: true, eval_ms: 80 } as { accepted: true })
    await h.tick()
    await h.tick()
    assert.equal(h.sent.length, 3)
    assert.deepEqual(h.sent[2]!.action, { kind: 'scroll_to', node_id: null, x: 0, y: 550 }, 'root scroller finishes at its newest final position')
    assert.equal(h.maxScrollInFlight, 1, 'never exceeded 1 scroll_to in flight')
  } finally {
    for (const d of [...h.inflight]) d.resolve({ accepted: true })
    h.renderer.close()
  }
})

test('Row 3177 Part B: first flick, old kernels without eval_ms, and far viewers keep depth 2; slow eval drops to depth 1 without stalling hover move', async () => {
  const h = makeRendererHarness()
  try {
    // 1. First flick after mount/navigation immediately allows depth 2 (never stalls the 2nd step for 150 ms RTT).
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 100 })
    await h.tick()
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 180 })
    await h.tick()
    await h.tick()
    assert.equal(h.maxScrollInFlight, 2, 'first flick after load keeps depth 2 matching main')

    // 2. Old kernel (<= 1144) omits eval_ms: depth stays at 2 (never degrades old kernel + new UI on 150 ms RTT).
    for (const d of [...h.inflight]) d.resolve({ accepted: true })
    await h.tick()
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 220 })
    await h.tick()
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 260 })
    await h.tick()
    await h.tick()
    assert.equal([...h.inflight].filter(d => d.action.kind === 'scroll_to').length, 2, 'missing eval_ms keeps depth 2')

    // 3. Far viewer (simulated 40 ms RTT) with fast 5 ms kernel eval keeps depth 2.
    await new Promise(r => setTimeout(r, 40))
    for (const d of [...h.inflight]) d.resolve({ accepted: true, eval_ms: 5 } as { accepted: true })
    await h.tick()
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 300 })
    await h.tick()
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 340 })
    await h.tick()
    await h.tick()
    assert.equal([...h.inflight].filter(d => d.action.kind === 'scroll_to').length, 2, 'far viewer with fast eval_ms keeps depth 2')

    // 4. Kernel reports slow eval_ms (180 ms >= netRtt): renderer engages 1-in-flight gate.
    for (const d of [...h.inflight]) d.resolve({ accepted: true, eval_ms: 180 } as { accepted: true })
    await h.tick()
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 400 })
    await h.tick()
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 500 })
    await h.tick()
    assert.equal([...h.inflight].filter(d => d.action.kind === 'scroll_to').length, 1, 'slow page eval engages 1-in-flight gate')

    // 5. Hover move behind gated scroll_to wakes pump instead of stalling a full RTT.
    h.enqueue({ kind: 'move', node_id: 'n1', x: 10, y: 20 })
    await h.tick()
    await h.tick()
    assert.ok(h.sent.some(s => s.action.kind === 'move'), 'hover move does not stall behind gated scroll_to')

    // 6. After a document reset (navigation), scrollEvalSlow resets to false so the first flick on the new page keeps depth 2.
    for (const d of [...h.inflight]) d.resolve({ accepted: true, eval_ms: 180 } as { accepted: true })
    await h.tick()
    ;(h.renderer as unknown as { reset: (p: unknown, s: unknown[]) => void }).reset({
      wire: 2, sequence: 2, reset: true, document_id: 'doc-2', css_width: 1280, css_height: 800, device_scale_factor: 1,
      scroll: [0, 0], focused: null, focus_visible: false, page_wheel: false, media_playing: false, selection: null, fragment: null,
      snapshot_complete: true, font_failures: [], nodes: [{ id: 'n1', parent: null, kind: 'document' }],
    }, [])
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 120 })
    await h.tick()
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 240 })
    await h.tick()
    await h.tick()
    assert.equal([...h.inflight].filter(d => d.action.kind === 'scroll_to').length, 2, 'first flick after reset keeps depth 2')
  } finally {
    for (const d of [...h.inflight]) d.resolve({ accepted: true })
    h.renderer.close()
  }
})

test('Row 3177 Part B: holdPendingTyping wakes a parked scroll_to pump immediately', async () => {
  const h = makeRendererHarness()
  try {
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 50 })
    await h.tick()
    ;[...h.inflight][0]!.resolve({ accepted: true, eval_ms: 80 } as { accepted: true })
    await h.tick()
    h.sent.length = 0

    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 100 })
    await h.tick()
    h.enqueue({ kind: 'scroll_to', node_id: null, x: 0, y: 250 })
    await h.tick()
    assert.equal(h.sent.length, 1, 'pump is parked on 1-in-flight scroll_to')
    const internal = h.renderer as unknown as { sending: boolean }
    assert.equal(internal.sending, true)
    h.renderer.holdPendingTyping(() => {})
    await h.tick()
    await h.tick()
    assert.equal(internal.sending, false, 'holdPendingTyping woke and exited the parked pump immediately')
  } finally {
    for (const d of [...h.inflight]) d.resolve({ accepted: true })
    h.renderer.close()
  }
})
