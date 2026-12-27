// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, useRef } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId, Navigator, OwnerViewStatus, RoomSession } from "@chariox/terminal-domain"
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
