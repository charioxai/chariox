// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { createMirrorScrollThumbs } from "./mirror-scroll-thumbs.js"
import { hiddenViewportScrollbars, syncNativeScrollbarGutter } from "../kernel/browser-mirror2-scrollbar.js"

type BoxMetrics = { clientWidth?: number; clientHeight?: number; scrollWidth?: number; scrollHeight?: number; scrollLeft?: number; scrollTop?: number }

function setBox(el: Element, box: BoxMetrics): void {
  for (const [key, value] of Object.entries(box)) {
    if (value === undefined) continue
    if (key === "scrollLeft" || key === "scrollTop") {
      let current = value
      Object.defineProperty(el, key, { configurable: true, get: () => current, set: (next: number) => { current = next } })
    } else {
      Object.defineProperty(el, key, { configurable: true, value })
    }
  }
}

function setupHarness(options: {
  htmlStyle: string
  bodyStyle: string
  htmlBox: BoxMetrics
  bodyBox: BoxMetrics
}) {
  const hostDom = new JSDOM("<!doctype html><html><body><div id='host'></div></body></html>")
  const pageDom = new JSDOM(`<!doctype html><html style="${options.htmlStyle}"><body style="${options.bodyStyle}"><div>content</div></body></html>`)
  const hostDoc = hostDom.window.document
  const pageDoc = pageDom.window.document
  const pageWin = pageDom.window

  Object.defineProperty(pageDoc, "scrollingElement", { configurable: true, get: () => pageDoc.documentElement })
  setBox(pageDoc.documentElement, options.htmlBox)
  setBox(pageDoc.body, options.bodyBox)

  let winScrollX = 0, winScrollY = 0
  pageWin.scrollBy = ((arg1?: number | ScrollToOptions, arg2?: number) => {
    if (typeof arg1 === "object" && arg1) {
      winScrollX += arg1.left ?? 0
      winScrollY += arg1.top ?? 0
    } else {
      winScrollX += Number(arg1 ?? 0)
      winScrollY += Number(arg2 ?? 0)
    }
  }) as typeof pageWin.scrollBy

  const frame = hostDoc.createElement("iframe")
  Object.defineProperty(frame, "contentDocument", { configurable: true, get: () => pageDoc })
  frame.getBoundingClientRect = () => ({ left: 0, top: 0, width: 400, height: 300, right: 400, bottom: 300, x: 0, y: 0, toJSON: () => ({}) })

  const host = hostDoc.getElementById("host")!, slides: { currentTime: number; pause(): void }[] = []
  hostDom.window.Element.prototype.animate = (() => { const slide = { currentTime: 0, pause() {} }; slides.push(slide); return slide }) as unknown as Element["animate"]
  const thumbs = createMirrorScrollThumbs(host)
  thumbs.attach(frame)

  const thumbX = host.querySelector<HTMLElement>('.kernel-browser-scroll-thumb[data-axis="x"]')!
  const thumbY = host.querySelector<HTMLElement>('.kernel-browser-scroll-thumb[data-axis="y"]')!

  const dispatchWheel = (thumb: HTMLElement, init: WheelEventInit) => {
    const ev = new hostDom.window.WheelEvent("wheel", { bubbles: true, cancelable: true, ...init })
    thumb.dispatchEvent(ev)
  }

  return {
    thumbs,
    thumbX,
    thumbY,
    pageDoc,
    slides,
    dispatchWheel,
    getWinScroll: () => ({ x: winScrollX, y: winScrollY }),
    dispose: () => { thumbs.dispose(); hostDom.window.close(); pageDom.window.close() },
  }
}

test("propagated body overflow does not fabricate a thumb when viewport scrollbar is hidden", () => {
  const h = setupHarness({
    htmlStyle: "overflow-x: visible; overflow-y: visible; scrollbar-width: none",
    bodyStyle: "overflow-y: auto",
    htmlBox: { clientWidth: 400, clientHeight: 300, scrollWidth: 400, scrollHeight: 2000, scrollTop: 0, scrollLeft: 0 },
    bodyBox: { clientWidth: 400, clientHeight: 300, scrollWidth: 400, scrollHeight: 2000, scrollTop: 0, scrollLeft: 0 },
  })
  try {
    assert.equal(h.thumbY.hidden, true)
    assert.equal(h.thumbX.hidden, true)
  } finally {
    h.dispose()
  }
})

test("independent body scroller shows thumb when html does not overflow and forwards wheel to body", () => {
  for (const htmlStyle of ["overflow-x: hidden; overflow-y: hidden", "overflow-x: hidden; overflow-y: visible", "overflow-x: visible; overflow-y: visible; contain: layout"]) {
    const h = setupHarness({
      htmlStyle,
      bodyStyle: "overflow-y: auto; overflow-x: auto",
      htmlBox: { clientWidth: 400, clientHeight: 300, scrollWidth: 400, scrollHeight: 300, scrollTop: 0, scrollLeft: 0 },
      bodyBox: { clientWidth: 400, clientHeight: 300, scrollWidth: 1600, scrollHeight: 2000, scrollTop: 0, scrollLeft: 0 },
    })
    try {
      assert.equal(h.thumbY.hidden, false, `expected visible Y thumb for html="${htmlStyle}"`)
      assert.equal(h.thumbX.hidden, false, `expected visible X thumb for html="${htmlStyle}"`)
      h.dispatchWheel(h.thumbY, { deltaY: 120 })
      h.dispatchWheel(h.thumbX, { deltaX: 80 })
      assert.equal(h.pageDoc.body.scrollTop, 120, `expected body.scrollTop to advance for html="${htmlStyle}"`)
      assert.equal(h.pageDoc.body.scrollLeft, 80, `expected body.scrollLeft to advance for html="${htmlStyle}"`)
      assert.deepEqual(h.getWinScroll(), { x: 0, y: 0 })
    } finally {
      h.dispose()
    }
  }
})

test("viewport remains scroller when html overflows despite non-propagating overflow-x:hidden", () => {
  const h = setupHarness({
    htmlStyle: "overflow-x: hidden; overflow-y: visible",
    bodyStyle: "overflow-y: auto",
    htmlBox: { clientWidth: 400, clientHeight: 300, scrollWidth: 400, scrollHeight: 2000, scrollTop: 0, scrollLeft: 0 },
    bodyBox: { clientWidth: 400, clientHeight: 2000, scrollWidth: 400, scrollHeight: 2000, scrollTop: 0, scrollLeft: 0 },
  })
  try {
    assert.equal(h.thumbY.hidden, false)
    h.dispatchWheel(h.thumbY, { deltaY: 120 })
    assert.equal(h.getWinScroll().y, 120)
    assert.equal(h.pageDoc.body.scrollTop, 0)
  } finally {
    h.dispose()
  }
})

test("display:none body does not expose a scroll thumb when viewport overflow is hidden", () => {
  const h = setupHarness({
    htmlStyle: "overflow-x: hidden; overflow-y: hidden",
    bodyStyle: "display: none; overflow-y: auto",
    htmlBox: { clientWidth: 400, clientHeight: 300, scrollWidth: 400, scrollHeight: 300, scrollTop: 0, scrollLeft: 0 },
    bodyBox: { clientWidth: 0, clientHeight: 0, scrollWidth: 0, scrollHeight: 0, scrollTop: 0, scrollLeft: 0 },
  })
  try {
    assert.equal(h.thumbY.hidden, true)
  } finally {
    h.dispose()
  }
})

test("Shift+wheel over visible vertical thumb still scrolls viewport horizontally when horizontal scrollbar is hidden", () => {
  const h = setupHarness({
    htmlStyle: "overflow-x: visible; overflow-y: visible",
    bodyStyle: "overflow-x: auto; overflow-y: auto",
    htmlBox: { clientWidth: 400, clientHeight: 300, scrollWidth: 1600, scrollHeight: 2000, scrollTop: 0, scrollLeft: 0 },
    bodyBox: { clientWidth: 400, clientHeight: 300, scrollWidth: 1600, scrollHeight: 2000, scrollTop: 0, scrollLeft: 0 },
  })
  try {
    // Reproduce a page hiding only the horizontal scrollbar (`:root::-webkit-scrollbar { height: 0; width: 12px }`).
    Object.defineProperty(h.pageDoc, "adoptedStyleSheets", { configurable: true, value: [] })
    const ownStyle = h.pageDoc.createElement("style")
    ownStyle.setAttribute("data-chariox-native-scrollbar", "")
    h.pageDoc.head.append(ownStyle)
    const skinStyle = h.pageDoc.createElement("style")
    skinStyle.textContent = ":root::-webkit-scrollbar { height: 0px; width: 12px; }"
    h.pageDoc.head.append(skinStyle)
    const pageWin = h.pageDoc.defaultView!
    const origGcs = pageWin.getComputedStyle.bind(pageWin)
    pageWin.getComputedStyle = ((el: Element, pseudo?: string | null) => {
      if (pseudo === "::-webkit-scrollbar" && el === h.pageDoc.documentElement) {
        return { display: "block", width: "12px", height: "0px" } as unknown as CSSStyleDeclaration
      }
      if (pseudo === "::-webkit-scrollbar" && el === h.pageDoc.body) {
        return { display: "inline", width: "auto", height: "auto" } as unknown as CSSStyleDeclaration
      }
      const base = origGcs(el, pseudo)
      if (el === h.pageDoc.documentElement || el === h.pageDoc.body) {
        return new Proxy(base, {
          get(target, prop, receiver) {
            if (prop === "scrollbarWidth" || prop === "scrollbarColor" || prop === "scrollbarGutter") return "auto"
            const v = Reflect.get(target, prop, receiver)
            return typeof v === "function" ? v.bind(target) : v
          },
        })
      }
      return base
    }) as typeof pageWin.getComputedStyle
    syncNativeScrollbarGutter(h.pageDoc, true)
    assert.deepEqual(hiddenViewportScrollbars(h.pageDoc), { x: true, y: false })
    h.thumbs.attach(undefined)
    const frame = h.thumbY.ownerDocument.createElement("iframe")
    Object.defineProperty(frame, "contentDocument", { configurable: true, get: () => h.pageDoc })
    frame.getBoundingClientRect = () => ({ left: 0, top: 0, width: 400, height: 300, right: 400, bottom: 300, x: 0, y: 0, toJSON: () => ({}) })
    h.thumbs.attach(frame)
    assert.equal(h.thumbX.hidden, true)
    assert.equal(h.thumbY.hidden, false)
    h.dispatchWheel(h.thumbY, { deltaY: 120, shiftKey: true })
    assert.equal(h.getWinScroll().x, 120)
    assert.equal(h.getWinScroll().y, 0)
  } finally {
    h.dispose()
  }
})

test("row 1394: a page that scrolls on moves its thumb without a written style, and reads the page's styles once", () => {
  const h = setupHarness({
    htmlStyle: "", bodyStyle: "",
    htmlBox: { clientWidth: 400, clientHeight: 300, scrollWidth: 400, scrollHeight: 3000, scrollTop: 0, scrollLeft: 0 },
    bodyBox: {},
  })
  try {
    const view = h.pageDoc.defaultView!, original = view.getComputedStyle.bind(view)
    let read = 0
    view.getComputedStyle = ((element: Element) => { read++; return original(element) }) as typeof view.getComputedStyle
    const scroll = (top: number) => { h.pageDoc.documentElement.scrollTop = top; h.pageDoc.dispatchEvent(new view.Event("scroll")) }
    scroll(100)
    const first = read, from = h.slides[1]!.currentTime
    assert.ok(first > 0 && from > 0)
    for (const top of [200, 300, 400]) scroll(top)
    assert.equal(read, first)
    assert.ok(h.slides[1]!.currentTime > from)
    assert.equal(h.thumbY.style.transform, "")
    assert.ok("shown" in h.thumbY.dataset)
  } finally {
    h.dispose()
  }
})
