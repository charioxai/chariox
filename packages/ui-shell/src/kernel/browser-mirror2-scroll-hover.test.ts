// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { BrowserMirror2Renderer } from './browser-mirror2.js'

const pause = (ms: number) => new Promise(resolve => setTimeout(resolve, ms))

function makeHoverEnv(latency = 0) {
  const iframe: Record<string, unknown> = {
    setAttribute: () => {},
    addEventListener: () => {},
    style: {},
    dataset: {},
    inert: false,
    isConnected: true,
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
    navigation: { painted: boolean }
    bind(doc: unknown): void
    doc: unknown
    documentId: string
    records: Map<string, Record<string, unknown>>
    ids: WeakMap<Node, string>
    interactive: boolean
    scrollTargets: Set<Node>
    flushScrollTargets(opts?: { rehover?: boolean }): void
  }
  internal.navigation.painted = true
  internal.interactive = true
  internal.documentId = 'd1'

  const docListeners = new Map<string, Array<(e: unknown) => void>>()
  let scrollY = 0
  let hitAtPoint: unknown = null
  const makeEl = (id: string, kind: 'element' | 'mask' = 'element', rect = { left: 10, top: 20, width: 200, height: 100 }) => {
    const el: Record<string, unknown> = {
      nodeType: 1,
      localName: 'div',
      isConnected: true,
      parentElement: null,
      assignedSlot: null,
      scrollLeft: 0,
      scrollTop: 0,
      scrollHeight: 2000,
      clientHeight: 600,
      scrollWidth: 800,
      clientWidth: 800,
      getBoundingClientRect: () => rect,
      getAttribute: () => null,
      getRootNode: () => doc,
      ownerDocument: doc,
      matches: () => false,
    }
    internal.records.set(id, { id, kind, tag: 'div' })
    internal.ids.set(el as unknown as Node, id)
    return el
  }

  const docEl = {
    nodeType: 1,
    localName: 'html',
    isConnected: true,
    parentElement: null,
    assignedSlot: null,
    scrollLeft: 0,
    get scrollTop() { return scrollY },
    set scrollTop(v: number) { scrollY = v },
    scrollHeight: 3000,
    clientHeight: 600,
    scrollWidth: 800,
    clientWidth: 800,
    scrollTo: ({ top }: { top?: number }) => { if (typeof top === 'number') scrollY = top },
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 800, height: 3000 }),
    getRootNode: () => doc,
    matches: () => false,
  }
  const view = {
    frameElement: iframe,
    innerHeight: 600,
    innerWidth: 800,
    get scrollX() { return 0 },
    get scrollY() { return scrollY },
    scrollTo: (_x: number, y?: number) => { if (typeof y === 'number') scrollY = y },
    getComputedStyle: () => ({ overflowY: 'auto', overflowX: 'visible' }),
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
  }
  ;(docEl as Record<string, unknown>).ownerDocument = doc
  internal.doc = doc
  internal.bind(doc)

  const emit = (type: string, event: Record<string, unknown>) => {
    for (const fn of docListeners.get(type) ?? []) fn(event)
  }
  return {
    renderer,
    internal,
    doc,
    sent,
    makeEl,
    emit,
    setScrollY: (y: number) => { scrollY = y },
    setHitAtPoint: (el: unknown) => { hitAtPoint = el },
  }
}

test('Row 2564: pointerover flushes pending scrollTargets before enqueuing hover move', async () => {
  const { internal, doc, sent, makeEl, emit, setScrollY } = makeHoverEnv()
  const card = makeEl('n10', 'element', { left: 100, top: 50, width: 300, height: 200 })
  setScrollY(400)
  internal.scrollTargets.add(doc as unknown as Node)

  emit('pointerover', {
    target: card,
    composedPath: () => [card],
    clientX: 150,
    clientY: 90,
    buttons: 0,
    pointerType: 'mouse',
    pointerId: 1,
  })
  await pause(30)
  assert.deepEqual(sent.map(a => a.kind), ['scroll_to', 'move'], `expected scroll_to before move, got ${JSON.stringify(sent)}`)
  assert.equal(sent[0]!.y, 400)
  assert.deepEqual(sent[1], { kind: 'move', node_id: 'n10', x: 50, y: 40 })
})

test('Row 2564: wheel scrolling without prior pointermove re-hit-tests at wheel point after scroll_to and respects mouseleave and masks', async () => {
  const { internal, doc, sent, makeEl, emit, setScrollY, setHitAtPoint } = makeHoverEnv()
  const beforeCard = makeEl('n1', 'element', { left: 0, top: 0, width: 400, height: 300 })
  const afterCard = makeEl('n2', 'element', { left: 20, top: 40, width: 400, height: 300 })
  const maskEl = makeEl('n3', 'mask', { left: 20, top: 40, width: 400, height: 300 })

  // Wheel directly without any prior pointermove.
  setHitAtPoint(afterCard)
  emit('wheel', {
    target: beforeCard,
    composedPath: () => [beforeCard],
    clientX: 120,
    clientY: 140,
    deltaX: 0,
    deltaY: 300,
    deltaMode: 0,
    buttons: 0,
    ctrlKey: false,
    shiftKey: false,
    preventDefault: () => {},
  })
  setScrollY(300)
  internal.scrollTargets.add(doc as unknown as Node)
  internal.flushScrollTargets()
  await pause(120)
  assert.deepEqual(sent.map(a => a.kind), ['scroll_to', 'move'], `wheel without prior pointermove must queue move after scroll_to: ${JSON.stringify(sent)}`)
  assert.deepEqual(sent[1], { kind: 'move', node_id: 'n2', x: 100, y: 100 })

  // Mask under hover point must NOT emit move.
  sent.length = 0
  setHitAtPoint(maskEl)
  setScrollY(500)
  internal.scrollTargets.add(doc as unknown as Node)
  internal.flushScrollTargets()
  await pause(120)
  assert.deepEqual(sent.map(a => a.kind), ['scroll_to'], 'mask under pointer must not receive hover move')

  // After mouseleave, subsequent scroll does NOT re-hover.
  sent.length = 0
  setHitAtPoint(afterCard)
  emit('mouseleave', { target: doc, buttons: 0 })
  await pause(20)
  sent.length = 0
  setScrollY(700)
  internal.scrollTargets.add(doc as unknown as Node)
  internal.flushScrollTargets()
  await pause(120)
  assert.deepEqual(sent.map(a => a.kind), ['scroll_to'], 'scroll after mouseleave must not re-hover')
})

test('Row 2564 settle: continuous wheel scrolling with an already-reported pointer emits zero move actions during N scroll flushes and pointerover events', async () => {
  const { internal, doc, sent, makeEl, emit, setScrollY, setHitAtPoint } = makeHoverEnv()
  const card1 = makeEl('n1', 'element', { left: 0, top: 0, width: 400, height: 300 })
  const card2 = makeEl('n2', 'element', { left: 0, top: 0, width: 400, height: 300 })

  // Initial real pointermove establishes the resting pointer on the kernel.
  emit('pointermove', {
    target: card1,
    composedPath: () => [card1],
    clientX: 120,
    clientY: 140,
    buttons: 0,
    pointerType: 'mouse',
    pointerId: 1,
  })
  await pause(25)
  assert.deepEqual(sent.map(a => a.kind), ['move'], 'initial pointermove reports pointer once')
  sent.length = 0

  // N = 8 consecutive wheel + flush + pointerover steps emit ONLY scroll_to, zero hover moves.
  setHitAtPoint(card2)
  for (let i = 1; i <= 8; i++) {
    emit('wheel', {
      target: card1,
      composedPath: () => [card1],
      clientX: 120,
      clientY: 140,
      deltaX: 0,
      deltaY: 40,
      deltaMode: 0,
      buttons: 0,
      ctrlKey: false,
      shiftKey: false,
      preventDefault: () => {},
    })
    setScrollY(i * 40)
    internal.scrollTargets.add(doc as unknown as Node)
    internal.flushScrollTargets()
    emit('pointerover', {
      target: card2,
      composedPath: () => [card2],
      clientX: 120,
      clientY: 140,
      buttons: 0,
      pointerType: 'mouse',
      pointerId: 1,
    })
    await pause(15)
  }
  await pause(30)
  assert.equal(sent.length, 8, `expected only 8 scroll_to actions during continuous scroll, got ${JSON.stringify(sent)}`)
  assert.ok(sent.every(a => a.kind === 'scroll_to'), `expected zero move actions during scroll, got ${JSON.stringify(sent.map(a => a.kind))}`)
})

for (const latency of [0, 60, 120]) {
  test(`Row 2564 settle: a 1 px pointer move in mid-scroll ends at the pointer's place on the scrolled page (reply after ${latency} ms)`, async () => {
    const { internal, doc, sent, makeEl, emit, setScrollY, setHitAtPoint } = makeHoverEnv(latency)
    const ROW = 60
    let scroll = 0, y = 140
    const rows = Array.from({ length: 30 }, (_, i) => makeEl(`r${i}`, 'element', { left: 0, width: 400, height: ROW, get top() { return i * ROW - scroll } }))
    const row = () => rows[Math.floor((scroll + y) / ROW)]!
    const event = () => ({ target: row(), composedPath: () => [row()], clientX: 120, clientY: y, buttons: 0, pointerType: 'mouse', pointerId: 1 })
    emit('pointermove', event())
    await pause(40 + latency)
    sent.length = 0
    let during = 0
    for (let i = 0; i < 12; i++) {
      if (i % 4 === 0) emit('wheel', { ...event(), deltaX: 0, deltaY: 100, deltaMode: 0, ctrlKey: false, shiftKey: false, preventDefault: () => {} })
      if (i === 5) { y += 1; emit('pointermove', event()) }
      scroll += 23
      setScrollY(scroll); setHitAtPoint(row())
      ;(internal as unknown as { recordLocalScroll(target: unknown, now: [number, number], wheel: boolean): void }).recordLocalScroll(doc, [0, scroll], true)
      internal.flushScrollTargets()
      emit('pointerover', event())
      await pause(15)
      during = sent.filter(a => a.kind === 'move').length
    }
    await pause(150 + latency * 3)
    assert.equal(during, 0, 'no hover move while the page scrolls')
    const at = sent.findIndex(a => a.kind === 'move')
    assert.equal(sent.filter(a => a.kind === 'move').length, 1, `one move after the scroll: ${JSON.stringify(sent)}`)
    assert.equal(at, sent.length - 1, 'the move follows the last scroll position')
    assert.equal(sent[at - 1]!.y, scroll)
    const { node_id, y: offsetY } = sent[at] as { node_id: string; y: number }
    assert.equal(Number(node_id.slice(1)) * ROW - scroll + offsetY, y, 'the reported place is where the pointer rests')
  })
}

test('Row 2564: a pointer resting over a new page sends no hover move on synthetic pointerover, while real pointermove or wheel works', async () => {
  const { internal, doc, sent, makeEl, emit, setScrollY, setHitAtPoint } = makeHoverEnv()
  const card = makeEl('n10', 'element', { left: 10, top: 20, width: 300, height: 200 })

  // Fresh document mounted under a resting pointer: Chrome fires pointerover with no pointermove or scroll.
  emit('pointerover', {
    target: card,
    composedPath: () => [card],
    clientX: 120,
    clientY: 140,
    buttons: 0,
    pointerType: 'mouse',
    pointerId: 1,
  })
  await pause(40)
  assert.equal(sent.length, 0, `synthetic pointerover on a fresh document must not emit move: ${JSON.stringify(sent)}`)

  // Once the user wheels over the new page (still without pointermove), hover reports after scroll settles.
  setHitAtPoint(card)
  emit('wheel', {
    target: card,
    composedPath: () => [card],
    clientX: 120,
    clientY: 140,
    deltaX: 0,
    deltaY: 100,
    deltaMode: 0,
    buttons: 0,
    ctrlKey: false,
    shiftKey: false,
    preventDefault: () => {},
  })
  setScrollY(100)
  internal.scrollTargets.add(doc as unknown as Node)
  internal.flushScrollTargets()
  await pause(120)
  assert.deepEqual(sent.map(a => a.kind), ['scroll_to', 'move'], `wheel on the new page must still refresh hover: ${JSON.stringify(sent)}`)
  assert.deepEqual(sent[1], { kind: 'move', node_id: 'n10', x: 110, y: 120 })
})

test('Row 2564: a pending old-document hover move is dropped once the document changes, while a same-document document stays live', async () => {
  const { internal, doc, sent, makeEl, emit, setHitAtPoint } = makeHoverEnv()
  const card = makeEl('n1', 'element', { left: 0, top: 0, width: 300, height: 200 })
  setHitAtPoint(card)

  // Queue a hover move on doc1, then swap internal.doc to a new document (simulating held old iframe during navigation).
  emit('pointermove', {
    target: card,
    composedPath: () => [card],
    clientX: 80,
    clientY: 60,
    buttons: 0,
    pointerType: 'mouse',
    pointerId: 1,
  })
  const newDoc = { nodeType: 9, defaultView: { frameElement: null } }
  internal.doc = newDoc
  internal.documentId = 'd2'
  await pause(40)
  assert.equal(sent.length, 0, `pending move from a replaced document must never fire on the new document: ${JSON.stringify(sent)}`)
})
