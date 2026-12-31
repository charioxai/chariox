// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { Mirror2Wheel } from './browser-mirror2-wheel.js'

type FakeStyle = Partial<CSSStyleDeclaration> & { containerType?: string; contentVisibility?: string }
type FakeEl = {
  ownerDocument: FakeDoc
  parentElement: FakeEl | null
  assignedSlot: FakeEl | null
  hasAttribute: (name: string) => boolean
  isConnected: boolean
  scrollLeft: number
  scrollTop: number
  scrollWidth: number
  scrollHeight: number
  clientWidth: number
  clientHeight: number
  getRootNode: () => { host?: FakeEl | null }
  scrollTo: (opts: { left?: number; top?: number }) => void
}
type FakeDoc = {
  documentElement: FakeEl
  body: FakeEl
  scrollingElement: FakeEl
  defaultView: {
    scrollX: number
    scrollY: number
    scrollTo: (opts: { left?: number; top?: number }) => void
    getComputedStyle: (el: FakeEl) => FakeStyle
  }
}

function makeFakeDoc(styles: WeakMap<FakeEl, FakeStyle>): { doc: FakeDoc; makeEl: (style: FakeStyle, box?: Partial<FakeEl>) => FakeEl } {
  const defaultStyle: FakeStyle = {
    direction: 'ltr', writingMode: 'horizontal-tb', flexDirection: 'row',
    overflowX: 'visible', overflowY: 'visible', scrollSnapType: 'none',
    overscrollBehavior: 'auto', contain: 'none', display: 'block', visibility: 'visible',
  }
  const view = {
    scrollX: 0,
    scrollY: 0,
    scrollTo(opts: { left?: number; top?: number }) {
      if (typeof opts.left === 'number') view.scrollX = opts.left
      if (typeof opts.top === 'number') view.scrollY = opts.top
    },
    getComputedStyle: (el: FakeEl) => ({ ...defaultStyle, ...(styles.get(el) ?? {}) }),
  }
  const doc = { defaultView: view } as FakeDoc
  const makeEl = (style: FakeStyle, box: Partial<FakeEl> = {}): FakeEl => {
    const el: FakeEl = {
      ownerDocument: doc,
      parentElement: null,
      assignedSlot: null,
      hasAttribute: () => false,
      isConnected: true,
      scrollLeft: 0,
      scrollTop: 0,
      scrollWidth: 400,
      scrollHeight: 300,
      clientWidth: 400,
      clientHeight: 300,
      getRootNode: () => ({}),
      scrollTo(opts: { left?: number; top?: number }) {
        if (typeof opts.left === 'number') el.scrollLeft = opts.left
        if (typeof opts.top === 'number') el.scrollTop = opts.top
      },
      ...box,
    }
    styles.set(el, style)
    return el
  }
  doc.documentElement = makeEl({}, { scrollHeight: 2000, clientHeight: 300 })
  doc.body = makeEl({}, { parentElement: doc.documentElement, scrollHeight: 2000, clientHeight: 300 })
  doc.scrollingElement = doc.documentElement
  return { doc, makeEl }
}

test('Mirror2Wheel walks assignedSlot into scrollable Shadow DOM container before viewport', () => {
  const styles = new WeakMap<FakeEl, FakeStyle>()
  const { doc, makeEl } = makeFakeDoc(styles)
  const host = makeEl({}, { parentElement: doc.body })
  const innerScroller = makeEl({ overflowY: 'auto' }, { scrollHeight: 1200, clientHeight: 200, getRootNode: () => ({ host }) })
  const slot = makeEl({}, { parentElement: innerScroller, getRootNode: () => ({ host }) })
  const slotted = makeEl({}, { parentElement: host, assignedSlot: slot })

  const wheel = new Mirror2Wheel(() => 1, () => {})
  const taken = wheel.take({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: 120 } as WheelEvent, slotted as unknown as Element, 100)
  // The first step starts to ease at once; a follow-up at frame rate commits immediately.
  const eased = innerScroller.scrollTop
  assert.ok(eased > 0 && eased < 120)
  wheel.take({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: 10 } as WheelEvent, slotted as unknown as Element, 116)
  assert.equal(taken, 'scrolled')
  assert.ok(Math.abs(innerScroller.scrollTop - eased - 10) < 0.01)
  assert.equal(doc.defaultView.scrollY, 0)
  wheel.close()
})

test('Mirror2Wheel respects CSS Containment 2 body overflow propagation and independent body scroller', () => {
  const styles = new WeakMap<FakeEl, FakeStyle>()
  const { doc, makeEl } = makeFakeDoc(styles)
  styles.set(doc.documentElement, { overflowX: 'visible', overflowY: 'visible', contain: 'layout' })
  styles.set(doc.body, { overflowY: 'hidden' })
  const child = makeEl({}, { parentElement: doc.body })

  const wheel = new Mirror2Wheel(() => 1, () => {})
  assert.equal(wheel.take({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: 120 } as WheelEvent, child as unknown as Element, 100), 'scrolled')
  wheel.close()

  // When html is not contained, body overflow-y:hidden propagates to the viewport, nothing scrolls, and the wheel belongs to the page.
  styles.set(doc.documentElement, { overflowX: 'visible', overflowY: 'visible', contain: 'none' })
  const wheel2 = new Mirror2Wheel(() => 1, () => {})
  assert.equal(wheel2.take({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: 120 } as WheelEvent, child as unknown as Element, 100), 'page')
  wheel2.close()

  // An independent scrollable body (a contained html keeps its overflow) is left to native scrolling: neither the window nor the page takes it.
  styles.set(doc.documentElement, { overflowX: 'visible', overflowY: 'visible', contain: 'layout' })
  styles.set(doc.body, { overflowY: 'auto' })
  const windowY = doc.defaultView.scrollY
  const wheel3 = new Mirror2Wheel(() => 1, () => {})
  assert.equal(wheel3.take({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: 120 } as WheelEvent, child as unknown as Element, 100), 'native')
  assert.equal(doc.defaultView.scrollY, windowY)
  wheel3.close()
})

test('Mirror2Wheel notifies onWrite synchronously on glide steps including post-stall final step, and skips settle', () => {
  const styles = new WeakMap<FakeEl, FakeStyle>()
  const { doc, makeEl } = makeFakeDoc(styles)
  const child = makeEl({}, { parentElement: doc.body })
  const callbacks: FrameRequestCallback[] = []
  const writes: number[] = []
  const wheel = new Mirror2Wheel(
    fn => { callbacks.push(fn); return callbacks.length },
    () => {},
    () => false,
    el => { writes.push((el as unknown as FakeEl) === doc.scrollingElement ? doc.defaultView.scrollY : el.scrollTop) },
  )
  assert.equal(wheel.take({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: 120 } as WheelEvent, child as unknown as Element, 100, doc as unknown as Document), 'scrolled')
  assert.equal(writes.length, 1, 'initial slice in take() notifies onWrite synchronously')
  assert.ok(writes[0]! > 0 && writes[0]! < 120)
  // Simulate a >500ms frame stall before the final rAF tick finishes the glide.
  const origNow = performance.now
  performance.now = () => 750
  try {
    const tick = callbacks.shift()!
    tick(750)
  } finally {
    performance.now = origNow
  }
  assert.equal(doc.defaultView.scrollY, 120)
  assert.equal(wheel.active(doc as unknown as Node), false)
  assert.deepEqual(writes.at(-1), 120, 'final post-stall step notifies onWrite synchronously before glide removal')

  // settle() handles its own scroll_to reporting and must not fire onWrite.
  const beforeSettle = writes.length
  assert.equal(wheel.take({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: 120 } as WheelEvent, child as unknown as Element, 1000, doc as unknown as Document), 'scrolled')
  assert.equal(writes.length, beforeSettle + 1)
  wheel.settle()
  assert.equal(doc.defaultView.scrollY, 240)
  assert.equal(writes.length, beforeSettle + 1, 'settle() does not double-fire onWrite')
  wheel.close()
})

test('row 3121: inner scrollable container at its top/bottom edge in an unscrollable document stays local instead of forwarding to page', () => {
  const styles = new WeakMap<FakeEl, FakeStyle>()
  const { doc, makeEl } = makeFakeDoc(styles)
  // Unscrollable viewport (like Spotify / Kaggle / Twitch) hosting an inner scroll pane.
  doc.documentElement.scrollHeight = 300
  doc.documentElement.clientHeight = 300
  doc.body.scrollHeight = 300
  doc.body.clientHeight = 300
  styles.set(doc.body, { overflowY: 'hidden' })
  const pane = makeEl({ overflowY: 'scroll' }, { parentElement: doc.body, scrollHeight: 2000, clientHeight: 300, scrollTop: 0 })
  const item = makeEl({}, { parentElement: pane })

  const wheel = new Mirror2Wheel(() => 1, () => {})
  // At top (scrollTop === 0), wheeling up stays native instead of returning 'page' (which would settleLocalScroll & clearScrollOwnership).
  assert.equal(
    wheel.take({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: -240 } as WheelEvent, item as unknown as Element, 100, doc as unknown as Document),
    'native',
    'inner scroller at top edge must not forward to kernel page',
  )
  // Scroll down into the pane, then start an upward glide that overshoots top (0): follow-up ticks keep easing locally.
  pane.scrollTop = 100
  assert.equal(
    wheel.take({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: -240 } as WheelEvent, item as unknown as Element, 500, doc as unknown as Document),
    'scrolled',
  )
  assert.equal(
    wheel.take({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: -240 } as WheelEvent, item as unknown as Element, 516, doc as unknown as Document),
    'scrolled',
    'active inner-scroller glide hitting top edge must stay scrolled instead of forwarding to page',
  )
  // At bottom (scrollTop === max), wheeling down also stays native.
  wheel.cancel()
  pane.scrollTop = 1700
  assert.equal(
    wheel.take({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: 240 } as WheelEvent, item as unknown as Element, 900, doc as unknown as Document),
    'native',
    'inner scroller at bottom edge must not forward to kernel page',
  )
  // A truly unscrollable map/canvas page with no scrollable inner container still forwards to 'page',
  // even when wrapped in an overflow:auto box whose content does not overflow.
  const mapWrap = makeEl({ overflowY: 'auto' }, { parentElement: doc.body, scrollHeight: 300, clientHeight: 300 })
  const map = makeEl({ overflowY: 'hidden' }, { parentElement: mapWrap, scrollHeight: 300, clientHeight: 300 })
  assert.equal(
    wheel.take({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: -120 } as WheelEvent, map as unknown as Element, 1000, doc as unknown as Document),
    'page',
    'unscrollable map without overflowing scrollable ancestors still forwards to page',
  )
  wheel.close()
})
