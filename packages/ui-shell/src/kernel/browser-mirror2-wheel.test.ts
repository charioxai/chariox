// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { Mirror2Wheel } from './browser-mirror2-wheel.js'

type FakeStyle = Partial<CSSStyleDeclaration> & { containerType?: string; contentVisibility?: string }
type FakeEl = {
  ownerDocument: FakeDoc
  parentElement: FakeEl | null
  assignedSlot: FakeEl | null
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

test('Mirror2Wheel reaches fractional subpixel maxScrollTop above rounded scrollHeight - clientHeight and still chains afterwards', () => {
  const styles = new WeakMap<FakeEl, FakeStyle>()
  const { doc, makeEl } = makeFakeDoc(styles)
  // Matches Wired #fides-banner-inner-container at DPR2: CSSOM integer scrollHeight - clientHeight = 47,
  // while Blink's real fractional scroll ceiling is 47.5 CSS px.
  const trueMax = 47.5
  const modal = makeEl({ overflowY: 'auto' }, {
    parentElement: doc.body,
    scrollHeight: 468,
    clientHeight: 421,
    scrollTo(opts: { left?: number; top?: number }) {
      if (typeof opts.top === 'number') modal.scrollTop = Math.min(trueMax, Math.max(0, opts.top))
    },
  })
  const inner = makeEl({}, { parentElement: modal })

  const frames: FrameRequestCallback[] = []
  let frameId = 0
  const wheel = new Mirror2Wheel(fn => { frames.push(fn); return ++frameId }, () => { frames.length = 0 })
  assert.equal(wheel.take({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: 120 } as WheelEvent, inner as unknown as Element, 100), 'scrolled')
  // Advance the 160 ms notch ease to completion.
  for (let t = 116; t <= 320 && frames.length; t += 16) {
    const fn = frames.shift()!
    const origNow = performance.now
    performance.now = () => t
    try { fn(t) } finally { performance.now = origNow }
  }
  assert.equal(modal.scrollTop, 47.5, 'notch wheel reaches fractional subpixel scroll ceiling 47.5 instead of stopping at integer 47')
  // Next wheel notch down must chain cleanly to the outer document rather than stalling at the bottom.
  assert.equal(wheel.take({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: 120 } as WheelEvent, inner as unknown as Element, 400), 'scrolled')
  assert.ok(doc.defaultView.scrollY > 0, 'outer document scrolls once subpixel scroller reached its true ceiling')
  wheel.close()
})
