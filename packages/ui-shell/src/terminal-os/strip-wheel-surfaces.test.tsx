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
import { BrowserMirror2Renderer } from "../kernel/browser-mirror2.js"
import type { Mirror2Packet, Mirror2Record } from "../kernel/browser-mirror2-types.js"
import { canForwardBrowserCardWheel, hasDocumentHorizontalOverflow, InteractionBrowserRegion } from "./interaction-browser-region.js"
import { PaneMentionContext } from "./pane-references.js"
import { PaneStrip } from "./pane-strip.js"
import { HtmlVisualFrame, visualDocument } from "./pane-visual-frame.js"
import { useRoomStrip } from "./use-room-strip.js"
import { forwardStripWheel } from "./use-strip-wheel.js"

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
  opts: { readonly deltaX?: number; readonly deltaY?: number; readonly deltaMode?: number; readonly shiftKey?: boolean; readonly at: number; readonly trusted?: boolean },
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
  if (opts.trusted) {
    const implSym = Object.getOwnPropertySymbols(event).find(sym => sym.description === "impl")
    if (implSym) {
      const impl = (event as unknown as Record<symbol, object>)[implSym]!
      Object.defineProperty(impl, "isTrusted", { configurable: true, get: () => true, set() {} })
    } else {
      Object.defineProperty(event, "isTrusted", { configurable: true, value: true })
    }
  }
  return event
}

function swipeFrames(startAt: number, direction: -1 | 1, active: readonly number[] = [35, 55, 65, 55], tail = [34, 20, 10, 5, 3]): Array<{ readonly at: number; readonly dx: number; readonly dy: number }> {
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

async function mountStrip(t: TestContext, renderBody: (agentId: string) => ReactNode, roomAgents: readonly string[] = agents) {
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
  let currentSelected = roomAgents[0]!
  function Room() {
    const [selected, setSelected] = useState(roomAgents[0]!)
    currentSelected = selected
    const strip = useRoomStrip({
      storage: null,
      principal: null,
      kernelId: "k",
      roomId: "r-wheel",
      agents: roomAgents,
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
          agents={roomAgents}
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

  // Three quick consecutive swipes right spaced 220ms apart (during decaying run-out) -> agent-1 -> agent-2 -> agent-3 -> agent-4.
  const target1 = room.host.querySelector<HTMLElement>('[data-text="agent-1"]')!
  for (const startAt of [0, 220, 440]) {
    for (const frame of swipeFrames(startAt, 1)) {
      await act(async () => {
        target1.dispatchEvent(makeWheel(window, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
      })
    }
  }
  assert.equal(room.selected(), "agent-4")
  assert.deepEqual(room.selectedLog, ["agent-2", "agent-3", "agent-4"])

  // Immediate reverse swipe left -> agent-3.
  for (const frame of swipeFrames(580, -1)) {
    await act(async () => {
      target1.dispatchEvent(makeWheel(window, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
    })
  }
  assert.equal(room.selected(), "agent-3")

  // Ordinary vertical mouse wheel (deltaY = 120) must NOT preventDefault and must NOT switch panes.
  let prevented = false
  await act(async () => {
    const ev = makeWheel(window, { deltaX: 0, deltaY: 120, at: 660 })
    target1.dispatchEvent(ev)
    prevented = ev.defaultPrevented
  })
  assert.equal(prevented, false)
  assert.equal(room.selected(), "agent-3")
})

test("Row 3289: Browser card forwarding guard enforces isTrusted, multi-pane Room, 2x horizontal dominance, and zero horizontal overflow", async t => {
  const base = {
    isTrusted: true,
    dx: 60,
    dy: 2,
    shiftKey: false,
    ctrlKey: false,
    cropOverflowX: false,
    docOverflowX: false,
    stripPaneCount: 3,
  } as const

  assert.equal(canForwardBrowserCardWheel(base), true, "trusted clearly horizontal swipe in multi-pane Room with no horizontal overflow forwards")
  assert.equal(canForwardBrowserCardWheel({ ...base, dx: 120, dy: 0, shiftKey: true }), true, "trusted Shift+wheel with no horizontal overflow forwards")
  assert.equal(canForwardBrowserCardWheel({ ...base, isTrusted: false }), false, "untrusted synthetic wheel event must never steer the Room")
  assert.equal(canForwardBrowserCardWheel({ ...base, stripPaneCount: 1 }), false, "1-pane Room must never swallow or forward")
  assert.equal(canForwardBrowserCardWheel({ ...base, dx: 40, dy: 30 }), false, "diagonal scroll (|dy| < |dx| < 2|dy|) must stay with the Browser page")
  assert.equal(canForwardBrowserCardWheel({ ...base, dx: 0, dy: 120 }), false, "vertical scroll must stay with the Browser page")
  assert.equal(canForwardBrowserCardWheel({ ...base, cropOverflowX: true }), false, "horizontally overflowing card crop keeps horizontal swipes (including at edge)")
  assert.equal(canForwardBrowserCardWheel({ ...base, docOverflowX: true }), false, "mirrored page or inner horizontal scroller keeps horizontal swipes (including at edge)")
  assert.equal(canForwardBrowserCardWheel({ ...base, ctrlKey: true }), false, "pinch/ctrl+wheel stays untouched")

  // hasDocumentHorizontalOverflow detects inner scrollable descendants across Shadow DOM boundaries.
  const subDoc = document.implementation.createHTMLDocument("mirrored")
  const origView = Object.getOwnPropertyDescriptor(subDoc, "defaultView")
  Object.defineProperty(subDoc, "defaultView", { configurable: true, value: window })
  t.after(() => {
    if (origView) Object.defineProperty(subDoc, "defaultView", origView)
    else Reflect.deleteProperty(subDoc, "defaultView")
  })
  const wideHost = subDoc.createElement("div")
  wideHost.style.overflowX = "auto"
  Object.defineProperty(wideHost, "scrollWidth", { configurable: true, get: () => 900 })
  Object.defineProperty(wideHost, "clientWidth", { configurable: true, get: () => 300 })
  const shadow = wideHost.attachShadow({ mode: "open" })
  const leafInShadow = subDoc.createElement("span")
  shadow.appendChild(leafInShadow)
  subDoc.body.appendChild(wideHost)
  assert.equal(hasDocumentHorizontalOverflow(subDoc, leafInShadow, document), true, "horizontal overflow on Shadow DOM host blocks Room takeover")
  const narrowBox = subDoc.createElement("div")
  Object.defineProperty(narrowBox, "scrollWidth", { configurable: true, get: () => 300 })
  Object.defineProperty(narrowBox, "clientWidth", { configurable: true, get: () => 300 })
  subDoc.body.appendChild(narrowBox)
  assert.equal(hasDocumentHorizontalOverflow(subDoc, narrowBox, document), false, "non-overflowing mirrored subtree allows forwarding")

  // Mounted InteractionBrowserRegion inside PaneStrip: untrusted synthetic wheel events never steer the Room,
  // while forwardStripWheel (invoked on real trusted wheel events in Chrome) switches panes cleanly.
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
  const regionEl = room.host.querySelector<HTMLElement>(".interaction-browser-region")!
  const crop = room.host.querySelector<HTMLElement>(".interaction-region-crop")!
  Object.defineProperty(crop, "scrollWidth", { configurable: true, get: () => 480 })
  Object.defineProperty(crop, "clientWidth", { configurable: true, get: () => 480 })

  // Untrusted synthetic wheel event must NOT switch panes.
  for (const frame of swipeFrames(100, 1)) {
    await act(async () => {
      crop.dispatchEvent(makeWheel(window, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
    })
  }
  assert.equal(room.selected(), "agent-1", "untrusted wheel events on Browser card must not steer the Room")

  // Forwarded horizontal swipe from regionRoot (after the previous blocked gesture ends) switches pane cleanly.
  for (const frame of swipeFrames(700, 1)) {
    await act(async () => {
      forwardStripWheel(regionEl, { dx: frame.dx, dy: frame.dy, deltaMode: 0, shiftKey: false, ctrlKey: false, at: frame.at })
    })
  }
  assert.equal(room.selected(), "agent-2", "forwarded trusted horizontal swipe from Browser card switches pane")

  // Video canvas (`bindBrowserCanvasWheel`) stays as on main: keeps sending horizontal scroll to remote Browser
  // because the client cannot know whether a video-streamed page can scroll sideways.
  const canvas = document.createElement("canvas")
  canvas.getBoundingClientRect = () => ({ left: 0, top: 0, width: 480, height: 240, right: 480, bottom: 240, x: 0, y: 0, toJSON() {} })
  crop.appendChild(canvas)
  const sent: Array<{ readonly delta_x?: number; readonly delta_y?: number }> = []
  const handlers: Array<(event: WheelEvent) => void> = []
  const origAdd = canvas.addEventListener.bind(canvas)
  canvas.addEventListener = ((type: string, listener: EventListenerOrEventListenerObject, options?: boolean | AddEventListenerOptions) => {
    if (type === "wheel" && typeof listener === "function") handlers.push(listener as (event: WheelEvent) => void)
    return origAdd(type, listener, options)
  }) as typeof canvas.addEventListener
  const release = bindBrowserCanvasWheel(canvas, input => sent.push(input as { delta_x?: number; delta_y?: number }), () => ({ width: 480, height: 240 }))
  t.after(release)
  assert.equal(handlers.length, 1)
  handlers[0]!({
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
  assert.equal(sent.filter(s => (s.delta_x ?? 0) > 0).length, 1, "video Browser canvas keeps horizontal scroll unchanged as on main")
})

test("Row 3289: untrusted HTML visual / App picture cannot steer the Room via postMessage", async t => {
  const readVisual = async () => ({ html: "<html><body><div>Chart</div></body></html>" })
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

  // visualDocument stays clean (no visual-wheel bridge that untrusted scripts could spoof).
  const docHtml = visualDocument("<html><body><div>Chart</div></body></html>", { appearance: "light", variables: {} })
  assert.doesNotMatch(docHtml, /visual-wheel/)

  // Forged postMessage from inside the sandboxed visual iframe must do nothing.
  await act(async () => {
    window.dispatchEvent(new window.MessageEvent("message", {
      source: iframe.contentWindow,
      data: { chariox: "visual-wheel", dx: 200, dy: 0, mode: 2, shift: true, epochAt: performance.timeOrigin + 100 },
    }))
  })
  assert.equal(room.selected(), "agent-1", "forged postMessage from visual iframe must never move the Room")
  assert.deepEqual(room.selectedLog, [])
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

test("Row 3289: real BrowserMirror2Renderer capture wheel hands off unscrollable horizontal swipes while preserving pageWheel, chariox-wheel, inner scrollers, diagonal scroll, and 1-pane Rooms", async t => {
  const region: RoomBrowserRegion = {
    tab_id: "tab-mirror2",
    generation: 1,
    document_id: "doc-mirror2",
    ref: "region-mirror2",
    origin: "https://example.test",
    rect: { x: 0, y: 0, width: 480, height: 240 },
    viewport_width: 480,
    viewport_height: 240,
  }
  const hostStub: RoomBrowserHost = {
    open: () => ({ client: new Promise(() => {}), close: async () => {} }),
  } as unknown as RoomBrowserHost

  const mountMirror2Card = async (roomAgents: readonly string[], pageWheel: boolean) => {
    const room = await mountStrip(t, id =>
      id === "agent-1"
        ? <InteractionBrowserRegion region={region} browser={{ host: hostStub, kernelId: "k1" as KernelId, openFullTab: () => {} }} onOpenFullTab={() => {}} />
        : <div data-text={id}>{id}</div>,
    roomAgents)
    const crop = room.host.querySelector<HTMLElement>(".interaction-region-crop")!
    Object.defineProperty(crop, "scrollWidth", { configurable: true, get: () => 480 })
    Object.defineProperty(crop, "clientWidth", { configurable: true, get: () => 480 })
    const mirrorHost = document.createElement("div")
    crop.appendChild(mirrorHost)
    const sent: Array<Record<string, unknown>> = []
    const renderer = new BrowserMirror2Renderer(mirrorHost, async action => {
      sent.push(action as unknown as Record<string, unknown>)
    })
    t.after(() => renderer.close())
    await renderer.ready()
    const readyDoc = renderer.frame.contentDocument as (Document & { getAnimations?: () => unknown[]; elementFromPoint?: (x: number, y: number) => Element | null }) | null
    if (readyDoc) {
      if (typeof readyDoc.getAnimations !== "function") {
        Object.defineProperty(readyDoc, "getAnimations", { configurable: true, value: () => [] })
      }
      if (typeof readyDoc.elementFromPoint !== "function") {
        Object.defineProperty(readyDoc, "elementFromPoint", { configurable: true, value: () => null })
      }
    }
    const nodes: Mirror2Record[] = [
      { id: "n1", parent: null, kind: "document" },
      { id: "n2", parent: "n1", kind: "element", tag: "html" },
      { id: "n3", parent: "n2", kind: "element", tag: "body" },
      { id: "n4", parent: "n3", kind: "element", tag: "div", attrs: { id: "plain" } },
      { id: "n5", parent: "n3", kind: "element", tag: "div", attrs: { id: "owned", "chariox-wheel": "1" } },
      { id: "n6", parent: "n3", kind: "element", tag: "div", attrs: { id: "wide-inner", style: "overflow-x: auto" } },
    ]
    const packet: Mirror2Packet = {
      wire: 2,
      subscription_id: "sub-1",
      tab_id: "tab-mirror2",
      generation: 1,
      document_id: "doc-mirror2",
      sequence: 1,
      base_sequence: null,
      reset: true,
      root: "n1",
      nodes,
      ops: [],
      scroll: [0, 0],
      focused: null,
      selection: null,
      resources: [],
      tiles: [],
      css_width: 480,
      css_height: 240,
      device_scale_factor: 1,
      page_wheel: pageWheel,
      snapshot_complete: true,
    }
    await renderer.apply(packet)
    ;(renderer as unknown as { navigation: { painted: boolean } }).navigation.painted = true
    const frameDoc = renderer.frame.contentDocument!
    const frameWin = renderer.frame.contentWindow!
    // Ensure clean 480x240 fitted root (no horizontal overflow on document) and wide inner scroller.
    for (const rootEl of [frameDoc.documentElement, frameDoc.body]) {
      if (rootEl) {
        Object.defineProperty(rootEl, "scrollWidth", { configurable: true, get: () => 480 })
        Object.defineProperty(rootEl, "clientWidth", { configurable: true, get: () => 480 })
        Object.defineProperty(rootEl, "scrollHeight", { configurable: true, get: () => 240 })
        Object.defineProperty(rootEl, "clientHeight", { configurable: true, get: () => 240 })
      }
    }
    const wideInner = frameDoc.getElementById("wide-inner")!
    Object.defineProperty(wideInner, "scrollWidth", { configurable: true, get: () => 1200 })
    Object.defineProperty(wideInner, "clientWidth", { configurable: true, get: () => 480 })
    wideInner.scrollLeft = 0
    return { room, sent, frameDoc, frameWin, renderer }
  }

  // 1) Fitted, unscrollable real Mirror2 page: trusted horizontal swipe switches pane without forwarding scroll to kernel.
  const fitted = await mountMirror2Card(agents, false)
  const plain = fitted.frameDoc.getElementById("plain")!
  for (const frame of swipeFrames(100, 1)) {
    await act(async () => {
      plain.dispatchEvent(makeWheel(fitted.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at, trusted: true }))
    })
  }
  assert.equal(fitted.room.selected(), "agent-2", "real Mirror2 unscrollable page must hand horizontal swipe to Room strip before forwardStep consumes it")
  assert.equal(fitted.sent.filter(a => a.kind === "scroll").length, 0, "Room-claimed horizontal swipe must not leak scroll packets to the remote page")

  // 2) Diagonal scroll over fitted Mirror2 page stays with page (0 switches).
  const diag = await mountMirror2Card(agents, false)
  const diagPlain = diag.frameDoc.getElementById("plain")!
  for (let i = 0; i < 6; i += 1) {
    await act(async () => {
      diagPlain.dispatchEvent(makeWheel(diag.frameWin, { deltaX: 35, deltaY: 25, at: 100 + i * 16, trusted: true }))
    })
  }
  assert.equal(diag.room.selected(), "agent-1", "diagonal scroll over Mirror2 card must stay with page")

  // 3) Inner horizontal scroller at left edge (scrollLeft = 0, swiping left): stays with page (0 switches).
  const innerEdge = await mountMirror2Card(agents, false)
  const wideInner = innerEdge.frameDoc.getElementById("wide-inner")!
  for (const frame of swipeFrames(100, -1)) {
    await act(async () => {
      wideInner.dispatchEvent(makeWheel(innerEdge.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at, trusted: true }))
    })
  }
  assert.equal(innerEdge.room.selected(), "agent-1", "wide inner horizontal scroller at edge must not switch Room panes")

  // 4) page_wheel = true: page owns the wheel -> stays with remote page, 0 Room switches.
  const pageOwned = await mountMirror2Card(agents, true)
  const ownedPlain = pageOwned.frameDoc.getElementById("plain")!
  for (const frame of swipeFrames(100, 1)) {
    await act(async () => {
      ownedPlain.dispatchEvent(makeWheel(pageOwned.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at, trusted: true }))
    })
  }
  assert.equal(pageOwned.room.selected(), "agent-1", "page_wheel=true must keep horizontal wheel on the remote page")
  assert.ok(pageOwned.sent.some(a => a.kind === "scroll"), "page_wheel=true must forward scroll packets to the remote page")

  // 5) chariox-wheel="1" subtree: subtree owns the wheel -> stays with remote page, 0 Room switches.
  const subtreeOwned = await mountMirror2Card(agents, false)
  const ownedSubtree = subtreeOwned.frameDoc.getElementById("owned")!
  for (const frame of swipeFrames(100, 1)) {
    await act(async () => {
      ownedSubtree.dispatchEvent(makeWheel(subtreeOwned.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at, trusted: true }))
    })
  }
  assert.equal(subtreeOwned.room.selected(), "agent-1", "chariox-wheel=\"1\" subtree must keep horizontal wheel on the remote page")
  assert.ok(subtreeOwned.sent.some(a => a.kind === "scroll"), "chariox-wheel=\"1\" subtree must forward scroll packets to the remote page")

  // 6) 1-pane Room: Mirror2 handoff is declined (0 switches, handoff event not prevented).
  const onePane = await mountMirror2Card(["agent-1"], false)
  let onePaneClaimed = 0
  onePane.room.host.addEventListener("chariox-mirror-wheel-handoff", ev => {
    if (ev.defaultPrevented) onePaneClaimed += 1
  })
  const onePanePlain = onePane.frameDoc.getElementById("plain")!
  for (const frame of swipeFrames(100, 1)) {
    await act(async () => {
      onePanePlain.dispatchEvent(makeWheel(onePane.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at, trusted: true }))
    })
  }
  assert.equal(onePane.room.selected(), "agent-1", "1-pane Room must not swallow horizontal wheel")
  assert.equal(onePaneClaimed, 0, "1-pane Room must decline Mirror2 wheel handoff")
})
