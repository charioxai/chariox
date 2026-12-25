// SPDX-License-Identifier: AGPL-3.0-only
// Row 2406: progressive below-the-fold continuation packets must not force synchronous
// layout (scrollY/offsetHeight) or style recalc (getAnimations) on every chunk, while
// animations, scroll anchoring, mid-fill scrolling, and root scroll updates keep working.
import test from 'node:test'
import assert from 'node:assert/strict'
import { BrowserMirror2Renderer } from './browser-mirror2.js'
import { mirror2AnimationClock } from './browser-mirror2-animations.js'
import type { Mirror2Packet, Mirror2Record } from './browser-mirror2-types.js'

interface FakeAnimation {
  animationName: string
  currentTime: number
  playState: string
  timeline: unknown
  effect: { target: unknown; pseudoElement: string | null; getComputedTiming: () => { endTime: number } }
}

function makeHarness(options: { animations?: FakeAnimation[] } = {}) {
  const timeline = {}
  let scrollX = 0
  let scrollY = 0
  let scrollYReads = 0
  let offsetHeightReads = 0
  let getAnimationsCalls = 0
  const scrollTos: Array<[number, number]> = []
  const animations: FakeAnimation[] = options.animations ?? []

  const makeEl = (tag: string): Record<string, unknown> => {
    const attrs = new Map<string, string>()
    const styleProps = new Map<string, string>()
    const children: Record<string, unknown>[] = []
    const el: Record<string, unknown> = {
      nodeType: 1,
      localName: tag,
      isConnected: true,
      dataset: {},
      attributes: attrs,
      style: {
        setProperty: (k: string, v: string) => { styleProps.set(k, v) },
        removeProperty: (k: string) => { styleProps.delete(k) },
        getPropertyValue: (k: string) => styleProps.get(k) ?? '',
      },
      setAttribute: (k: string, v: string) => { attrs.set(k, v) },
      getAttribute: (k: string) => attrs.get(k) ?? null,
      removeAttribute: (k: string) => { attrs.delete(k) },
      hasAttribute: (k: string) => attrs.has(k),
      addEventListener: () => {},
      removeEventListener: () => {},
      append: (...nodes: Record<string, unknown>[]) => {
        for (const n of nodes) {
          if (n.nodeType === 11 && Array.isArray(n.childNodes)) {
            for (const c of n.childNodes as Record<string, unknown>[]) { children.push(c); c.parentNode = el; c.parentElement = el }
          } else {
            children.push(n); n.parentNode = el; n.parentElement = el
          }
        }
      },
      prepend: (...nodes: Record<string, unknown>[]) => { children.unshift(...nodes) },
      after: () => {},
      appendChild: (n: Record<string, unknown>) => {
        if (n.nodeType === 11 && Array.isArray(n.childNodes)) {
          for (const c of n.childNodes as Record<string, unknown>[]) { children.push(c); c.parentNode = el; c.parentElement = el }
        } else {
          children.push(n); n.parentNode = el; n.parentElement = el
        }
        return n
      },
      insertBefore: (n: Record<string, unknown>) => {
        if (n.nodeType === 11 && Array.isArray(n.childNodes)) {
          for (const c of n.childNodes as Record<string, unknown>[]) { children.push(c); c.parentNode = el; c.parentElement = el }
        } else {
          children.push(n); n.parentNode = el; n.parentElement = el
        }
        return n
      },
      removeChild: (n: Record<string, unknown>) => { const i = children.indexOf(n); if (i >= 0) children.splice(i, 1); return n },
      remove: () => {},
      replaceWith: () => {},
      replaceChildren: (...nodes: Record<string, unknown>[]) => {
        children.length = 0
        for (const n of nodes) {
          if (n.nodeType === 11 && Array.isArray(n.childNodes)) {
            for (const c of n.childNodes as Record<string, unknown>[]) { children.push(c); c.parentNode = el; c.parentElement = el }
          } else {
            children.push(n); n.parentNode = el; n.parentElement = el
          }
        }
      },
      childNodes: children,
      children,
      matches: () => false,
      closest: () => null,
      contains: () => false,
      querySelector: () => null,
      querySelectorAll: () => [],
      clientWidth: 390,
      clientHeight: 800,
      scrollHeight: 800,
      clientTop: 0,
      getClientRects: () => [el.getBoundingClientRect ? (el.getBoundingClientRect as () => unknown)() : { left: 0, top: 0, width: 390, height: 100, right: 390, bottom: 100 }],
      getBoundingClientRect: () => tag === 'head'
        ? { left: 0, top: 0, width: 0, height: 0, right: 0, bottom: 0 }
        : tag === 'body' || tag === 'html'
          ? { left: 0, top: -50, width: 390, height: 1300, right: 390, bottom: 1250 }
          : { left: 0, top: 0, width: 390, height: 800, right: 390, bottom: 800 },
    }
    if (tag === 'html') {
      Object.defineProperty(el, 'offsetHeight', {
        get: () => { offsetHeightReads++; return 12000 },
        configurable: true,
      })
    }
    return el
  }

  const fakeWin: Record<string, unknown> = {
    get scrollX() { return scrollX },
    get scrollY() { scrollYReads++; return scrollY },
    scrollTo: (opts: { left?: number; top?: number } | number, y?: number) => {
      const nx = typeof opts === 'number' ? opts : (opts.left ?? 0)
      const ny = typeof opts === 'number' ? (y ?? 0) : (opts.top ?? 0)
      scrollX = nx
      scrollY = ny
      scrollTos.push([nx, ny])
    },
    addEventListener: () => {},
    removeEventListener: () => {},
    getSelection: () => null,
    innerWidth: 390,
    innerHeight: 800,
    devicePixelRatio: 1,
    SVGElement: class {},
    getComputedStyle: () => ({
      overflowX: 'visible',
      overflowY: 'visible',
      overflowAnchor: 'auto',
      scrollPaddingTop: '0px',
      scrollPaddingBottom: '0px',
      position: 'static',
      display: 'block',
      visibility: 'visible',
    }),
    requestAnimationFrame: (cb: FrameRequestCallback) => { cb(0); return 1 },
    cancelAnimationFrame: () => {},
  }

  const htmlEl = makeEl('html')
  const headEl = makeEl('head')
  const bodyEl = makeEl('body')
  const fakeDoc: Record<string, unknown> = {
    nodeType: 9,
    timeline,
    defaultView: fakeWin,
    documentElement: htmlEl,
    head: headEl,
    body: bodyEl,
    activeElement: null,
    adoptedStyleSheets: [],
    getAnimations: () => { getAnimationsCalls++; return animations },
    createElement: (tag: string) => { const el = makeEl(tag); el.ownerDocument = fakeDoc; return el },
    createTextNode: (text: string) => ({ nodeType: 3, textContent: text }),
    createDocumentFragment: () => {
      const nodes: Record<string, unknown>[] = []
      return {
        nodeType: 11,
        childNodes: nodes,
        appendChild: (n: Record<string, unknown>) => { nodes.push(n); return n },
        append: (...ns: Record<string, unknown>[]) => { nodes.push(...ns) },
      }
    },
    addEventListener: () => {},
    removeEventListener: () => {},
    querySelector: () => null,
    querySelectorAll: () => [],
    createRange: () => ({
      selectNodeContents: () => {},
      getBoundingClientRect: () => ({ left: 0, top: 0, width: 0, height: 0, right: 0, bottom: 0 }),
    }),
  }
  htmlEl.replaceWith = (replacement: Record<string, unknown>) => {
    fakeDoc.documentElement = replacement
    const kids = (replacement.childNodes as Record<string, unknown>[]) ?? []
    fakeDoc.head = kids.find(c => c.localName === 'head') ?? headEl
    fakeDoc.body = kids.find(c => c.localName === 'body') ?? bodyEl
  }
  htmlEl.ownerDocument = fakeDoc
  headEl.ownerDocument = fakeDoc
  bodyEl.ownerDocument = fakeDoc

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
    localRootScrollAt: number
    kernelOwnsScroll: boolean
    wheel: { shift: (doc: unknown, dx: number, dy: number) => void }
    applied: WeakMap<object, [number, number]>
  }
  internal.doc = fakeDoc
  internal.navigation.painted = true

  return {
    renderer,
    internal,
    timeline,
    animations,
    fakeWin,
    fakeDoc,
    scrollTos,
    setScroll: (x: number, y: number) => { scrollX = x; scrollY = y },
    resetCounters: () => { scrollYReads = 0; offsetHeightReads = 0; getAnimationsCalls = 0 },
    counters: () => ({ scrollYReads, offsetHeightReads, getAnimationsCalls }),
  }
}

function basePacket(overrides: Partial<Mirror2Packet> = {}): Mirror2Packet {
  return {
    wire: 2,
    subscription_id: 's1',
    tab_id: 't1',
    generation: 1,
    document_id: 'd1',
    sequence: 1,
    base_sequence: null,
    reset: false,
    snapshot_complete: false,
    snapshot_viewport_complete: true,
    ops: [],
    scroll: [0, 0],
    focused: null,
    selection: null,
    resources: [],
    tiles: [],
    css_width: 390,
    css_height: 800,
    device_scale_factor: 2,
    ...overrides,
  }
}

function initialResetPacket(extraNodes: Mirror2Record[] = [], overrides: Partial<Mirror2Packet> = {}): Mirror2Packet {
  return basePacket({
    reset: true,
    sequence: 1,
    root: 'n1',
    nodes: [
      { id: 'n1', parent: null, kind: 'document' },
      { id: 'n2', parent: 'n1', kind: 'element', tag: 'html', attrs: { [mirror2AnimationClock]: '[]' } },
      { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
      { id: 'n4', parent: 'n2', kind: 'element', tag: 'body' },
      { id: 'n5', parent: 'n4', kind: 'element', tag: 'main' },
      ...extraNodes,
    ],
    ...overrides,
  })
}

test('Row 2406: 146 progressive continuation packets trigger near-zero forced layouts and getAnimations calls', async () => {
  const h = makeHarness()
  await h.renderer.apply(initialResetPacket())
  h.resetCounters()

  const totalChunks = 146
  const childIds: string[] = []
  for (let i = 1; i <= totalChunks; i++) {
    const id = `n${100 + i}`
    childIds.push(id)
    const isLast = i === totalChunks
    await h.renderer.apply(basePacket({
      sequence: i + 1,
      base_sequence: i,
      snapshot_complete: isLast,
      ops: [{
        op: 'children',
        id: 'n5',
        continued: true,
        children: [...childIds],
        nodes: [{ id, parent: 'n5', kind: 'element', tag: 'p' }],
      }],
    }))
    if (i === totalChunks - 1) {
      const mid = h.counters()
      assert.equal(mid.scrollYReads, 0, `expected 0 scrollY reads across first 145 continuation packets, got ${mid.scrollYReads}`)
      assert.equal(mid.offsetHeightReads, 0, `expected 0 offsetHeight reads across first 145 continuation packets, got ${mid.offsetHeightReads}`)
      assert.equal(mid.getAnimationsCalls, 0, `expected 0 getAnimations calls across first 145 continuation packets, got ${mid.getAnimationsCalls}`)
    }
  }

  const c = h.counters()
  assert.ok(c.scrollYReads <= 1 && c.offsetHeightReads === 0 && c.getAnimationsCalls <= 1,
    `expected scrollYReads<=1 offsetHeightReads=0 getAnimationsCalls<=1 across 146 continuation packets, got scrollY=${c.scrollYReads} offsetHeight=${c.offsetHeightReads} getAnimations=${c.getAnimationsCalls}`)
})

test('Row 2406: a page WITH live and finished CSS animations still syncs clocks and ends finished continued animations', async () => {
  const h = makeHarness()
  await h.renderer.apply(initialResetPacket([
    { id: 'n6', parent: 'n3', kind: 'element', tag: 'style', css: '' },
    { id: 'n7', parent: 'n5', kind: 'element', tag: 'div', attrs: { [mirror2AnimationClock]: '[["rise",300]]' } },
  ]))
  const heroEl = h.internal.dom.get('n7') as Record<string, unknown>
  const rise: FakeAnimation = {
    animationName: 'rise',
    currentTime: 0,
    playState: 'running',
    timeline: h.timeline,
    effect: { target: heroEl, pseudoElement: null, getComputedTiming: () => ({ endTime: 1000 }) },
  }
  h.animations.push(rise)

  // A CSS packet arrives while snapshot is still continuing: live clock must sync immediately.
  await h.renderer.apply(basePacket({
    sequence: 2,
    base_sequence: 1,
    snapshot_complete: false,
    ops: [{ op: 'css', id: 'n6', css: '@keyframes rise {}' }],
  }))
  assert.ok(rise.currentTime >= 300, `expected live animation clock >= 300, got ${rise.currentTime}`)

  // A continued element with a finished entrance animation arrives during continuation, then snapshot completes.
  let fade: FakeAnimation | null = null
  const origGetAnims = h.fakeDoc.getAnimations as () => FakeAnimation[]
  h.fakeDoc.getAnimations = () => {
    const lateEl = h.internal.dom.get('n8')
    if (lateEl && !fade) {
      fade = {
        animationName: 'fade',
        currentTime: 0,
        playState: 'running',
        timeline: h.timeline,
        effect: { target: lateEl, pseudoElement: null, getComputedTiming: () => ({ endTime: 800 }) },
      }
      h.animations.push(fade)
    }
    return origGetAnims()
  }

  await h.renderer.apply(basePacket({
    sequence: 3,
    base_sequence: 2,
    snapshot_complete: false,
    ops: [{
      op: 'children',
      id: 'n5',
      continued: true,
      children: ['n7', 'n8'],
      nodes: [{ id: 'n8', parent: 'n5', kind: 'element', tag: 'div' }],
    }],
  }))

  await h.renderer.apply(basePacket({
    sequence: 4,
    base_sequence: 3,
    snapshot_complete: true,
    ops: [],
  }))
  assert.ok(fade, 'expected continued element animation to be observed')
  assert.equal((fade as FakeAnimation).currentTime, 800, 'finished animation on continued element must end once snapshot completes')
})

test('Row 2406: scroll anchoring still shifts when a settled page inserts above the viewport', async () => {
  const h = makeHarness()
  let wheelShiftDy = 0
  h.internal.wheel.shift = (_doc, _dx, dy) => { wheelShiftDy += dy }
  await h.renderer.apply(initialResetPacket([
    { id: 'n9', parent: 'n5', kind: 'element', tag: 'p' },
  ], { snapshot_complete: true, scroll: [0, 500] }))
  assert.deepEqual(h.scrollTos.at(-1), [0, 500])

  // Anchor element n9 sits wholly in view at top=100 inside taller main n5; inserting n10 above it pushes n9 down by +120.
  const mainEl = h.internal.dom.get('n5') as Record<string, unknown>
  const anchorEl = h.internal.dom.get('n9') as Record<string, unknown>
  mainEl.getBoundingClientRect = () => ({ left: 0, top: -50, width: 390, height: 1200, right: 390, bottom: 1150 })
  let shifted = false
  anchorEl.getBoundingClientRect = () => ({ left: 0, top: shifted ? 220 : 100, width: 390, height: 80, right: 390, bottom: shifted ? 300 : 180 })
  for (const method of ['replaceChildren', 'insertBefore', 'append', 'appendChild', 'prepend'] as const) {
    const orig = mainEl[method] as (...args: unknown[]) => unknown
    mainEl[method] = (...args: unknown[]) => { shifted = true; return orig(...args) }
  }

  await h.renderer.apply(basePacket({
    sequence: 2,
    base_sequence: 1,
    snapshot_complete: true,
    scroll: [0, 500],
    ops: [{
      op: 'children',
      id: 'n5',
      children: ['n10', 'n9'],
      nodes: [{ id: 'n10', parent: 'n5', kind: 'element', tag: 'div' }],
    }],
  }))
  assert.equal(wheelShiftDy, 120, 'scroll anchor shift (+120) must be reported to wheel and applied')
  assert.deepEqual(h.internal.applied.get(h.fakeDoc), [0, 620])
})

test('Row 2406: a page scrolled down while still being filled keeps scroll anchoring active', async () => {
  const h = makeHarness()
  let wheelShiftDy = 0
  h.internal.wheel.shift = (_doc, _dx, dy) => { wheelShiftDy += dy }
  await h.renderer.apply(initialResetPacket([
    { id: 'n9', parent: 'n5', kind: 'element', tag: 'p' },
  ], { snapshot_complete: false }))

  // User scrolls down while progressive continuation is still running.
  h.setScroll(0, 400)
  h.internal.localRootScrollAt = performance.now()
  h.internal.kernelOwnsScroll = false

  const mainEl = h.internal.dom.get('n5') as Record<string, unknown>
  const anchorEl = h.internal.dom.get('n9') as Record<string, unknown>
  mainEl.getBoundingClientRect = () => ({ left: 0, top: -50, width: 390, height: 1200, right: 390, bottom: 1150 })
  let shifted = false
  anchorEl.getBoundingClientRect = () => ({ left: 0, top: shifted ? 180 : 100, width: 390, height: 80, right: 390, bottom: shifted ? 260 : 180 })
  for (const method of ['replaceChildren', 'insertBefore', 'append', 'appendChild', 'prepend'] as const) {
    const orig = mainEl[method] as (...args: unknown[]) => unknown
    mainEl[method] = (...args: unknown[]) => { shifted = true; return orig(...args) }
  }

  await h.renderer.apply(basePacket({
    sequence: 2,
    base_sequence: 1,
    snapshot_complete: false,
    scroll: [0, 0],
    ops: [{
      op: 'children',
      id: 'n5',
      continued: true,
      children: ['n11', 'n9'],
      nodes: [{ id: 'n11', parent: 'n5', kind: 'element', tag: 'p' }],
    }],
  }))
  assert.equal(wheelShiftDy, 80, 'mid-fill scroll anchoring must preserve scrolled position')
  assert.deepEqual(h.internal.applied.get(h.fakeDoc), [0, 480])
})

test('Row 2406: a page whose kernel root scroll changes still applies the new root scroll', async () => {
  const h = makeHarness()
  await h.renderer.apply(initialResetPacket([], { snapshot_complete: false, scroll: [0, 0] }))
  h.scrollTos.length = 0

  await h.renderer.apply(basePacket({
    sequence: 2,
    base_sequence: 1,
    snapshot_complete: false,
    scroll: [0, 750],
    ops: [{
      op: 'children',
      id: 'n5',
      continued: true,
      children: ['n11'],
      nodes: [{ id: 'n11', parent: 'n5', kind: 'element', tag: 'p' }],
    }],
  }))
  assert.deepEqual(h.scrollTos.at(-1), [0, 750], 'kernel root scroll change must scroll the mirror window')
  assert.deepEqual(h.internal.applied.get(h.fakeDoc), [0, 750])
})
