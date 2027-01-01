// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { JSDOM } from 'jsdom'
import { BrowserMirror2Renderer, type Mirror2Packet, type Mirror2Record } from './browser-mirror2.js'

const tick = () => new Promise<void>(resolve => setTimeout(resolve, 25))

function withDom(run: (ctx: {
  dom: JSDOM
  container: HTMLElement
  sent: Array<{ action: Record<string, unknown>; epoch: { sequence: number; document_id: string } }>
  renderer: BrowserMirror2Renderer
}) => Promise<void>): Promise<void> {
  const dom = new JSDOM('<!doctype html><html><body><div id="host"></div></body></html>', {
    url: 'https://viewer.test/',
    pretendToBeVisual: true,
  })
  const prev = {
    window: globalThis.window,
    document: globalThis.document,
    Node: globalThis.Node,
    Element: globalThis.Element,
    HTMLElement: globalThis.HTMLElement,
    Event: globalThis.Event,
    CustomEvent: globalThis.CustomEvent,
    WheelEvent: globalThis.WheelEvent,
    KeyboardEvent: globalThis.KeyboardEvent,
    requestAnimationFrame: globalThis.requestAnimationFrame,
    cancelAnimationFrame: globalThis.cancelAnimationFrame,
    CSS: globalThis.CSS,
  }
  const rafTimers = new Set<ReturnType<typeof setTimeout>>()
  Object.assign(globalThis, {
    window: dom.window,
    document: dom.window.document,
    Node: dom.window.Node,
    Element: dom.window.Element,
    HTMLElement: dom.window.HTMLElement,
    Event: dom.window.Event,
    CustomEvent: dom.window.CustomEvent,
    WheelEvent: dom.window.WheelEvent,
    KeyboardEvent: dom.window.KeyboardEvent,
    requestAnimationFrame: (fn: FrameRequestCallback) => {
      const id = setTimeout(() => { rafTimers.delete(id); fn(performance.now()) }, 4)
      rafTimers.add(id)
      return id as unknown as number
    },
    cancelAnimationFrame: (id: number) => {
      rafTimers.delete(id as unknown as ReturnType<typeof setTimeout>)
      clearTimeout(id)
    },
    CSS: { supports: () => false },
  })
  const patchFrame = (frame: HTMLIFrameElement) => {
    const win = frame.contentWindow as (Window & { Document?: { prototype?: Record<string, unknown> }; Range?: { prototype?: Record<string, unknown> } }) | null
    const docProto = win?.Document?.prototype
    if (docProto) {
      if (typeof docProto.getAnimations !== 'function') docProto.getAnimations = () => []
      if (typeof docProto.elementFromPoint !== 'function') docProto.elementFromPoint = function (this: Document) { return this.querySelector('#article') ?? this.querySelector('#logo') ?? this.querySelector('#map') ?? this.querySelector('#moving') ?? this.body }
      if (typeof docProto.elementsFromPoint !== 'function') docProto.elementsFromPoint = function (this: Document) { const el = this.querySelector('#article') ?? this.querySelector('#logo') ?? this.querySelector('#map') ?? this.querySelector('#moving') ?? this.body; return el ? [el] : [] }
    }
    const rangeProto = win?.Range?.prototype
    if (rangeProto && typeof rangeProto.getBoundingClientRect !== 'function') {
      rangeProto.getBoundingClientRect = () => ({ left: 0, top: 0, right: 100, bottom: 20, width: 100, height: 20, x: 0, y: 0, toJSON() {} })
    }
    if (win) {
      let sx = 0, sy = 0
      Object.defineProperty(win, 'scrollX', { configurable: true, get: () => sx })
      Object.defineProperty(win, 'scrollY', { configurable: true, get: () => sy })
      Object.defineProperty(win, 'innerWidth', { configurable: true, get: () => 800 })
      Object.defineProperty(win, 'innerHeight', { configurable: true, get: () => 600 })
      win.scrollTo = ((a: unknown, b?: unknown) => {
        if (typeof a === 'object' && a !== null) {
          const o = a as { left?: number; top?: number }
          if (typeof o.left === 'number') sx = Math.max(0, o.left)
          if (typeof o.top === 'number') sy = Math.max(0, o.top)
        } else {
          if (typeof a === 'number') sx = Math.max(0, a)
          if (typeof b === 'number') sy = Math.max(0, b)
        }
        const doc = win.document
        if (doc?.documentElement) {
          doc.documentElement.scrollLeft = sx
          doc.documentElement.scrollTop = sy
        }
      }) as typeof win.scrollTo
    }
  }
  const origAppend = dom.window.Node.prototype.appendChild
  dom.window.Node.prototype.appendChild = function <T extends Node>(child: T): T {
    const res = origAppend.call(this, child) as T
    if ((child as unknown as Element)?.tagName === 'IFRAME') patchFrame(child as unknown as HTMLIFrameElement)
    return res
  }
  const origElemAppend = dom.window.Element.prototype.append
  dom.window.Element.prototype.append = function (...nodes: (string | Node)[]): void {
    origElemAppend.apply(this, nodes)
    for (const node of nodes) if ((node as unknown as Element)?.tagName === 'IFRAME') patchFrame(node as unknown as HTMLIFrameElement)
  }
  const container = dom.window.document.getElementById('host') as HTMLElement
  const sent: Array<{ action: Record<string, unknown>; epoch: { sequence: number; document_id: string } }> = []
  const renderer = new BrowserMirror2Renderer(container, async (action, epoch) => {
    sent.push({ action: action as unknown as Record<string, unknown>, epoch })
    return {}
  })
  return (async () => {
    try {
      await renderer.ready()
      patchFrame(renderer.frame)
      await run({ dom, container, sent, renderer })
    } finally {
      dom.window.Node.prototype.appendChild = origAppend
      dom.window.Element.prototype.append = origElemAppend
      await renderer.close()
      for (const id of rafTimers) clearTimeout(id)
      rafTimers.clear()
      await new Promise(resolve => setTimeout(resolve, 20))
      Object.assign(globalThis, prev)
      dom.window.close()
    }
  })()
}

function makePacket(documentId: string, nodes: Mirror2Record[], opts?: { pageWheel?: boolean }): Mirror2Packet {
  return {
    wire: 2,
    subscription_id: 'sub-1',
    tab_id: 'tab-1',
    generation: 1,
    document_id: documentId,
    url: `https://example.test/${documentId}`,
    sequence: 1,
    base_sequence: null,
    reset: true,
    snapshot_complete: true,
    snapshot_viewport_complete: true,
    css_width: 800,
    css_height: 600,
    device_scale_factor: 1,
    scroll: [0, 0],
    focused: null,
    focus_visible: false,
    selection: null,
    page_wheel: opts?.pageWheel ?? false,
    media_playing: false,
    resources: [],
    tiles: [],
    root: 'n1',
    nodes,
  }
}

function rect(left: number, top: number, width: number, height: number): DOMRect {
  return {
    left, top, width, height,
    right: left + width, bottom: top + height,
    x: left, y: top,
    toJSON() { return {} },
  } as DOMRect
}

function setBox(el: Element, r: DOMRect, metrics?: { clientHeight?: number; scrollHeight?: number; clientWidth?: number; scrollWidth?: number }): void {
  el.getBoundingClientRect = () => r
  if (metrics?.clientHeight !== undefined) Object.defineProperty(el, 'clientHeight', { configurable: true, get: () => metrics.clientHeight })
  if (metrics?.scrollHeight !== undefined) Object.defineProperty(el, 'scrollHeight', { configurable: true, get: () => metrics.scrollHeight })
  if (metrics?.clientWidth !== undefined) Object.defineProperty(el, 'clientWidth', { configurable: true, get: () => metrics.clientWidth })
  if (metrics?.scrollWidth !== undefined) Object.defineProperty(el, 'scrollWidth', { configurable: true, get: () => metrics.scrollWidth })
  ;(el as HTMLElement).scrollTo = ((opts?: ScrollToOptions | number, y?: number) => {
    const left = typeof opts === 'number' ? opts : (opts?.left ?? el.scrollLeft)
    const top = typeof opts === 'number' ? (y ?? el.scrollTop) : (opts?.top ?? el.scrollTop)
    const maxX = Math.max(0, (metrics?.scrollWidth ?? 0) - (metrics?.clientWidth ?? 0))
    const maxY = Math.max(0, (metrics?.scrollHeight ?? 0) - (metrics?.clientHeight ?? 0))
    el.scrollLeft = Math.max(0, Math.min(maxX, left))
    el.scrollTop = Math.max(0, Math.min(maxY, top))
  }) as HTMLElement['scrollTo']
}

test('Row 2652/3121: moving off a map onto a scrollable list or page within 100 ms scrolls locally without forwarding', () => withDom(async ({ dom, sent, renderer }) => {
  await renderer.apply(makePacket('doc-map-list', [
    { id: 'n1', parent: null, kind: 'document' },
    { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
    { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
    { id: 'n4', parent: 'n2', kind: 'element', tag: 'body' },
    { id: 'n5', parent: 'n4', kind: 'element', tag: 'div', attrs: { id: 'map', 'chariox-wheel': '1' } },
    { id: 'n6', parent: 'n4', kind: 'element', tag: 'div', attrs: { id: 'list', style: 'overflow-y:auto;height:400px' } },
    { id: 'n7', parent: 'n4', kind: 'element', tag: 'div', attrs: { id: 'article', style: 'height:2400px' } },
    { id: 'n8', parent: 'n7', kind: 'text', text: 'Article content' },
  ]))
  renderer.setInteractive(true)
  const doc = renderer.frame.contentDocument!
  Object.defineProperty(doc, 'scrollingElement', { configurable: true, get: () => doc.documentElement })
  const win = renderer.frame.contentWindow!
  const mapEl = doc.getElementById('map')!
  const listEl = doc.getElementById('list')!
  const articleEl = doc.getElementById('article')!
  setBox(doc.documentElement, rect(0, 0, 800, 3000), { clientHeight: 600, scrollHeight: 3000, clientWidth: 800, scrollWidth: 800 })
  setBox(doc.body, rect(0, 0, 800, 3000), { clientHeight: 600, scrollHeight: 3000, clientWidth: 800, scrollWidth: 800 })
  setBox(mapEl, rect(0, 0, 300, 400), { clientHeight: 400, scrollHeight: 400, clientWidth: 300, scrollWidth: 300 })
  setBox(listEl, rect(320, 0, 400, 400), { clientHeight: 400, scrollHeight: 2000, clientWidth: 400, scrollWidth: 400 })
  setBox(articleEl, rect(0, 420, 800, 2400), { clientHeight: 2400, scrollHeight: 2400, clientWidth: 800, scrollWidth: 800 })

  // 1. One wheel step over the map forwards to the kernel and starts kernelWheelGesture at (100, 100).
  mapEl.dispatchEvent(new dom.window.WheelEvent('wheel', { clientX: 100, clientY: 100, deltaY: 100, bubbles: true, cancelable: true }))
  await tick()
  assert.equal(sent.filter(e => e.action.kind === 'scroll').length, 1, 'first wheel on map must forward once')

  // 2. Within 100 ms, pointer moves onto the locally scrollable list beside the map: all 10 steps stay local, 0 forwarded.
  sent.length = 0
  for (let i = 0; i < 10; i++) {
    listEl.dispatchEvent(new dom.window.WheelEvent('wheel', { clientX: 450, clientY: 120, deltaY: 80, bubbles: true, cancelable: true }))
  }
  await tick()
  assert.equal(sent.filter(e => e.action.kind === 'scroll').length, 0, 'wheel over scrollable list after map must never forward')
  assert.ok(listEl.scrollTop > 0, `scrollable list must scroll locally, got scrollTop=${listEl.scrollTop}`)

  // 3. Repeat: one step over the map, then within 100 ms move onto the scrollable page itself: all 10 steps stay local.
  sent.length = 0
  mapEl.dispatchEvent(new dom.window.WheelEvent('wheel', { clientX: 100, clientY: 100, deltaY: 100, bubbles: true, cancelable: true }))
  await tick()
  assert.equal(sent.filter(e => e.action.kind === 'scroll').length, 1)
  sent.length = 0
  for (let i = 0; i < 10; i++) {
    articleEl.dispatchEvent(new dom.window.WheelEvent('wheel', { clientX: 400, clientY: 500, deltaY: 80, bubbles: true, cancelable: true }))
  }
  await tick()
  assert.equal(sent.filter(e => e.action.kind === 'scroll').length, 0, 'wheel over scrollable page after map must never forward')
  assert.ok(win.scrollY > 0 || doc.documentElement.scrollTop > 0, 'page must scroll locally')
}))

test('Row 2652: pointer resting on a moving chariox-wheel strip keeps every step forwarded without losing notches', () => withDom(async ({ dom, sent, renderer }) => {
  await renderer.apply(makePacket('doc-strip', [
    { id: 'n1', parent: null, kind: 'document' },
    { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
    { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
    { id: 'n4', parent: 'n2', kind: 'element', tag: 'body' },
    { id: 'n5', parent: 'n4', kind: 'element', tag: 'div', attrs: { id: 'strip', 'chariox-wheel': '1' } },
    { id: 'n6', parent: 'n5', kind: 'element', tag: 'div', attrs: { id: 'track', style: 'transform: translateX(-120px)' } },
    { id: 'n7', parent: 'n6', kind: 'element', tag: 'div', attrs: { id: 'logo' } },
    { id: 'n8', parent: 'n7', kind: 'text', text: 'Logo' },
  ]))
  renderer.setInteractive(true)
  const doc = renderer.frame.contentDocument!
  const stripEl = doc.getElementById('strip')!
  const trackEl = doc.getElementById('track')!
  const logoEl = doc.getElementById('logo')!
  setBox(doc.documentElement, rect(0, 0, 800, 2400), { clientHeight: 600, scrollHeight: 2400, clientWidth: 800, scrollWidth: 800 })
  setBox(doc.body, rect(0, 0, 800, 2400), { clientHeight: 600, scrollHeight: 2400, clientWidth: 800, scrollWidth: 800 })
  setBox(stripEl, rect(0, 200, 800, 80))
  setBox(trackEl, rect(-120, 210, 1600, 60))
  setBox(logoEl, rect(280, 210, 120, 60))

  // Pointer stays at (320, 240) across 6 wheel ticks while the moving logo slides underneath.
  for (let i = 0; i < 6; i++) {
    logoEl.dispatchEvent(new dom.window.WheelEvent('wheel', { clientX: 320 + (i % 2), clientY: 240, deltaY: 120, bubbles: true, cancelable: true }))
  }
  await tick()
  const scrolls = sent.filter(e => e.action.kind === 'scroll')
  const totalDy = scrolls.reduce((sum, e) => sum + Number(e.action.delta_y ?? 0), 0)
  assert.equal(totalDy, 720, `all 6 x 120 px wheel steps on the resting pointer must arrive without losing notches, got ${totalDy}`)
  assert.ok(scrolls.every(e => e.action.node_id === 'n5'), 'all steps must aim at stationary strip container n5')
}))

test('Row 2652/3121: fractional 0.4 px trackpad steps on an unscrollable map without chariox-wheel accumulate across step 1 and step 2', () => withDom(async ({ dom, sent, renderer }) => {
  await renderer.apply(makePacket('doc-unmarked-map', [
    { id: 'n1', parent: null, kind: 'document' },
    { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
    { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
    { id: 'n4', parent: 'n2', kind: 'element', tag: 'body' },
    { id: 'n5', parent: 'n4', kind: 'element', tag: 'div', attrs: { id: 'map' } },
    { id: 'n6', parent: 'n5', kind: 'text', text: 'Map' },
  ]))
  renderer.setInteractive(true)
  const doc = renderer.frame.contentDocument!
  Object.defineProperty(doc, 'scrollingElement', { configurable: true, get: () => doc.documentElement })
  const mapEl = doc.getElementById('map')!
  setBox(doc.documentElement, rect(0, 0, 800, 600), { clientHeight: 600, scrollHeight: 600, clientWidth: 800, scrollWidth: 800 })
  setBox(doc.body, rect(0, 0, 800, 600), { clientHeight: 600, scrollHeight: 600, clientWidth: 800, scrollWidth: 800 })
  setBox(mapEl, rect(0, 0, 800, 600), { clientHeight: 600, scrollHeight: 600, clientWidth: 800, scrollWidth: 800 })

  // 10 trackpad ticks of 0.4 px = 4 px total; step 1 and step 2 must keep the same target so 0.4 px remainder is never dropped.
  for (let i = 0; i < 10; i++) {
    mapEl.dispatchEvent(new dom.window.WheelEvent('wheel', { clientX: 300, clientY: 250, deltaMode: 0, deltaX: 0, deltaY: 0.4, bubbles: true, cancelable: true }))
  }
  await tick()
  const scrolls = sent.filter(e => e.action.kind === 'scroll')
  const totalDy = scrolls.reduce((sum, e) => sum + Number(e.action.delta_y ?? 0), 0)
  assert.equal(totalDy, 4, `10 x 0.4 px trackpad steps must sum to 4 px without dropping step-1 remainder, got ${totalDy}`)
  assert.ok(scrolls.every(e => e.action.node_id === 'n5'), `all steps must target map n5 consistently, got ${JSON.stringify(scrolls.map(s => s.action.node_id))}`)
}))

test('Row 2652: copy scrolled 600 px ahead over a moving strip sends viewport point, not copy-scroll-shifted document offset', () => withDom(async ({ dom, sent, renderer }) => {
  await renderer.apply(makePacket('doc-ahead', [
    { id: 'n1', parent: null, kind: 'document' },
    { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
    { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
    { id: 'n4', parent: 'n2', kind: 'element', tag: 'body' },
    { id: 'n5', parent: 'n4', kind: 'element', tag: 'div', attrs: { id: 'moving', style: 'transform: translateX(-40px)' } },
    { id: 'n6', parent: 'n5', kind: 'text', text: 'Moving strip' },
  ], { pageWheel: true }))
  renderer.setInteractive(true)
  const doc = renderer.frame.contentDocument!
  const win = renderer.frame.contentWindow!
  const movingEl = doc.getElementById('moving')!
  // Copy is scrolled 600 px ahead of the real page (which is still at scrollY = 0).
  win.scrollTo(0, 600)
  setBox(doc.documentElement, rect(0, -600, 800, 2400), { clientHeight: 600, scrollHeight: 2400, clientWidth: 800, scrollWidth: 800 })
  setBox(doc.body, rect(0, -600, 800, 2400), { clientHeight: 600, scrollHeight: 2400, clientWidth: 800, scrollWidth: 800 })
  setBox(movingEl, rect(-40, 150, 1200, 120))

  movingEl.dispatchEvent(new dom.window.WheelEvent('wheel', { clientX: 220, clientY: 190, deltaY: 120, bubbles: true, cancelable: true }))
  await tick()
  const scroll = sent.find(e => e.action.kind === 'scroll')
  assert.ok(scroll, 'wheel over moving strip must forward')
  assert.equal(scroll.action.node_id, 'n4', 'nearest stationary ancestor above moving strip is body n4')
  assert.equal(scroll.action.x, 220, 'root wheel target must send viewport clientX')
  assert.equal(scroll.action.y, 190, 'root wheel target must send viewport clientY (190), not copy-scrolled document y (790)')
}))
