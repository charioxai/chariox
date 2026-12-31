// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3289 (Draft 2): real RoomWindow + real side-by-side BrowserMirror2Renderer pane wheel handoff.
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act, useState } from "react"
import { createRoot } from "react-dom/client"
import { createStore } from "@chariox/terminal-domain"
import { phoneMediaQuery } from "@chariox/terminal-os-model"
import { mirrorWheelHandoffEvent } from "../kernel-browser/mirror-wheel-handoff.js"
import { BrowserMirror2Renderer } from "../kernel/browser-mirror2.js"
import type { Mirror2Packet, Mirror2Record } from "../kernel/browser-mirror2-types.js"
import { CarryProvider } from "./carry-state.js"
import { PasskeyContext } from "./passkey-context.js"
import { RoomWindow } from "./room-window.js"

Object.assign(globalThis, {
  IS_REACT_ACT_ENVIRONMENT: true,
  MutationObserver: window.MutationObserver,
})

function defineProp(t: TestContext, target: object, name: string, descriptor: PropertyDescriptor) {
  const before = Object.getOwnPropertyDescriptor(target, name)
  Object.defineProperty(target, name, { configurable: true, ...descriptor })
  t.after(() => {
    if (before) Object.defineProperty(target, name, before)
    else Reflect.deleteProperty(target, name)
  })
}

function makeTrustedWheel(
  win: Window,
  opts: { readonly deltaX?: number; readonly deltaY?: number; readonly deltaMode?: number; readonly shiftKey?: boolean; readonly at: number },
): WheelEvent {
  const WheelCtor = (win as unknown as { WheelEvent: typeof WheelEvent }).WheelEvent
  const event = new WheelCtor("wheel", {
    bubbles: true,
    cancelable: true,
    composed: true,
    deltaX: opts.deltaX ?? 0,
    deltaY: opts.deltaY ?? 0,
    deltaMode: opts.deltaMode ?? 0,
    shiftKey: opts.shiftKey ?? false,
  })
  Object.defineProperty(event, "timeStamp", { configurable: true, value: opts.at })
  const implSym = Object.getOwnPropertySymbols(event).find(sym => sym.description === "impl")
  if (implSym) {
    const impl = (event as unknown as Record<symbol, object>)[implSym]!
    Object.defineProperty(impl, "isTrusted", { configurable: true, get: () => true, set() {} })
  } else {
    Object.defineProperty(event, "isTrusted", { configurable: true, value: true })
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

const makeAgent = (id: string, name: string) => ({ id, name, provider: "codex", model: "gpt-5", hidden: false, status: "idle" as const, unread: false, banners: [] })
const none = createStore<readonly never[]>([])
const nothing = createStore<Record<string, never>>({})

async function mountRealRoomWithMirror2Browser(
  t: TestContext,
  opts: {
    readonly agentIds: readonly string[]
    readonly pageWheel?: boolean
    readonly viewsFullScreen?: boolean
    readonly initialWideScrollLeft?: number
  },
) {
  defineProp(t, window, "requestAnimationFrame", { value: () => 1 })
  defineProp(t, window, "cancelAnimationFrame", { value: () => {} })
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

  const agents = opts.agentIds.map((id, idx) => makeAgent(id, `Agent ${idx + 1}`))
  const state = createStore({
    phase: "ready",
    title: "Room Browser Scroll",
    viewerOwnsRoom: true,
    agents,
    transcripts: Object.fromEntries(agents.map(entry => [entry.id, { turns: [], blobErrors: {} }])),
    interactions: [],
    decisions: [],
    operationStatuses: [],
    trees: [],
    waits: [],
    sudoWindows: [],
    setup: [],
    work: [],
    roomNotices: [],
  })
  const session = {
    kernelId: "k1",
    roomId: "r1",
    state,
    stops: createStore({ waits: [], wakes: [], prompts: [] }),
    refresh: async () => {},
    refreshHistory: async () => {},
    showing: () => {},
    followAgents: () => ({ update: () => {}, release: () => {} }),
    attachment: () => null,
    markRead: () => {},
    close: () => {},
  }
  const navigator = {
    kernels: createStore({ byId: { k1: { id: "k1", name: "Studio", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" }, serviceTierSupported: false } }, order: ["k1"] }),
    launch: createStore({ byKernel: { k1: { catalog: null, accountCatalogs: {}, agentConfigurations: {}, refreshing: false } } }),
    agents: createStore({ k1: { r1: agents } }),
    rooms: createStore({ byKernel: {} }),
    stops: { turns: none, ends: none, stop: async () => {} },
    prompts: {
      creationIssues: nothing,
      pending: none,
      failures: none,
      settingRefusals: none,
      queueChanges: none,
      pendingDeletes: none,
      pendingSpawns: none,
      configurationChanges: createStore(null),
      pendingSettings: createStore(new Map()),
      afterTurn: createStore(new Map()),
      configurationSnapshot: () => null,
      withPendingSettings: (_agent: unknown, value: unknown) => value,
      configuration: async () => ({ provider: "codex", model: "gpt-5" }),
      removedNow: () => false,
      hiddenNow: (_agent: unknown, reported: boolean) => reported,
    },
    warmLaunch: () => {},
    rememberAgentConfiguration: () => {},
    openRoomSession: () => session,
    openViewLink: () => ({ status: () => ({ state: "closed", protocol: null }), onStatus: () => () => {}, onEvent: () => () => {}, send: async () => ({}), close: () => {} }),
  }

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  const hub = { state: createStore({ entries: [], focus: null }), installFailures: none, retain: () => () => {} }
  const views = { select: () => {}, open: () => {}, closeTile: () => {}, arrange: () => {}, move: () => {}, fullScreen: () => {}, resize: () => {}, remove: () => {}, openApp: () => {}, workflow: () => {}, filesSplit: () => {} }
  let currentSelected: string | null = opts.agentIds[0]!
  const selectedLog: string[] = []

  function Harness() {
    const [addressed, setAddressed] = useState<string | null>(opts.agentIds[0]!)
    currentSelected = addressed
    const tab = {
      id: "t-r1",
      kind: "room" as const,
      title: "Room Browser Scroll",
      kernel: "k1",
      roomId: "r1",
      promptAgentId: addressed,
      openViews: ["browser"],
      panelSection: "browser",
      secondaryViewGroups: [{ ids: ["browser"], active: "browser" }],
      secondaryViewsFullScreen: opts.viewsFullScreen === true,
    }
    return (
      <div className="terminal-os">
        <CarryProvider state={null} change={undefined} navigator={navigator as never}>
          <PasskeyContext.Provider value={hub as never}>
            <RoomWindow
              {...({
                navigator,
                focused: true,
                deskActive: true,
                prepared: { room: session },
                onClose: () => {},
                onRenamed: () => {},
                storage: null,
                principal: "u1",
                rememberedPrincipal: "u1",
                views,
                onTarget: (id: string | null) => {
                  if (id) selectedLog.push(id)
                  setAddressed(id)
                },
                tab,
              } as unknown as Parameters<typeof RoomWindow>[0])}
            />
          </PasskeyContext.Provider>
        </CarryProvider>
      </div>
    )
  }

  await act(async () => root.render(<Harness />))
  const browserSection = host.querySelector<HTMLElement>(".workspace-surface.workspace-browser")!
  assert.ok(browserSection, "real RoomWindow must render .workspace-surface.workspace-browser")
  assert.equal(browserSection.closest(".room-strip"), null, "real-app topology: Room Browser pane sits outside .room-strip")

  const mirrorHost = document.createElement("div")
  browserSection.appendChild(mirrorHost)
  const sent: Array<Record<string, unknown>> = []
  const renderer = new BrowserMirror2Renderer(mirrorHost, async action => {
    sent.push(action as unknown as Record<string, unknown>)
  })
  t.after(() => renderer.close())
  await renderer.ready()
  const readyDoc = renderer.frame.contentDocument as (Document & { getAnimations?: () => unknown[]; elementFromPoint?: (x: number, y: number) => Element | null }) | null
  if (readyDoc) {
    if (typeof readyDoc.getAnimations !== "function") Object.defineProperty(readyDoc, "getAnimations", { configurable: true, value: () => [] })
    if (typeof readyDoc.elementFromPoint !== "function") Object.defineProperty(readyDoc, "elementFromPoint", { configurable: true, value: () => null })
    const frameProto = readyDoc.defaultView?.HTMLElement?.prototype
    if (frameProto && typeof frameProto.scrollTo !== "function") {
      Object.defineProperty(frameProto, "scrollTo", {
        configurable: true,
        value(this: HTMLElement, x: number | ScrollToOptions, y?: number) {
          if (typeof x === "number") { this.scrollLeft = x; this.scrollTop = y ?? 0 }
          else if (x) { if (typeof x.left === "number") this.scrollLeft = x.left; if (typeof x.top === "number") this.scrollTop = x.top }
        },
      })
    }
    const pendingRafs = new Set<ReturnType<typeof setTimeout>>()
    defineProp(t, globalThis, "requestAnimationFrame", {
      value: (cb: FrameRequestCallback) => {
        const id = setTimeout(() => { pendingRafs.delete(id); cb(performance.now()) }, 16)
        pendingRafs.add(id)
        return id as unknown as number
      },
    })
    defineProp(t, globalThis, "cancelAnimationFrame", {
      value: (id: number) => {
        const timer = id as unknown as ReturnType<typeof setTimeout>
        pendingRafs.delete(timer)
        clearTimeout(timer)
      },
    })
    t.after(() => {
      for (const id of pendingRafs) clearTimeout(id)
      pendingRafs.clear()
    })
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
    subscription_id: "sub-room-browser",
    tab_id: "tab-room-browser",
    generation: 1,
    document_id: "doc-room-browser",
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
    page_wheel: opts.pageWheel === true,
    snapshot_complete: true,
  }
  await renderer.apply(packet)
  ;(renderer as unknown as { navigation: { painted: boolean } }).navigation.painted = true
  const frameDoc = renderer.frame.contentDocument!
  const frameWin = renderer.frame.contentWindow!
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
  wideInner.scrollLeft = opts.initialWideScrollLeft ?? 100

  return {
    host,
    selected: () => currentSelected,
    selectedLog,
    sent,
    frameDoc,
    frameWin,
    wideInner,
  }
}

test("Row 3289 (Draft 2): real RoomWindow side-by-side Mirror2 Browser pane hands off fitted swipes with zero DOM walk on vertical scroll", async t => {
  const env = await mountRealRoomWithMirror2Browser(t, { agentIds: ["a1", "a2", "a3"] })
  const plain = env.frameDoc.getElementById("plain")!

  // Sideways-first fast path: plain vertical scroll calls getComputedStyle 0 times in the handoff handler.
  let styleCalls = 0
  const origStyle = env.frameWin.getComputedStyle.bind(env.frameWin)
  env.frameWin.getComputedStyle = ((el: Element, pseudo?: string | null) => {
    styleCalls += 1
    return origStyle(el, pseudo)
  }) as typeof env.frameWin.getComputedStyle
  let verticalHandoffStyleCalls = 0
  env.host.addEventListener(mirrorWheelHandoffEvent, () => { verticalHandoffStyleCalls = styleCalls })
  await act(async () => {
    plain.dispatchEvent(makeTrustedWheel(env.frameWin, { deltaX: 0, deltaY: 120, at: 10 }))
  })
  assert.equal(verticalHandoffStyleCalls, 0, "plain vertical scroll must skip horizontal overflow DOM walk")
  env.frameWin.getComputedStyle = origStyle

  // After the vertical gesture ends (>= 220ms), a fitted unscrollable mirrored page hands off a horizontal swipe with 0 leaked scroll packets.
  for (const frame of swipeFrames(300, 1)) {
    await act(async () => {
      plain.dispatchEvent(makeTrustedWheel(env.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
    })
  }
  assert.equal(env.selected(), "a2", "real RoomWindow side-by-side Mirror2 Browser pane must switch panes on fitted page")
  assert.equal(env.sent.filter(a => a.kind === "scroll").length, 0, "Room-claimed swipe must not leak scroll packets to the remote page")
})

test("Row 3289 (Draft 2): a page that can still scroll sideways keeps the swipe AND its entire run-out after hitting the edge never moves the Room", async t => {
  const env = await mountRealRoomWithMirror2Browser(t, { agentIds: ["a1", "a2", "a3"], initialWideScrollLeft: 100 })
  // First select a2 so swiping left would move to a1 if leaked.
  const plain = env.frameDoc.getElementById("plain")!
  for (const frame of swipeFrames(0, 1)) {
    await act(async () => {
      plain.dispatchEvent(makeTrustedWheel(env.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
    })
  }
  assert.equal(env.selected(), "a2")

  // Swipe left starting on wide-inner at scrollLeft = 100; after two frames scrollLeft hits 0 (the edge),
  // followed by a long 1.2s inertial run-out at scrollLeft = 0 -> MUST NOT move the Room!
  const swipeThatHitsEdge = [
    { at: 600, dx: -50, dy: 1, nextScrollLeft: 50 },
    { at: 616, dx: -60, dy: 1, nextScrollLeft: 0 },
    // Now at edge (scrollLeft = 0): remainder of swipe + long run-out (> 140px total!)
    { at: 632, dx: -65, dy: 1, nextScrollLeft: 0 },
    { at: 648, dx: -55, dy: 0, nextScrollLeft: 0 },
    { at: 664, dx: -45, dy: 0, nextScrollLeft: 0 },
    { at: 680, dx: -35, dy: 0, nextScrollLeft: 0 },
    { at: 700, dx: -25, dy: 0, nextScrollLeft: 0 },
    { at: 740, dx: -15, dy: 0, nextScrollLeft: 0 },
    { at: 800, dx: -8, dy: 0, nextScrollLeft: 0 },
    { at: 880, dx: -4, dy: 0, nextScrollLeft: 0 },
    { at: 960, dx: -2, dy: 0, nextScrollLeft: 0 },
  ]
  for (const step of swipeThatHitsEdge) {
    await act(async () => {
      env.wideInner.dispatchEvent(makeTrustedWheel(env.frameWin, { deltaX: step.dx, deltaY: step.dy, at: step.at }))
    })
    env.wideInner.scrollLeft = step.nextScrollLeft
  }
  assert.equal(env.selected(), "a2", "run-out of a swipe that began scrolling sideways in the page must NEVER move the Room")

  // After the swipe's run-out ends (>= 400ms silence), a fresh swipe left starting already at scrollLeft = 0
  // (where the page can no longer scroll left) moves the Room cleanly to a1.
  for (const frame of swipeFrames(1500, -1)) {
    await act(async () => {
      env.wideInner.dispatchEvent(makeTrustedWheel(env.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
    })
  }
  assert.equal(env.selected(), "a1", "a fresh swipe starting at the scroll edge with no sideways room left moves the Room")
})

test("Row 3289 (Draft 2): 1-pane Room, fullscreen Browser, diagonal scroll, pageWheel, and chariox-wheel stay unchanged from main", async t => {
  await t.test("1-pane Room keeps everything as on main", async st => {
    const solo = await mountRealRoomWithMirror2Browser(st, { agentIds: ["a1"] })
    let soloClaimed = 0
    solo.host.addEventListener(mirrorWheelHandoffEvent, ev => { if (ev.defaultPrevented) soloClaimed += 1 })
    const soloPlain = solo.frameDoc.getElementById("plain")!
    for (const frame of swipeFrames(100, 1)) {
      await act(async () => {
        soloPlain.dispatchEvent(makeTrustedWheel(solo.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
      })
    }
    assert.equal(solo.selected(), "a1")
    assert.equal(soloClaimed, 0, "1-pane Room must keep everything as on main")
  })

  await t.test("fullscreen Browser hiding the Room strip must not switch hidden panes", async st => {
    const fs = await mountRealRoomWithMirror2Browser(st, { agentIds: ["a1", "a2", "a3"], viewsFullScreen: true })
    const fsPlain = fs.frameDoc.getElementById("plain")!
    for (const frame of swipeFrames(100, 1)) {
      await act(async () => {
        fsPlain.dispatchEvent(makeTrustedWheel(fs.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
      })
    }
    assert.equal(fs.selected(), "a1", "fullscreen Browser must not switch hidden Room panes")
  })

  await t.test("diagonal scroll stays with page", async st => {
    const diag = await mountRealRoomWithMirror2Browser(st, { agentIds: ["a1", "a2", "a3"] })
    const diagPlain = diag.frameDoc.getElementById("plain")!
    for (let i = 0; i < 6; i += 1) {
      await act(async () => {
        diagPlain.dispatchEvent(makeTrustedWheel(diag.frameWin, { deltaX: 35, deltaY: 25, at: 100 + i * 16 }))
      })
    }
    assert.equal(diag.selected(), "a1", "diagonal scroll must stay with the Browser page")
  })

  await t.test("page_wheel = true stays with remote page", async st => {
    const pageOwned = await mountRealRoomWithMirror2Browser(st, { agentIds: ["a1", "a2", "a3"], pageWheel: true })
    const ownedPlain = pageOwned.frameDoc.getElementById("plain")!
    for (const frame of swipeFrames(100, 1)) {
      await act(async () => {
        ownedPlain.dispatchEvent(makeTrustedWheel(pageOwned.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
      })
    }
    assert.equal(pageOwned.selected(), "a1", "page_wheel=true must keep horizontal wheel on the remote page")
    assert.ok(pageOwned.sent.some(a => a.kind === "scroll"), "page_wheel=true must forward scroll packets to the remote page")
  })

  await t.test("chariox-wheel=\"1\" subtree stays with remote page", async st => {
    const subtree = await mountRealRoomWithMirror2Browser(st, { agentIds: ["a1", "a2", "a3"] })
    const ownedEl = subtree.frameDoc.getElementById("owned")!
    for (const frame of swipeFrames(100, 1)) {
      await act(async () => {
        ownedEl.dispatchEvent(makeTrustedWheel(subtree.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
      })
    }
    assert.equal(subtree.selected(), "a1", "chariox-wheel=\"1\" subtree must keep horizontal wheel on the remote page")
    assert.ok(subtree.sent.some(a => a.kind === "scroll"), "chariox-wheel=\"1\" subtree must forward scroll packets to the remote page")
  })
})

test("Row 3289 (Draft 2): open Shadow DOM scroller, RTL signed scroll range, and diagonal-then-sideways mixed run-out stay locked to the page", async t => {
  await t.test("open Shadow DOM inner scroller keeps horizontal wheel via composedTarget", async st => {
    const shadowEnv = await mountRealRoomWithMirror2Browser(st, { agentIds: ["a1", "a2", "a3"] })
    const shadowHost = shadowEnv.frameDoc.createElement("div")
    shadowEnv.frameDoc.body.appendChild(shadowHost)
    const shadowRoot = shadowHost.attachShadow({ mode: "open" })
    const shadowScroller = shadowEnv.frameDoc.createElement("div")
    shadowScroller.style.overflowX = "auto"
    Object.defineProperty(shadowScroller, "scrollWidth", { configurable: true, get: () => 1200 })
    Object.defineProperty(shadowScroller, "clientWidth", { configurable: true, get: () => 400 })
    shadowScroller.scrollLeft = 100
    const shadowLeaf = shadowEnv.frameDoc.createElement("span")
    shadowScroller.appendChild(shadowLeaf)
    shadowRoot.appendChild(shadowScroller)
    for (const frame of swipeFrames(100, 1)) {
      await act(async () => {
        shadowLeaf.dispatchEvent(makeTrustedWheel(shadowEnv.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
      })
    }
    assert.equal(shadowEnv.selected(), "a1", "scrollable open Shadow DOM descendant must keep horizontal wheel instead of switching Room panes")
  })

  await t.test("RTL overflow scroller at scrollLeft=0 keeps left swipe", async st => {
    const rtlEnv = await mountRealRoomWithMirror2Browser(st, { agentIds: ["a1", "a2", "a3"] })
    const rtlPlain = rtlEnv.frameDoc.getElementById("plain")!
    for (const frame of swipeFrames(0, 1)) {
      await act(async () => {
        rtlPlain.dispatchEvent(makeTrustedWheel(rtlEnv.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
      })
    }
    assert.equal(rtlEnv.selected(), "a2")
    const rtlScroller = rtlEnv.frameDoc.createElement("div")
    rtlScroller.style.overflowX = "auto"
    rtlScroller.style.direction = "rtl"
    Object.defineProperty(rtlScroller, "scrollWidth", { configurable: true, get: () => 1200 })
    Object.defineProperty(rtlScroller, "clientWidth", { configurable: true, get: () => 400 })
    rtlScroller.scrollLeft = 0
    rtlEnv.frameDoc.body.appendChild(rtlScroller)
    for (const frame of swipeFrames(600, -1)) {
      await act(async () => {
        rtlScroller.dispatchEvent(makeTrustedWheel(rtlEnv.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
      })
    }
    assert.equal(rtlEnv.selected(), "a2", "RTL scroller at scrollLeft=0 must keep left swipe instead of switching Room panes")
  })

  await t.test("mixed diagonal-then-sideways run-out stays vertically locked until idle ends", async st => {
    const mixedEnv = await mountRealRoomWithMirror2Browser(st, { agentIds: ["a1", "a2", "a3"] })
    const mixedPlain = mixedEnv.frameDoc.getElementById("plain")!
    // Single diagonal sample locks vertical ownership; a long sideways tail (>= 220px > 140px threshold)
    // without an idle gap must stay latched to the page and never unlock mid-gesture.
    const mixedSamples = [
      { at: 100, dx: 35, dy: 25 },
      { at: 116, dx: 55, dy: 5 },
      { at: 132, dx: 55, dy: 5 },
      { at: 148, dx: 55, dy: 5 },
      { at: 164, dx: 55, dy: 5 },
    ]
    for (const s of mixedSamples) {
      await act(async () => {
        mixedPlain.dispatchEvent(makeTrustedWheel(mixedEnv.frameWin, { deltaX: s.dx, deltaY: s.dy, at: s.at }))
      })
    }
    assert.equal(mixedEnv.selected(), "a1", "diagonal scrolling that drifts sideways past pane threshold without an idle gap must stay latched to the page")

    for (const frame of swipeFrames(500, 1)) {
      await act(async () => {
        mixedPlain.dispatchEvent(makeTrustedWheel(mixedEnv.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
      })
    }
    assert.equal(mixedEnv.selected(), "a2", "fresh horizontal swipe after vertical gesture idle ends must switch panes")
  })
})

test("Row 3289 (Draft 2): untrusted wheel, overflow-x hidden/clip viewport, -2px opposite bounce mid-run-out, and zero handoff dispatch on vertical scroll", async t => {
  await t.test("untrusted WheelEvent (isTrusted: false) cannot steer the Room", async st => {
    const env = await mountRealRoomWithMirror2Browser(st, { agentIds: ["a1", "a2", "a3"] })
    const plain = env.frameDoc.getElementById("plain")!
    const WheelCtor = (env.frameWin as unknown as { WheelEvent: typeof WheelEvent }).WheelEvent
    for (const frame of swipeFrames(100, 1)) {
      await act(async () => {
        const ev = new WheelCtor("wheel", { bubbles: true, cancelable: true, deltaX: frame.dx, deltaY: frame.dy })
        Object.defineProperty(ev, "timeStamp", { configurable: true, value: frame.at })
        // Explicitly keep isTrusted === false (default for script-constructed events).
        plain.dispatchEvent(ev)
      })
    }
    assert.equal(env.selected(), "a1", "untrusted wheel events must never steer the Room strip")
  })

  await t.test("html/body overflow-x: hidden or clip with offscreen wide content still switches Room panes", async st => {
    for (const mode of ["body-hidden", "html-clip"] as const) {
      const env = await mountRealRoomWithMirror2Browser(st, { agentIds: ["a1", "a2", "a3"] })
      const root = env.frameDoc.documentElement
      Object.defineProperty(root, "scrollWidth", { configurable: true, get: () => 2400 })
      Object.defineProperty(root, "clientWidth", { configurable: true, get: () => 640 })
      root.scrollLeft = 0
      if (mode === "body-hidden") {
        // CSS Overflow 3: html overflow visible -> body overflow-x: hidden propagates to viewport.
        env.frameDoc.documentElement.style.overflowX = "visible"
        env.frameDoc.documentElement.style.overflowY = "visible"
        env.frameDoc.body.style.overflowX = "hidden"
      } else {
        env.frameDoc.documentElement.style.overflowX = "clip"
      }
      const plain = env.frameDoc.getElementById("plain")!
      for (const frame of swipeFrames(100, 1)) {
        await act(async () => {
          plain.dispatchEvent(makeTrustedWheel(env.frameWin, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
        })
      }
      assert.equal(env.selected(), "a2", `${mode} viewport cannot scroll sideways so right swipe must switch to a2`)
    }
  })

  await t.test("tiny -2px opposite bounce mid-run-out at page edge does not break page-scroll lock", async st => {
    const env = await mountRealRoomWithMirror2Browser(st, { agentIds: ["a1", "a2", "a3"] })
    const wide = env.frameDoc.createElement("div")
    wide.style.overflowX = "auto"
    Object.defineProperty(wide, "scrollWidth", { configurable: true, get: () => 1200 })
    Object.defineProperty(wide, "clientWidth", { configurable: true, get: () => 400 })
    wide.scrollLeft = 760
    env.frameDoc.body.appendChild(wide)

    // Scroll right to reach the right edge (800).
    for (const [at, dx] of [[0, 40], [16, 40]] as const) {
      await act(async () => {
        wide.dispatchEvent(makeTrustedWheel(env.frameWin, { deltaX: dx, deltaY: 0, at }))
      })
      wide.scrollLeft = 800
    }
    // At the right edge: tiny -2px opposite lift-bounce followed by continuing forward run-out.
    for (const [at, dx] of [[32, -2], [48, 70], [64, 70], [80, 60]] as const) {
      await act(async () => {
        wide.dispatchEvent(makeTrustedWheel(env.frameWin, { deltaX: dx, deltaY: 0, at }))
      })
    }
    assert.equal(env.selected(), "a1", "tiny -2px opposite bounce mid-run-out must not break page-scroll lock and switch panes")
  })

  await t.test("plain vertical scrolling dispatches zero mirrorWheelHandoffEvent events", async st => {
    const env = await mountRealRoomWithMirror2Browser(st, { agentIds: ["a1", "a2", "a3"] })
    const plain = env.frameDoc.getElementById("plain")!
    let handoffDispatches = 0
    const onHandoff = () => { handoffDispatches += 1 }
    env.host.addEventListener("chariox-mirror-wheel-handoff", onHandoff)
    st.after(() => env.host.removeEventListener("chariox-mirror-wheel-handoff", onHandoff))
    for (let i = 0; i < 10; i += 1) {
      await act(async () => {
        plain.dispatchEvent(makeTrustedWheel(env.frameWin, { deltaX: 0, deltaY: 45, at: i * 16 }))
      })
    }
    assert.equal(handoffDispatches, 0, "plain vertical wheel events must not allocate or dispatch mirrorWheelHandoffEvent")
  })

  await t.test("real 350ms main-thread stall mid-run-out over Browser pane never double-switches, while a 350ms alive pause switches cleanly", async st => {
    const env = await mountRealRoomWithMirror2Browser(st, { agentIds: ["a1", "a2", "a3"] })
    const plain = env.frameDoc.getElementById("plain")!
    const t0 = env.frameWin.performance.now()
    for (const [offset, dx] of [[0, 45], [16, 60], [32, 65]] as const) {
      await act(async () => {
        plain.dispatchEvent(makeTrustedWheel(env.frameWin, { deltaX: dx, deltaY: 1, at: t0 + offset }))
      })
    }
    assert.equal(env.selected(), "a2", "first swipe over Browser pane switches once to a2")

    // Real 350ms page stall: block the JS thread so zero animation frames run.
    const freezeStart = window.performance.now()
    while (window.performance.now() - freezeStart < 350) { /* intentionally stall main thread */ }

    const afterStall = env.frameWin.performance.now()
    for (const [i, dx] of [46, 38, 30, 24, 18, 12].entries()) {
      await act(async () => {
        plain.dispatchEvent(makeTrustedWheel(env.frameWin, { deltaX: dx, deltaY: 0, at: afterStall + i * 16 }))
      })
    }
    assert.equal(env.selected(), "a2", "decaying run-out over Browser pane after a real 350ms page stall must not switch a second pane")

    // Contrast: page stays alive for 350ms (animation frames tick) -> crisp second flick switches to a3.
    await new Promise(resolve => setTimeout(resolve, 350))
    const tSecond = env.frameWin.performance.now()
    for (const [i, dx] of [70, 60, 50, 35].entries()) {
      await act(async () => {
        plain.dispatchEvent(makeTrustedWheel(env.frameWin, { deltaX: dx, deltaY: 1, at: tSecond + i * 16 }))
      })
    }
    assert.equal(env.selected(), "a3", "second crisp flick over Browser pane after a real 350ms alive pause switches to a3")
  })
})
