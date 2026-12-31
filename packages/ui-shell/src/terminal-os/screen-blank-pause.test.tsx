// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, useRef } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId, Navigator, OwnerViewStatus, RoomSession } from "@chariox/terminal-domain"
import { registerComposedFrame } from "../kernel-browser/composed-frame.js"
import { setPageScreenBlanked } from "./page-screen-blank.js"
import { useOutputPresentation } from "./use-output-presentation.js"
import { useOwnerView } from "./data/use-owner-view.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 8; i++) await Promise.resolve()
}

function setVisibilityState(state: "visible" | "hidden"): void {
  Object.defineProperty(document, "visibilityState", { value: state, configurable: true })
  document.dispatchEvent(new window.Event("visibilitychange"))
}

test("row 2692: useOutputPresentation does not clear unread while screen is blanked and acknowledges on wake", async t => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  const prevIO = window.IntersectionObserver
  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame
  const prevElementFromPoint = document.elementFromPoint

  setVisibilityState("visible")
  setPageScreenBlanked(true)

  const frames = new Map<number, FrameRequestCallback>()
  let nextFrame = 1
  const flushFrames = async () => {
    const batch = [...frames.entries()]
    frames.clear()
    for (const [, cb] of batch) cb(performance.now())
    await flushMicrotasks()
  }

  window.requestAnimationFrame = cb => {
    const id = nextFrame++
    frames.set(id, cb)
    return id
  }
  window.cancelAnimationFrame = id => { frames.delete(id) }
  window.IntersectionObserver = class FakeIntersectionObserver {
    private readonly cb: IntersectionObserverCallback
    constructor(cb: IntersectionObserverCallback) { this.cb = cb }
    observe(target: Element) {
      this.cb([{ target, isIntersecting: true } as IntersectionObserverEntry], this as unknown as IntersectionObserver)
    }
    unobserve() {}
    disconnect() {}
    takeRecords() { return [] }
    readonly root = null
    readonly rootMargin = ""
    readonly thresholds = [0]
  } as unknown as typeof IntersectionObserver

  let presentCalls = 0
  const session = {
    state: {
      get: () => ({ refreshing: false }),
      subscribe: () => () => {},
    },
    presentOutput: async () => {
      presentCalls += 1
      return { acknowledged: true }
    },
  } as unknown as RoomSession

  let tailEl: HTMLDivElement | null = null
  function Probe() {
    const tail = useRef<HTMLDivElement | null>(null)
    useOutputPresentation({ session, agentId: "a1", revision: "rev-1", unread: true, focused: true, tail })
    return (
      <div data-room-pane="a1">
        <div
          ref={node => {
            tail.current = node
            tailEl = node
            if (node) {
              node.getBoundingClientRect = () => ({ left: 10, top: 10, width: 100, height: 20, right: 110, bottom: 30, x: 10, y: 10, toJSON: () => ({}) })
            }
          }}
        />
      </div>
    )
  }

  document.elementFromPoint = () => tailEl

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    setPageScreenBlanked(false)
    if (prevVis) Object.defineProperty(document, "visibilityState", prevVis)
    else delete (document as { visibilityState?: string }).visibilityState
    window.IntersectionObserver = prevIO
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
    document.elementFromPoint = prevElementFromPoint
  })

  await act(async () => {
    root.render(<Probe />)
  })
  await act(async () => {
    await flushFrames()
  })

  // Screen is physically blanked (DPMS=Off) while document.visibilityState stays "visible": must NOT clear unread.
  assert.equal(presentCalls, 0, "blanked screen must not clear unread output")

  // Waking the screen acknowledges the visible unread output without requiring extra pointer/key input.
  await act(async () => {
    setPageScreenBlanked(false)
    await flushFrames()
  })
  assert.equal(presentCalls, 1, "unblanking the screen must acknowledge visible unread output")
})

test("row 2692: useOwnerView pauses 1 Hz stats publishing while screen is blanked and resumes on wake", async t => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame
  const prevSetInterval = window.setInterval
  const prevClearInterval = window.clearInterval
  const prevPerfNow = performance.now.bind(performance)

  setVisibilityState("visible")
  setPageScreenBlanked(false)

  let fakeNow = 10_000
  performance.now = () => fakeNow

  const frames = new Map<number, FrameRequestCallback>()
  let nextFrame = 1
  const flushFrames = async () => {
    const batch = [...frames.entries()]
    frames.clear()
    for (const [, cb] of batch) cb(fakeNow)
    await flushMicrotasks()
  }

  const intervals = new Map<number, () => void>()
  let nextInterval = 1
  const fireIntervals = async (advanceMs: number) => {
    fakeNow += advanceMs
    for (const cb of [...intervals.values()]) cb()
    await flushFrames()
  }

  window.requestAnimationFrame = cb => {
    const id = nextFrame++
    frames.set(id, cb)
    return id
  }
  window.cancelAnimationFrame = id => { frames.delete(id) }
  window.setInterval = ((cb: () => void) => {
    const id = nextInterval++
    intervals.set(id, cb)
    return id
  }) as unknown as typeof window.setInterval
  window.clearInterval = ((id: number) => { intervals.delete(id) }) as unknown as typeof window.clearInterval

  let publishCalls = 0
  const status: OwnerViewStatus = {
    generation: "1",
    tabId: "tab-1",
    snapshotWanted: 0,
    watchers: [{ agentId: "a1", name: "Agent" }],
  }
  const navigator = {
    watchKernelResource: (_kernelId: KernelId, _res: unknown, _params: unknown, _opts: unknown, onValue: (value: OwnerViewStatus) => void) => {
      onValue(status)
      return () => {}
    },
    requestKernel: async () => {
      publishCalls += 1
      return { OwnerViewStatus: status }
    },
    kernels: {
      subscribe: () => () => {},
    },
  } as unknown as Navigator

  const surfaceHost = document.body.appendChild(document.createElement("div"))
  const mountHost = document.body.appendChild(document.createElement("div"))
  const root = createRoot(mountHost)
  t.after(async () => {
    await act(async () => root.unmount())
    mountHost.remove()
    surfaceHost.remove()
    setPageScreenBlanked(false)
    if (prevVis) Object.defineProperty(document, "visibilityState", prevVis)
    else delete (document as { visibilityState?: string }).visibilityState
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
    window.setInterval = prevSetInterval
    window.clearInterval = prevClearInterval
    performance.now = prevPerfNow
  })

  const tabIdentity = () => "tab-1"
  function Probe() {
    useOwnerView(navigator, "k1", "owner-1", surfaceHost, tabIdentity)
    return null
  }

  await act(async () => {
    root.render(<Probe />)
  })
  await act(async () => {
    await flushFrames()
  })
  assert.ok(publishCalls >= 1, "initial visible publish should run")
  assert.equal(intervals.size, 1, "1 Hz stats timer should be active while visible")

  // Blank the phone screen while document.visibilityState remains "visible": timer must stop and zero publishes may fire.
  await act(async () => {
    setPageScreenBlanked(true)
    await flushFrames()
  })
  assert.equal(intervals.size, 0, "blanked screen must stop Owner View 1 Hz stats timer")
  const whileBlankedStart = publishCalls
  for (let i = 0; i < 4; i++) {
    await act(async () => { await fireIntervals(1_000) })
  }
  assert.equal(publishCalls - whileBlankedStart, 0, "blanked screen must not publish Owner View stats")

  // Wake the screen: 1 Hz timer restarts and publishing resumes.
  await act(async () => {
    setPageScreenBlanked(false)
    fakeNow += 1_100
    await flushFrames()
  })
  assert.equal(intervals.size, 1, "unblanking the screen must restart Owner View 1 Hz stats timer")
  assert.ok(publishCalls > whileBlankedStart, "unblanking the screen must resume Owner View publishing")
})

test("row 2692: useOwnerView still answers a picture request and publishes changed rows while screen is blanked, without 1 Hz stats", async t => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame
  const prevSetInterval = window.setInterval
  const prevClearInterval = window.clearInterval
  const prevPerfNow = performance.now.bind(performance)
  const prevCheckVis = window.HTMLElement.prototype.checkVisibility
  const prevGetContext = window.HTMLCanvasElement.prototype.getContext
  const prevToDataURL = window.HTMLCanvasElement.prototype.toDataURL

  setVisibilityState("visible")
  setPageScreenBlanked(false)

  let fakeNow = 20_000
  performance.now = () => fakeNow

  const frames = new Map<number, FrameRequestCallback>()
  let nextFrame = 1
  const flushFrames = async () => {
    const batch = [...frames.entries()]
    frames.clear()
    for (const [, cb] of batch) cb(fakeNow)
    await flushMicrotasks()
  }

  const intervals = new Map<number, () => void>()
  let nextInterval = 1
  window.requestAnimationFrame = cb => {
    const id = nextFrame++
    frames.set(id, cb)
    return id
  }
  window.cancelAnimationFrame = id => { frames.delete(id) }
  window.setInterval = ((cb: () => void) => {
    const id = nextInterval++
    intervals.set(id, cb)
    return id
  }) as unknown as typeof window.setInterval
  window.clearInterval = ((id: number) => { intervals.delete(id) }) as unknown as typeof window.clearInterval

  window.HTMLElement.prototype.checkVisibility = () => true
  window.HTMLCanvasElement.prototype.getContext = (() => ({
    fillStyle: "",
    fillRect: () => {},
    drawImage: () => {},
  })) as unknown as typeof HTMLCanvasElement.prototype.getContext
  window.HTMLCanvasElement.prototype.toDataURL = () => "data:image/jpeg;base64,AAAA"

  type PublishPayload = {
    readonly rows: { readonly navigator: readonly string[]; readonly settings: readonly string[] }
    readonly browser?: unknown
    readonly snapshot?: { readonly request: number; readonly tab_id: string; readonly source: string; readonly jpeg_base64: string }
  }
  const publishes: PublishPayload[] = []
  let onStatus: ((value: OwnerViewStatus) => void) | null = null
  let currentStatus: OwnerViewStatus = {
    generation: "1",
    tabId: "tab-1",
    snapshotWanted: 0,
    watchers: [{ agentId: "a1", name: "Agent" }],
  }
  const navigator = {
    watchKernelResource: (_kernelId: KernelId, _res: unknown, _params: unknown, _opts: unknown, onValue: (value: OwnerViewStatus) => void) => {
      onStatus = onValue
      onValue(currentStatus)
      return () => {}
    },
    requestKernel: async (_kernelId: KernelId, request: { OwnerView?: PublishPayload }) => {
      if (request.OwnerView) publishes.push(request.OwnerView)
      return { OwnerViewStatus: currentStatus }
    },
    kernels: {
      subscribe: () => () => {},
    },
  } as unknown as Navigator

  const surfaceHost = document.body.appendChild(document.createElement("div"))
  const navSurface = document.createElement("div")
  navSurface.setAttribute("data-owner-view-surface", "navigator")
  const rowEl = document.createElement("div")
  rowEl.setAttribute("data-owner-view-row", "")
  rowEl.textContent = "Room Alpha"
  navSurface.appendChild(rowEl)
  surfaceHost.appendChild(navSurface)

  const paneEl = document.createElement("div")
  paneEl.setAttribute("data-browser-tab", "tab-b1")
  paneEl.setAttribute("data-paint-mode", "video")
  paneEl.getBoundingClientRect = () => ({ left: 0, top: 0, width: 200, height: 100, right: 200, bottom: 100, x: 0, y: 0, toJSON: () => ({}) })
  const canvasEl = document.createElement("canvas")
  canvasEl.className = "screenshot-kernel-browser-surface"
  canvasEl.width = 100
  canvasEl.height = 50
  paneEl.appendChild(canvasEl)
  surfaceHost.appendChild(paneEl)
  const stopComposed = registerComposedFrame(canvasEl, () => {})

  const mountHost = document.body.appendChild(document.createElement("div"))
  const root = createRoot(mountHost)
  t.after(async () => {
    stopComposed()
    await act(async () => root.unmount())
    mountHost.remove()
    surfaceHost.remove()
    setPageScreenBlanked(false)
    if (prevVis) Object.defineProperty(document, "visibilityState", prevVis)
    else delete (document as { visibilityState?: string }).visibilityState
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
    window.setInterval = prevSetInterval
    window.clearInterval = prevClearInterval
    performance.now = prevPerfNow
    window.HTMLElement.prototype.checkVisibility = prevCheckVis
    window.HTMLCanvasElement.prototype.getContext = prevGetContext
    window.HTMLCanvasElement.prototype.toDataURL = prevToDataURL
  })

  const tabIdentity = () => "tab-1"
  function Probe() {
    useOwnerView(navigator, "k1", "owner-1", surfaceHost, tabIdentity)
    return null
  }

  await act(async () => { root.render(<Probe />) })
  await act(async () => { await flushFrames() })
  assert.equal(publishes.length, 1, "initial visible publish should run")
  assert.ok(publishes[0]?.browser !== undefined, "initial visible publish should include browser stats")

  // Blank the screen: 1 Hz timer stops, yet changed rows and picture requests must still publish without browser stats.
  await act(async () => {
    setPageScreenBlanked(true)
    await flushFrames()
  })
  assert.equal(intervals.size, 0, "blanked screen must stop 1 Hz stats timer")

  // 1) Changed row while blanked must publish updated rows, without browser stats.
  fakeNow += 2_000
  await act(async () => {
    rowEl.textContent = "Room Beta"
    await flushMicrotasks()
    await flushFrames()
  })
  const afterRow = publishes.at(-1)
  assert.equal(publishes.length, 2, "changed row while screen is blanked must still publish")
  assert.deepEqual(afterRow?.rows.navigator, ["Room Beta"], "published rows while blanked must carry the updated row")
  assert.equal(afterRow?.browser, undefined, "row publish while blanked must not carry 1 Hz browser stats")

  // 2) Open picture request while blanked must still be answered with a snapshot, without browser stats.
  fakeNow += 2_000
  currentStatus = { ...currentStatus, snapshotWanted: 1 }
  await act(async () => {
    onStatus?.(currentStatus)
  })
  await act(async () => {
    await flushFrames()
    await flushMicrotasks()
    await flushFrames()
  })
  const afterPic = publishes.at(-1)
  assert.ok(afterPic?.snapshot, "open picture request while screen is blanked must still be answered")
  assert.equal(afterPic?.snapshot?.request, 1)
  assert.equal(afterPic?.snapshot?.tab_id, "tab-b1")
  assert.equal(afterPic?.snapshot?.source, "viewer_canvas")
  assert.equal(afterPic?.snapshot?.jpeg_base64, "AAAA")
  assert.equal(afterPic?.browser, undefined, "picture publish while blanked must not carry 1 Hz browser stats")
  assert.equal(intervals.size, 0, "1 Hz stats timer must remain stopped while screen is blanked")
})
