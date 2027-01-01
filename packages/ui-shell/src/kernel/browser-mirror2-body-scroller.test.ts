// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { JSDOM } from 'jsdom'
import { BrowserMirror2Renderer, type Mirror2Packet } from './browser-mirror2.js'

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
    PointerEvent: (globalThis as Record<string, unknown>).PointerEvent,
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
      if (typeof docProto.elementFromPoint !== 'function') docProto.elementFromPoint = function (this: Document) { return this.querySelector('main') ?? this.body }
      if (typeof docProto.elementsFromPoint !== 'function') docProto.elementsFromPoint = function (this: Document) { const el = this.querySelector('main') ?? this.body; return el ? [el] : [] }
    }
    const rangeProto = win?.Range?.prototype
    if (rangeProto && typeof rangeProto.getBoundingClientRect !== 'function') {
      rangeProto.getBoundingClientRect = () => ({ left: 0, top: 0, right: 100, bottom: 20, width: 100, height: 20, x: 0, y: 0, toJSON() {} })
    }
    if (win) win.scrollTo = (() => {}) as typeof win.scrollTo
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

function bodyScrollerPacket(sequence: number, bodyScrollY = 0, documentId = 'doc-1'): Mirror2Packet {
  return {
    wire: 2,
    subscription_id: 'sub-1',
    tab_id: 'tab-1',
    generation: 1,
    document_id: documentId,
    url: 'https://body-scroll.example/',
    sequence,
    base_sequence: null,
    reset: true,
    snapshot_complete: true,
    snapshot_viewport_complete: true,
    css_width: 1280,
    css_height: 634,
    device_scale_factor: 1,
    scroll: [0, 0],
    focused: null,
    focus_visible: false,
    selection: null,
    page_wheel: false,
    media_playing: false,
    resources: [],
    tiles: [],
    root: 'n1',
    nodes: [
      { id: 'n1', parent: null, kind: 'document' },
      { id: 'n2', parent: 'n1', kind: 'element', tag: 'html', attrs: { style: 'overflow-x:hidden;overflow-y:hidden;height:634px' } },
      { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
      { id: 'n4', parent: 'n2', kind: 'element', tag: 'body', attrs: { style: 'overflow-x:hidden;overflow-y:auto;height:634px' }, scroll: [0, bodyScrollY] },
      { id: 'n5', parent: 'n4', kind: 'element', tag: 'header', attrs: { style: 'position:fixed;top:0;left:0;width:1280px;height:64px' } },
      { id: 'n6', parent: 'n5', kind: 'text', text: 'Nav' },
      { id: 'n7', parent: 'n4', kind: 'element', tag: 'main', attrs: { style: 'height:6000px' } },
      { id: 'n8', parent: 'n7', kind: 'text', text: 'Content' },
    ],
  }
}

function configureBodyGeometry(frame: HTMLIFrameElement): { html: HTMLElement; body: HTMLElement; header: HTMLElement; main: HTMLElement } {
  const doc = frame.contentDocument!
  const html = doc.documentElement
  const body = doc.body
  const header = doc.querySelector('header') as HTMLElement
  const main = doc.querySelector('main') as HTMLElement
  Object.defineProperty(doc, 'scrollingElement', { configurable: true, get: () => html })
  Object.defineProperties(html, {
    clientWidth: { configurable: true, value: 1280 },
    clientHeight: { configurable: true, value: 634 },
    scrollWidth: { configurable: true, value: 1280 },
    scrollHeight: { configurable: true, value: 634 },
  })
  Object.defineProperties(body, {
    clientWidth: { configurable: true, value: 1280 },
    clientHeight: { configurable: true, value: 634 },
    scrollWidth: { configurable: true, value: 1280 },
    scrollHeight: { configurable: true, value: 6000 },
  })
  body.scrollTo = ((opts?: ScrollToOptions | number, y?: number) => {
    const left = typeof opts === 'number' ? opts : (opts?.left ?? body.scrollLeft)
    const top = typeof opts === 'number' ? (y ?? body.scrollTop) : (opts?.top ?? body.scrollTop)
    body.scrollLeft = Math.max(0, Math.min(body.scrollWidth - body.clientWidth, left))
    body.scrollTop = Math.max(0, Math.min(body.scrollHeight - body.clientHeight, top))
  }) as typeof body.scrollTo
  header.getBoundingClientRect = () => ({ left: 0, top: 0, right: 1280, bottom: 64, width: 1280, height: 64, x: 0, y: 0, toJSON() {} })
  main.getBoundingClientRect = () => ({ left: 0, top: 64, right: 1280, bottom: 6064, width: 1280, height: 6000, x: 0, y: 64, toJSON() {} })
  return { html, body, header, main }
}

test('Row 2962: independent <body> scroller syncs wheel, fixed-header forward, reload position, keyboard, and touch', () => withDom(async ({ dom, renderer, sent }) => {
  await renderer.apply(bodyScrollerPacket(1, 0))
  renderer.setInteractive(true)
  const { body, header, main } = configureBodyGeometry(renderer.frame)

  // 1. Wheel over <main> inside independent <body> scrolls <body> and sends scroll_to with body node_id ('n4'), not null.
  const wheelMain = new dom.window.WheelEvent('wheel', { bubbles: true, cancelable: true, deltaMode: 0, deltaX: 0, deltaY: 240, clientX: 500, clientY: 300 })
  main.dispatchEvent(wheelMain)
  assert.equal(wheelMain.defaultPrevented, true, 'Mirror2Wheel must handle independent body scroll directly')
  await new Promise(resolve => setTimeout(resolve, 220))
  assert.ok(Math.abs(body.scrollTop - 240) < 0.01, `body.scrollTop must reach 240, got ${body.scrollTop}`)
  const scrollTos = sent.filter(e => e.action.kind === 'scroll_to')
  assert.ok(scrollTos.some(e => e.action.node_id === 'n4' && Number(e.action.y) >= 239), `expected scroll_to on body n4, got: ${JSON.stringify(scrollTos)}`)
  assert.equal(scrollTos.some(e => e.action.node_id === null), false, 'must not alias independent body scroll to root node_id:null')

  // 2. Wheel over position:fixed <header> forwards scroll to kernel page (never native-into-nothing).
  sent.length = 0
  const wheelFixed = new dom.window.WheelEvent('wheel', { bubbles: true, cancelable: true, deltaMode: 0, deltaX: 0, deltaY: 420, clientX: 10, clientY: 10 })
  header.dispatchEvent(wheelFixed)
  await tick()
  const forwarded = sent.filter(e => e.action.kind === 'scroll')
  assert.equal(forwarded.length, 1, `wheel over fixed header must forward scroll to kernel page, got: ${JSON.stringify(sent)}`)
  assert.equal(forwarded[0]!.action.node_id, 'n5')
  assert.equal(forwarded[0]!.action.delta_y, 420)

  // 3. Keyboard (Space, ArrowDown, End) hands off body scroll to kernel and applies kernel's op:scroll immediately.
  sent.length = 0
  for (const key of [' ', 'ArrowDown', 'End']) {
    const ev = new dom.window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })
    body.dispatchEvent(ev)
  }
  await tick()
  const keys = sent.filter(e => e.action.kind === 'key').map(e => e.action.key)
  assert.deepEqual(keys, [' ', 'ArrowDown', 'End'])
  await renderer.apply({
    ...bodyScrollerPacket(2, 0),
    reset: false,
    base_sequence: 1,
    nodes: undefined,
    ops: [{ op: 'scroll', id: 'n4', scroll: [0, 5366] }],
  })
  assert.equal(body.scrollTop, 5366, 'kernel scroll op after keyboard End must apply immediately to body')

  // 4. Touch scrolling (native compositor scroll event on <body>) syncs scroll_to with body node_id 'n4'.
  sent.length = 0
  body.scrollTop = 1200
  body.dispatchEvent(new dom.window.Event('scroll', { bubbles: false }))
  await tick()
  const touchSync = sent.filter(e => e.action.kind === 'scroll_to')
  assert.ok(touchSync.some(e => e.action.node_id === 'n4' && e.action.y === 1200), `expected touch scroll_to on body n4=1200, got: ${JSON.stringify(touchSync)}`)

  // 5. Same-document resnapshot preserves in-progress independent body scroll position and re-sends scroll_to.
  sent.length = 0
  await renderer.apply(bodyScrollerPacket(3, 0, 'doc-1'))
  const afterResnapshot = configureBodyGeometry(renderer.frame)
  assert.equal(afterResnapshot.body.scrollTop, 1200, 'same-document resnapshot must keep in-progress body scrollTop')
  await tick()
  assert.ok(sent.some(e => e.action.kind === 'scroll_to' && e.action.node_id === 'n4' && e.action.y === 1200), `expected resnapshot scroll_to on body n4=1200, got: ${JSON.stringify(sent)}`)

  // 6. Reload / new-document reset packet restores saved body scroll position cleanly.
  await renderer.apply(bodyScrollerPacket(4, 840, 'doc-2'))
  const afterReload = configureBodyGeometry(renderer.frame)
  await renderer.apply(bodyScrollerPacket(5, 840, 'doc-2'))
  assert.equal(afterReload.body.scrollTop, 840, 'reload reset packet must restore body.scrollTop')
}))

test('Row 3060: pageWheel wheel steps anchor to root documentElement while non-pageWheel subtree wheels keep child target', () => withDom(async ({ dom, renderer, sent }) => {
  await renderer.apply({ ...bodyScrollerPacket(1, 0), page_wheel: true, scroll: [0, 7500] })
  renderer.setInteractive(true)
  const { html, main } = configureBodyGeometry(renderer.frame)
  html.getBoundingClientRect = () => ({ left: 0, top: -7500, right: 1280, bottom: 2500, width: 1280, height: 10000, x: 0, y: -7500, toJSON() {} })
  main.getBoundingClientRect = () => ({ left: 0, top: 350, right: 1280, bottom: 6350, width: 1280, height: 6000, x: 0, y: 350, toJSON() {} })

  sent.length = 0
  const wheelEv = new dom.window.WheelEvent('wheel', { bubbles: true, cancelable: true, deltaMode: 0, deltaX: 0, deltaY: -400, clientX: 529, clientY: 257 })
  main.dispatchEvent(wheelEv)
  assert.equal(wheelEv.defaultPrevented, true)
  await tick()
  const scrolls = sent.filter(e => e.action.kind === 'scroll')
  assert.equal(scrolls.length, 1)
  assert.equal(scrolls[0]!.action.node_id, 'n2', 'pageWheel must anchor scroll to root documentElement (<html>), not moving child <main>')
  assert.equal(scrolls[0]!.action.x, 529)
  assert.equal(scrolls[0]!.action.y, 7500 + 257)
  assert.equal(scrolls[0]!.action.delta_y, -400)
}))
