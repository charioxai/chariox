// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act, useState, type ReactNode } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId, RoomBrowserRegion } from "@chariox/terminal-domain"
import { phoneMediaQuery } from "@chariox/terminal-os-model"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { bindBrowserCanvasWheel } from "../kernel-browser/canvas-wheel-input.js"
import { InteractionBrowserRegion } from "./interaction-browser-region.js"
import { PaneMentionContext } from "./pane-references.js"
import { PaneStrip } from "./pane-strip.js"
import { HtmlVisualFrame, visualDocument } from "./pane-visual-frame.js"
import { useRoomStrip } from "./use-room-strip.js"

Object.assign(globalThis, {
  IS_REACT_ACT_ENVIRONMENT: true,
  MutationObserver: window.MutationObserver,
})

const agents = ["agent-1", "agent-2", "agent-3", "agent-4", "agent-5"]

function defineProp(t: TestContext, target: object, name: string, descriptor: PropertyDescriptor) {
  const before = Object.getOwnPropertyDescriptor(target, name)
  Object.defineProperty(target, name, { configurable: true, ...descriptor })
  t.after(() => {
    if (before) Object.defineProperty(target, name, before)
    else Reflect.deleteProperty(target, name)
  })
}

function makeWheel(
  win: Window,
  opts: { readonly deltaX?: number; readonly deltaY?: number; readonly deltaMode?: number; readonly shiftKey?: boolean; readonly at: number },
): WheelEvent {
  const WheelCtor = (win as unknown as { WheelEvent: typeof WheelEvent }).WheelEvent
  const event = new WheelCtor("wheel", {
    bubbles: true,
    cancelable: true,
    deltaX: opts.deltaX ?? 0,
    deltaY: opts.deltaY ?? 0,
    deltaMode: opts.deltaMode ?? 0,
    shiftKey: opts.shiftKey ?? false,
  })
  Object.defineProperty(event, "timeStamp", { configurable: true, value: opts.at })
  return event
}

function swipeFrames(startAt: number, direction: -1 | 1, active: readonly number[] = [35, 55, 65, 55], tail = [36, 20, 10, 5, 2]): Array<{ readonly at: number; readonly dx: number; readonly dy: number }> {
  const out: Array<{ readonly at: number; readonly dx: number; readonly dy: number }> = []
  let at = startAt
  for (const mag of active) {
    out.push({ at, dx: direction * mag, dy: 1 })
    at += 16
  }
  for (const mag of tail) {
    out.push({ at, dx: direction * mag, dy: 0 })
    at += mag > 10 ? 16 : 32
  }
  return out
}

async function mountStrip(t: TestContext, renderBody: (agentId: string) => ReactNode) {
  defineProp(t, window, "matchMedia", { value: (query: string) => ({ matches: false && query === phoneMediaQuery, addEventListener() {}, removeEventListener() {} }) })
  defineProp(t, window, "ResizeObserver", {
    value: class {
      private cb: ResizeObserverCallback
      constructor(cb: ResizeObserverCallback) { this.cb = cb }
      observe(target: Element) {
        queueMicrotask(() => {
          this.cb([{ target, contentRect: { width: 560, height: 720 } } as ResizeObserverEntry], this as unknown as ResizeObserver)
        })
      }
      unobserve() {}
      disconnect() {}
    },
  })
  defineProp(t, window.HTMLElement.prototype, "offsetWidth", { get: () => 560 })
  defineProp(t, window.HTMLElement.prototype, "clientWidth", { get: () => 560 })
  defineProp(t, window.HTMLElement.prototype, "clientHeight", { get: () => 720 })
  defineProp(t, window.HTMLElement.prototype, "scrollTo", {
    value(this: HTMLElement, x: number | ScrollToOptions, y?: number) {
      if (typeof x === "number") { this.scrollLeft = x; this.scrollTop = y ?? 0 }
      else if (x) { if (typeof x.left === "number") this.scrollLeft = x.left; if (typeof x.top === "number") this.scrollTop = x.top }
    },
  })

  const selectedLog: string[] = []
  let currentSelected = agents[0]!
  function Room() {
    const [selected, setSelected] = useState(agents[0]!)
    currentSelected = selected
    const strip = useRoomStrip({
      storage: null,
      principal: null,
      kernelId: "k",
      roomId: "r-wheel",
      agents,
      ready: true,
      selected,
      select: id => {
        selectedLog.push(id)
        setSelected(id)
      },
    })
    return (
      <div className="terminal-os">
        <PaneStrip
          strip={strip}
          agents={agents}
          ready
          label="Agents"
          overviewAgents={new Map()}
          renderPane={id => <article data-of={id}>{renderBody(id)}</article>}
        />
      </div>
    )
  }

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<Room />))

  return {
    host,
    selected: () => currentSelected,
    selectedLog,
    pane: (id: string) => host.querySelector<HTMLElement>(`[data-strip-pane="${id}"]`)!,
  }
}

test("Row 3289: consecutive horizontal swipes and back-and-forth over text switch panes without waiting, while vertical scroll stays native", async t => {
  const room = await mountStrip(t, id => <div className="pane-text" data-text={id}>Conversation of {id}</div>)

  // Three quick consecutive swipes right spaced 190ms apart (during run-out) -> agent-1 -> agent-2 -> agent-3 -> agent-4.
  const target1 = room.host.querySelector<HTMLElement>('[data-text="agent-1"]')!
  for (const startAt of [0, 190, 380]) {
    for (const frame of swipeFrames(startAt, 1)) {
      await act(async () => {
        target1.dispatchEvent(makeWheel(window, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
      })
    }
  }
  assert.equal(room.selected(), "agent-4")
  assert.deepEqual(room.selectedLog, ["agent-2", "agent-3", "agent-4"])

  // Immediate reverse swipe left -> agent-3.
  for (const frame of swipeFrames(500, -1)) {
    await act(async () => {
      target1.dispatchEvent(makeWheel(window, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
    })
  }
  assert.equal(room.selected(), "agent-3")

  // Ordinary vertical mouse wheel (deltaY = 120) must NOT preventDefault and must NOT switch panes.
  let prevented = false
  await act(async () => {
    const ev = makeWheel(window, { deltaX: 0, deltaY: 120, at: 580 })
    target1.dispatchEvent(ev)
    prevented = ev.defaultPrevented
  })
  assert.equal(prevented, false)
  assert.equal(room.selected(), "agent-3")
})

test("Row 3289: horizontal swipes over an embedded Browser card (crop + mirror2 iframe + video canvas) switch panes without losing vertical containment", async t => {
  const region: RoomBrowserRegion = {
    tab_id: "tab-1",
    generation: 1,
    document_id: "doc-1",
    ref: "region-1",
    origin: "https://example.test",
    rect: { x: 0, y: 0, width: 480, height: 240 },
    viewport_width: 480,
    viewport_height: 240,
  }
  const hostStub: RoomBrowserHost = {
    open: () => ({ client: new Promise(() => {}), close: async () => {} }),
  } as unknown as RoomBrowserHost
  const room = await mountStrip(t, id =>
    id === "agent-1"
      ? <InteractionBrowserRegion region={region} browser={{ host: hostStub, kernelId: "k1" as KernelId, openFullTab: () => {} }} onOpenFullTab={() => {}} />
      : <div data-text={id}>{id}</div>,
  )

  const crop = room.host.querySelector<HTMLElement>(".interaction-region-crop")!
  assert.ok(crop, "InteractionBrowserRegion crop mounted")
  // Crop fits horizontally (no horizontal scroll room), tall vertically.
  Object.defineProperty(crop, "scrollWidth", { configurable: true, get: () => 480 })
  Object.defineProperty(crop, "clientWidth", { configurable: true, get: () => 480 })
  Object.defineProperty(crop, "scrollHeight", { configurable: true, get: () => 240 })
  Object.defineProperty(crop, "clientHeight", { configurable: true, get: () => 240 })

  // 1) Horizontal swipe directly over the Browser card crop switches panes (not swallowed by `contain`).
  for (const frame of swipeFrames(100, 1)) {
    await act(async () => {
      crop.dispatchEvent(makeWheel(window, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
    })
  }
  assert.equal(room.selected(), "agent-2", "horizontal swipe over Browser card crop must switch pane")

  // 2) Vertical wheel at Browser card vertical limit stays contained (preventDefault=true, 0 switches).
  let verticalPrevented = false
  await act(async () => {
    const ev = makeWheel(window, { deltaX: 0, deltaY: 120, at: 320 })
    crop.dispatchEvent(ev)
    verticalPrevented = ev.defaultPrevented
  })
  assert.equal(verticalPrevented, true, "vertical wheel at Browser card limit stays contained")
  assert.equal(room.selected(), "agent-2")

  // 3) Mirror2 iframe inside Browser card: horizontal swipe inside iframe bubbles out to PaneStrip.
  const iframe = document.createElement("iframe")
  await act(async () => {
    crop.appendChild(iframe)
    await new Promise(resolve => setTimeout(resolve, 10))
  })
  const iframeWin = iframe.contentWindow!
  const iframeDoc = iframe.contentDocument!
  iframeDoc.body.innerHTML = "<p id='p'>Hello</p>"
  const p = iframeDoc.getElementById("p")!
  Object.defineProperty(iframeDoc.documentElement, "scrollWidth", { configurable: true, get: () => 480 })
  Object.defineProperty(iframeDoc.documentElement, "clientWidth", { configurable: true, get: () => 480 })
  // Real iframe WheelEvent.timeStamp is relative to iframeWin.performance.timeOrigin.
  const iframeOriginDelta = iframeWin.performance.timeOrigin - window.performance.timeOrigin
  for (const frame of swipeFrames(600, 1)) {
    await act(async () => {
      p.dispatchEvent(makeWheel(iframeWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at - iframeOriginDelta }))
    })
  }
  assert.equal(room.selected(), "agent-3", "horizontal swipe over mirror2 iframe inside Browser card must switch pane")

  // 4) Video canvas (`bindBrowserCanvasWheel`) inside Browser card inside `.room-strip`:
  // trusted horizontal swipe does NOT preventDefault or send browser horizontal scroll (so it bubbles to PaneStrip);
  // trusted vertical wheel STILL sends vertical scroll to Browser; standalone canvas outside `.room-strip` still sends horizontal scroll.
  const canvas = document.createElement("canvas")
  canvas.getBoundingClientRect = () => ({ left: 0, top: 0, width: 480, height: 240, right: 480, bottom: 240, x: 0, y: 0, toJSON() {} })
  crop.appendChild(canvas)
  const sent: Array<{ readonly kind: string; readonly delta_x?: number; readonly delta_y?: number }> = []
  const canvasWheelHandlers: Array<(event: WheelEvent) => void> = []
  const origAdd = canvas.addEventListener.bind(canvas)
  canvas.addEventListener = ((type: string, listener: EventListenerOrEventListenerObject, options?: boolean | AddEventListenerOptions) => {
    if (type === "wheel" && typeof listener === "function") canvasWheelHandlers.push(listener as (event: WheelEvent) => void)
    return origAdd(type, listener, options)
  }) as typeof canvas.addEventListener
  const release = bindBrowserCanvasWheel(canvas, input => sent.push(input as { kind: string; delta_x?: number; delta_y?: number }), () => ({ width: 480, height: 240 }))
  t.after(release)
  assert.equal(canvasWheelHandlers.length, 1, "bindBrowserCanvasWheel attached wheel listener")
  const canvasWheelHandler = canvasWheelHandlers[0]!

  let horizCanvasPrevented = false
  canvasWheelHandler({
    isTrusted: true,
    ctrlKey: false,
    shiftKey: false,
    deltaX: 65,
    deltaY: 1,
    deltaMode: 0,
    clientX: 100,
    clientY: 100,
    preventDefault() { horizCanvasPrevented = true },
  } as unknown as WheelEvent)
  assert.equal(horizCanvasPrevented, false, "embedded Browser card canvas must not preventDefault horizontal Room swipe")
  assert.equal(sent.length, 0, "horizontal Room swipe over embedded Browser card canvas must not be sent as browser horizontal scroll")

  let vertCanvasPrevented = false
  canvasWheelHandler({
    isTrusted: true,
    ctrlKey: false,
    shiftKey: false,
    deltaX: 0,
    deltaY: 120,
    deltaMode: 0,
    clientX: 100,
    clientY: 100,
    preventDefault() { vertCanvasPrevented = true },
  } as unknown as WheelEvent)
  assert.equal(vertCanvasPrevented, true, "vertical wheel over embedded Browser card canvas must still be handled by Browser")
  assert.equal(sent.filter(s => (s.delta_y ?? 0) > 0).length, 1, "vertical wheel over embedded Browser card canvas must still scroll the Browser page")

  for (const frame of swipeFrames(1000, 1)) {
    await act(async () => {
      canvas.dispatchEvent(makeWheel(window, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
    })
  }
  assert.equal(room.selected(), "agent-4", "horizontal swipe bubbling from video canvas in Browser card must switch pane")

  // Standalone Browser canvas outside `.room-strip` keeps horizontal browser scrolling unchanged.
  const standaloneCanvas = document.createElement("canvas")
  standaloneCanvas.getBoundingClientRect = () => ({ left: 0, top: 0, width: 480, height: 240, right: 480, bottom: 240, x: 0, y: 0, toJSON() {} })
  document.body.appendChild(standaloneCanvas)
  t.after(() => standaloneCanvas.remove())
  const standaloneSent: Array<{ readonly delta_x?: number }> = []
  const standaloneHandlers: Array<(event: WheelEvent) => void> = []
  const origStandaloneAdd = standaloneCanvas.addEventListener.bind(standaloneCanvas)
  standaloneCanvas.addEventListener = ((type: string, listener: EventListenerOrEventListenerObject, options?: boolean | AddEventListenerOptions) => {
    if (type === "wheel" && typeof listener === "function") standaloneHandlers.push(listener as (event: WheelEvent) => void)
    return origStandaloneAdd(type, listener, options)
  }) as typeof standaloneCanvas.addEventListener
  const releaseStandalone = bindBrowserCanvasWheel(standaloneCanvas, input => standaloneSent.push(input as { delta_x?: number }), () => ({ width: 480, height: 240 }))
  t.after(releaseStandalone)
  assert.equal(standaloneHandlers.length, 1)
  standaloneHandlers[0]!({
    isTrusted: true,
    ctrlKey: false,
    shiftKey: false,
    deltaX: 60,
    deltaY: 0,
    deltaMode: 0,
    clientX: 100,
    clientY: 100,
    preventDefault() {},
  } as unknown as WheelEvent)
  assert.equal(standaloneSent.filter(s => (s.delta_x ?? 0) > 0).length, 1, "standalone Browser canvas outside Room strip still sends horizontal scroll")
})

test("Row 3289: horizontal swipes over an App picture / HTML visual iframe switch panes cleanly", async t => {
  const readVisual = async () => ({ html: "<html><body><div style='width:400px;height:200px'>Chart</div></body></html>" })
  const room = await mountStrip(t, id =>
    id === "agent-1"
      ? (
        <PaneMentionContext.Provider value={{ readVisual } as unknown as NonNullable<React.ContextType<typeof PaneMentionContext>>}>
          <HtmlVisualFrame path="chart.html" caption="App picture" />
        </PaneMentionContext.Provider>
      )
      : <div data-text={id}>{id}</div>,
  )

  const iframe = room.host.querySelector<HTMLIFrameElement>("iframe[title='App picture']")!
  assert.ok(iframe, "HtmlVisualFrame iframe mounted")

  // visualDocument must include wheel forwarding so opaque-origin visuals can pass horizontal swipes to PaneStrip.
  const docHtml = visualDocument("<html><body><div>Chart</div></body></html>", { appearance: "light", variables: {} })
  assert.match(docHtml, /visual-wheel/, "visualDocument script must forward unhandled horizontal wheel events")

  // Simulate three quick consecutive horizontal swipes posted from the sandboxed visual iframe.
  for (const startAt of [0, 190, 380]) {
    for (const frame of swipeFrames(startAt, 1)) {
      await act(async () => {
        window.dispatchEvent(new window.MessageEvent("message", {
          source: iframe.contentWindow,
          data: {
            chariox: "visual-wheel",
            dx: frame.dx,
            dy: frame.dy,
            mode: 0,
            shift: false,
            epochAt: performance.timeOrigin + frame.at,
          },
        }))
      })
    }
  }
  assert.equal(room.selected(), "agent-4", "3 quick swipes over HtmlVisualFrame must switch 3 panes")
  assert.deepEqual(room.selectedLog, ["agent-2", "agent-3", "agent-4"])

  // Reverse swipe back over HtmlVisualFrame -> agent-3.
  for (const frame of swipeFrames(500, -1)) {
    await act(async () => {
      window.dispatchEvent(new window.MessageEvent("message", {
        source: iframe.contentWindow,
        data: {
          chariox: "visual-wheel",
          dx: frame.dx,
          dy: frame.dy,
          mode: 0,
          shift: false,
          epochAt: performance.timeOrigin + frame.at,
        },
      }))
    })
  }
  assert.equal(room.selected(), "agent-3", "reverse swipe over HtmlVisualFrame must switch back")
})

test("Row 3289: wide code block still blocks horizontal pane switching (Row 1258 preserved)", async t => {
  const room = await mountStrip(t, id =>
    id === "agent-1"
      ? <pre data-wide-code style={{ overflowX: "auto" }}>{"x".repeat(200)}</pre>
      : <div data-text={id}>{id}</div>,
  )
  const code = room.host.querySelector<HTMLElement>("[data-wide-code]")!
  Object.defineProperty(code, "scrollWidth", { configurable: true, get: () => 1200 })
  Object.defineProperty(code, "clientWidth", { configurable: true, get: () => 400 })
  for (const frame of swipeFrames(0, 1)) {
    await act(async () => {
      code.dispatchEvent(makeWheel(window, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
    })
  }
  assert.equal(room.selected(), "agent-1", "wide code block must still block horizontal pane switching")
})
