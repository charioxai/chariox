// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"

const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "https://example.test/" })
Object.defineProperty(globalThis, "window", { value: dom.window, configurable: true })
Object.defineProperty(globalThis, "document", { value: dom.window.document, configurable: true })
Object.defineProperty(globalThis, "HTMLElement", { value: dom.window.HTMLElement, configurable: true })
Object.defineProperty(globalThis, "Node", { value: dom.window.Node, configurable: true })
Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", { value: true, configurable: true })

import { act, useRef } from "react"
import { createRoot } from "react-dom/client"
import { readPanePlace, savePanePlace, type PaneAddress } from "@chariox/terminal-os-model"
import type { KernelId } from "@chariox/terminal-domain"
import { setPageScreenBlanked } from "./page-screen-blank.js"
import { PanePlaceContext, usePanePlace, type PaneHistory } from "./use-pane-place.js"

type ClientStorage = Parameters<typeof savePanePlace>[0]

function makeStorage(): { storage: ClientStorage; store: Map<string, string> } {
  const store = new Map<string, string>()
  return {
    store,
    storage: {
      read(key) {
        const raw = store.get(key.name)
        return raw === undefined ? undefined : key.parse(raw)
      },
      write(key, value) {
        store.set(key.name, key.serialize(value))
        return { saved: true }
      },
    },
  }
}

function createRafHarness() {
  let nextId = 1
  const pending = new Map<number, FrameRequestCallback>()
  let requested = 0
  let cancelled = 0
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => {
    requested += 1
    const id = nextId++
    pending.set(id, cb)
    return id
  }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = ((id: number) => {
    if (pending.delete(id)) cancelled += 1
  }) as typeof window.cancelAnimationFrame
  return {
    get pendingCount() { return pending.size },
    get requested() { return requested },
    get cancelled() { return cancelled },
    stepFrame() {
      const entries = [...pending.entries()]
      pending.clear()
      for (const [, cb] of entries) cb(performance.now())
    },
    restore() {
      window.requestAnimationFrame = prevRAF
      window.cancelAnimationFrame = prevCAF
    },
  }
}

function setupPaneGeometry(pane: HTMLDivElement, t1: HTMLDivElement, t2: HTMLDivElement, getScrollTop: () => number, setScrollTop: (v: number) => void, onMeasure?: () => void) {
  Object.defineProperty(pane, "clientHeight", { configurable: true, get: () => (pane.isConnected && !pane.hidden ? 400 : 0) })
  Object.defineProperty(pane, "clientWidth", { configurable: true, get: () => (pane.isConnected && !pane.hidden ? 360 : 0) })
  Object.defineProperty(pane, "scrollHeight", { configurable: true, get: () => 2000 })
  Object.defineProperty(pane, "scrollTop", { configurable: true, get: getScrollTop, set: setScrollTop })
  pane.getBoundingClientRect = () => ({ top: 0, bottom: pane.isConnected && !pane.hidden ? 400 : 0, left: 0, right: 360, width: pane.isConnected && !pane.hidden ? 360 : 0, height: pane.isConnected && !pane.hidden ? 400 : 0, x: 0, y: 0, toJSON() {} })
  t1.getBoundingClientRect = () => {
    onMeasure?.()
    const scrollTop = getScrollTop()
    return { top: -scrollTop, bottom: 200 - scrollTop, left: 0, right: 360, width: 360, height: 200, x: 0, y: -scrollTop, toJSON() {} }
  }
  t2.getBoundingClientRect = () => {
    onMeasure?.()
    const scrollTop = getScrollTop()
    return { top: 200 - scrollTop, bottom: 500 - scrollTop, left: 0, right: 360, width: 360, height: 300, x: 0, y: 200 - scrollTop, toJSON() {} }
  }
}

test("row 2765: usePanePlace does not spin requestAnimationFrame while unlaid-out or loading, and stops cleanly once restore stabilizes", async () => {
  const raf = createRafHarness()
  const prevHiddenDesc = Object.getOwnPropertyDescriptor(document, "hidden")
  const prevVisibilityDesc = Object.getOwnPropertyDescriptor(document, "visibilityState")
  Object.defineProperty(document, "hidden", { configurable: true, get: () => false })
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" })
  setPageScreenBlanked(false)

  const { storage } = makeStorage()
  const address: PaneAddress = { kernelId: "k1" as KernelId, roomId: "r1", agentId: "a1" }
  savePanePlace(storage, "p1", address, { turnId: "t2", offset: 60 })

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  let paneEl: HTMLDivElement | null = null
  let t1El: HTMLDivElement | null = null
  let t2El: HTMLDivElement | null = null
  let scrollTopVal = 0
  let placeWhere: (() => number | null) | null = null

  function Probe({ laidOut, history, turns }: { readonly laidOut: boolean; readonly history: PaneHistory; readonly turns: string }) {
    const area = useRef<HTMLDivElement>(null)
    const moved = useRef<(() => void) | null>(null)
    usePanePlace(area, where => { placeWhere = where; return true }, moved, address, laidOut, turns, history, () => {}, () => true)
    return (
      <div ref={node => { area.current = node; paneEl = node }}>
        <div ref={node => { t1El = node }} data-turn-id="t1" />
        <div ref={node => { t2El = node }} data-turn-id="t2" />
      </div>
    )
  }

  try {
    await act(async () => {
      root.render(
        <PanePlaceContext.Provider value={{ storage, principal: "p1" }}>
          <Probe laidOut={false} history="loading" turns="" />
        </PanePlaceContext.Provider>,
      )
    })
    assert.equal(paneEl !== null, true)
    assert.equal(t1El !== null, true)
    assert.equal(t2El !== null, true)
    setupPaneGeometry(paneEl!, t1El!, t2El!, () => scrollTopVal, v => { scrollTopVal = v })

    assert.equal(raf.pendingCount, 0, "unlaid-out pane with saved place must not schedule a restore rAF loop")
    assert.equal(raf.requested, 0, "unlaid-out pane must request zero rAF frames")

    await act(async () => {
      root.render(
        <PanePlaceContext.Provider value={{ storage, principal: "p1" }}>
          <Probe laidOut={true} history="loading" turns="" />
        </PanePlaceContext.Provider>,
      )
    })
    assert.equal(raf.pendingCount, 0, "loading pane with saved place must not schedule a restore rAF loop before target exists")

    await act(async () => {
      root.render(
        <PanePlaceContext.Provider value={{ storage, principal: "p1" }}>
          <Probe laidOut={true} history="whole" turns="t1,t2" />
        </PanePlaceContext.Provider>,
      )
    })
    assert.equal(placeWhere !== null, true, "once laid out and loaded, pane place must call place()")
    scrollTopVal = placeWhere!() ?? 0
    assert.equal(scrollTopVal, 260)
    assert.equal(raf.pendingCount, 1, "active restore hold should schedule restore stability check")

    raf.stepFrame()
    assert.equal(raf.pendingCount, 1, "first stable measurement schedules confirmation frame")
    raf.stepFrame()
    assert.equal(raf.pendingCount, 0, "once restore stabilizes, no further rAF frames may be scheduled")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    setPageScreenBlanked(false)
    raf.restore()
    if (prevHiddenDesc) Object.defineProperty(document, "hidden", prevHiddenDesc)
    if (prevVisibilityDesc) Object.defineProperty(document, "visibilityState", prevVisibilityDesc)
  }
})

test("row 2765: usePanePlace cancels restore rAF while document is hidden or phone screen is blanked and resumes on wake", async () => {
  const raf = createRafHarness()
  const prevHiddenDesc = Object.getOwnPropertyDescriptor(document, "hidden")
  const prevVisibilityDesc = Object.getOwnPropertyDescriptor(document, "visibilityState")
  let docHidden = false
  Object.defineProperty(document, "hidden", { configurable: true, get: () => docHidden })
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => (docHidden ? "hidden" : "visible") })
  setPageScreenBlanked(false)

  const { storage } = makeStorage()
  const address: PaneAddress = { kernelId: "k1" as KernelId, roomId: "r1", agentId: "a2" }
  savePanePlace(storage, "p1", address, { turnId: "t2", offset: 60 })

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  let paneEl: HTMLDivElement | null = null
  let t1El: HTMLDivElement | null = null
  let t2El: HTMLDivElement | null = null
  let scrollTopVal = 0
  let measures = 0
  let placeWhere: (() => number | null) | null = null

  function Probe() {
    const area = useRef<HTMLDivElement>(null)
    const moved = useRef<(() => void) | null>(null)
    usePanePlace(area, where => { placeWhere = where; return true }, moved, address, true, "t1,t2", "whole", () => {}, () => true)
    return (
      <div ref={node => { area.current = node; paneEl = node }}>
        <div ref={node => { t1El = node }} data-turn-id="t1" />
        <div ref={node => { t2El = node }} data-turn-id="t2" />
      </div>
    )
  }

  try {
    await act(async () => {
      root.render(
        <PanePlaceContext.Provider value={{ storage, principal: "p1" }}>
          <Probe />
        </PanePlaceContext.Provider>,
      )
    })
    assert.equal(paneEl !== null, true)
    assert.equal(t1El !== null, true)
    assert.equal(t2El !== null, true)
    setupPaneGeometry(paneEl!, t1El!, t2El!, () => scrollTopVal, v => { scrollTopVal = v }, () => { measures += 1 })
    assert.equal(placeWhere !== null, true)
    scrollTopVal = placeWhere!() ?? 0
    assert.equal(raf.pendingCount, 1)

    // Hide document: restore rAF must pause immediately with zero pending frames.
    docHidden = true
    document.dispatchEvent(new window.Event("visibilitychange"))
    assert.equal(raf.pendingCount, 0, "hiding document must cancel active restore rAF loop")

    // Return visible: restore rAF resumes cleanly.
    docHidden = false
    document.dispatchEvent(new window.Event("visibilitychange"))
    assert.equal(raf.pendingCount, 1, "returning visible must resume pending restore hold")

    // Blank phone screen (document.hidden stays false): restore rAF must cancel and do zero layout reads.
    const measuresBeforeBlank = measures
    setPageScreenBlanked(true)
    assert.equal(raf.pendingCount, 0, "blanking phone screen must cancel active restore rAF loop")
    raf.stepFrame()
    assert.equal(measures, measuresBeforeBlank, "blanked phone screen must perform zero layout measurements")

    // Wake phone screen: restore resumes and finishes in 2 stable frames.
    setPageScreenBlanked(false)
    assert.equal(raf.pendingCount, 1, "waking phone screen must resume pending restore hold")
    raf.stepFrame()
    raf.stepFrame()
    assert.equal(raf.pendingCount, 0, "restore completes cleanly after wake")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    setPageScreenBlanked(false)
    raf.restore()
    if (prevHiddenDesc) Object.defineProperty(document, "hidden", prevHiddenDesc)
    if (prevVisibilityDesc) Object.defineProperty(document, "visibilityState", prevVisibilityDesc)
  }
})

test("row 2765: usePanePlace flushes pending debounced scroll capture immediately when phone screen blanks", async () => {
  const raf = createRafHarness()
  const prevHiddenDesc = Object.getOwnPropertyDescriptor(document, "hidden")
  const prevVisibilityDesc = Object.getOwnPropertyDescriptor(document, "visibilityState")
  Object.defineProperty(document, "hidden", { configurable: true, get: () => false })
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" })
  setPageScreenBlanked(false)

  const { storage } = makeStorage()
  const address: PaneAddress = { kernelId: "k1" as KernelId, roomId: "r1", agentId: "a3" }

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  let paneEl: HTMLDivElement | null = null
  let t1El: HTMLDivElement | null = null
  let t2El: HTMLDivElement | null = null
  let scrollTopVal = 0

  function Probe() {
    const area = useRef<HTMLDivElement>(null)
    const moved = useRef<(() => void) | null>(null)
    usePanePlace(area, () => false, moved, address, true, "t1,t2", "whole", () => {}, () => true)
    return (
      <div ref={node => { area.current = node; paneEl = node }}>
        <div ref={node => { t1El = node }} data-turn-id="t1" />
        <div ref={node => { t2El = node }} data-turn-id="t2" />
      </div>
    )
  }

  try {
    await act(async () => {
      root.render(
        <PanePlaceContext.Provider value={{ storage, principal: "p1" }}>
          <Probe />
        </PanePlaceContext.Provider>,
      )
    })
    assert.equal(paneEl !== null, true)
    assert.equal(t1El !== null, true)
    assert.equal(t2El !== null, true)
    setupPaneGeometry(paneEl!, t1El!, t2El!, () => scrollTopVal, v => { scrollTopVal = v })

    // Scroll to t1 offset 40, then burst-scroll to t2 offset 60 before trailing rAF or 200ms timer fires.
    scrollTopVal = 40
    paneEl!.dispatchEvent(new window.Event("scroll"))
    scrollTopVal = 260
    paneEl!.dispatchEvent(new window.Event("scroll"))
    assert.equal(readPanePlace(storage, "p1", address), undefined, "debounced save has not flushed yet")

    // Phone screen blanks while document.hidden stays false: pending scroll capture must flush immediately.
    setPageScreenBlanked(true)
    assert.deepEqual(readPanePlace(storage, "p1", address), { turnId: "t2", offset: 60 }, "phone screen blank must flush pending scroll position")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    setPageScreenBlanked(false)
    raf.restore()
    if (prevHiddenDesc) Object.defineProperty(document, "hidden", prevHiddenDesc)
    if (prevVisibilityDesc) Object.defineProperty(document, "visibilityState", prevVisibilityDesc)
  }
})
