// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { RoomFileTooLarge } from "@chariox/terminal-domain"
import { PaneMentionContext } from "./pane-references.js"
import { imageReadRetryMs } from "./pane-images.js"
import { setPageScreenBlanked } from "./page-screen-blank.js"
import { HtmlVisualFrame, visualPollMs } from "./pane-visual-frame.js"

function setupDom(t: test.TestContext) {
  const dom = new JSDOM('<!doctype html><div class="terminal-os"><div id="app"></div></div>', { pretendToBeVisual: true })
  let visibility: DocumentVisibilityState = "visible"
  Object.defineProperty(dom.window.document, "visibilityState", {
    configurable: true,
    get: () => visibility,
  })
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => {
    t.mock.timers.reset()
    setPageScreenBlanked(false)
    await act(async () => root.unmount())
    dom.window.close()
  })
  const setVisibility = (next: DocumentVisibilityState) => {
    visibility = next
    dom.window.document.dispatchEvent(new dom.window.Event("visibilitychange"))
  }
  return { dom, doc: dom.window.document, root, setVisibility }
}

const flushMicrotasks = async () => {
  for (let i = 0; i < 6; i++) await Promise.resolve()
}

test("row 2761: already-loaded HtmlVisualFrame and terminal RoomFileTooLarge do not refetch on visibilitychange or screen wake", async t => {
  const { doc, root, setVisibility } = setupDom(t)
  let okReads = 0
  let largeReads = 0
  const readVisual = async (path: string) => {
    if (path === "ok.html") {
      okReads += 1
      return { path, html: "<h1>Loaded</h1>" }
    }
    largeReads += 1
    throw new RoomFileTooLarge()
  }

  await act(async () => root.render(
    <PaneMentionContext.Provider value={{ agents: [], go: () => {}, readVisual }}>
      <HtmlVisualFrame path="ok.html" caption="Loaded visual" />
      <HtmlVisualFrame path="huge.html" caption="Too large visual" />
    </PaneMentionContext.Provider>,
  ))
  await act(async () => { await flushMicrotasks() })
  assert.equal(okReads, 1, "loaded visual reads once initially")
  assert.equal(largeReads, 1, "too-large visual reads once initially")
  assert.equal(doc.querySelector("iframe") !== null, true, "loaded visual renders iframe")

  await act(async () => {
    setVisibility("hidden")
    setVisibility("visible")
    setPageScreenBlanked(true)
    setPageScreenBlanked(false)
    await flushMicrotasks()
  })
  assert.equal(okReads, 1, "loaded visual must not refetch when tab returns or screen wakes")
  assert.equal(largeReads, 1, "terminal RoomFileTooLarge must not refetch when tab returns or screen wakes")
})

test("row 2761: unavailable HtmlVisualFrame pauses 15s polling while document is hidden and recovers once on visibility return", async t => {
  const { doc, root, setVisibility } = setupDom(t)
  t.mock.timers.enable({ apis: ["setTimeout"] })
  let reads = 0
  let ready = false
  const readVisual = async (path: string) => {
    reads += 1
    if (!ready) throw new Error("missing")
    return { path, html: "<p>Recovered</p>" }
  }

  await act(async () => root.render(
    <PaneMentionContext.Provider value={{ agents: [], go: () => {}, readVisual }}>
      <HtmlVisualFrame path="pending.html" caption="Pending visual" />
    </PaneMentionContext.Provider>,
  ))
  await act(async () => { await flushMicrotasks() })
  // Exhaust fast retries so it enters the slow 15s visualPollMs cadence
  for (const ms of imageReadRetryMs) {
    await act(async () => { t.mock.timers.tick(ms); await flushMicrotasks() })
  }
  const readsAtUnavailable = reads
  assert.equal(readsAtUnavailable, imageReadRetryMs.length + 1)

  // Hide the tab and advance several 15s poll intervals -> 0 reads while hidden!
  await act(async () => { setVisibility("hidden") })
  for (let i = 0; i < 4; i++) {
    await act(async () => { t.mock.timers.tick(visualPollMs); await flushMicrotasks() })
  }
  assert.equal(reads, readsAtUnavailable, "unavailable visual must not poll while tab is hidden")

  // Become available and return to visible -> immediate single recovery read!
  ready = true
  await act(async () => { setVisibility("visible"); await flushMicrotasks() })
  assert.equal(reads, readsAtUnavailable + 1, "returning to visible must trigger one immediate recovery read")
  assert.equal(doc.querySelector("iframe") !== null, true, "recovered visual renders iframe")

  // Further timer ticks and visibility flips after recovery must not read again
  await act(async () => {
    t.mock.timers.tick(visualPollMs * 3)
    setVisibility("hidden")
    setVisibility("visible")
    await flushMicrotasks()
  })
  assert.equal(reads, readsAtUnavailable + 1, "settled visual must stop all polling and visibility refetches")
})

test("row 2761: unavailable HtmlVisualFrame pauses retries while phone screen is blanked and recovers immediately on wake", async t => {
  const { doc, root } = setupDom(t)
  t.mock.timers.enable({ apis: ["setTimeout"] })
  let reads = 0
  let ready = false
  const readVisual = async (path: string) => {
    reads += 1
    if (!ready) throw new Error("not ready")
    return { path, html: "<p>Back after wake</p>" }
  }

  await act(async () => root.render(
    <PaneMentionContext.Provider value={{ agents: [], go: () => {}, readVisual }}>
      <HtmlVisualFrame path="phone.html" caption="Phone visual" />
    </PaneMentionContext.Provider>,
  ))
  await act(async () => { await flushMicrotasks() })
  assert.equal(reads, 1)

  // Blank the phone screen -> pending retry and subsequent 15s polls must stay paused!
  await act(async () => { setPageScreenBlanked(true) })
  for (let i = 0; i < 5; i++) {
    await act(async () => { t.mock.timers.tick(visualPollMs); await flushMicrotasks() })
  }
  assert.equal(reads, 1, "unavailable visual must not poll while phone screen is blanked")

  // Wake the phone screen -> immediate single recovery read!
  ready = true
  await act(async () => { setPageScreenBlanked(false); await flushMicrotasks() })
  assert.equal(reads, 2, "waking the phone screen must trigger one immediate recovery read")
  assert.equal(doc.querySelector("iframe") !== null, true, "recovered phone visual renders iframe")
})

test("row 2761: HtmlVisualFrame defers initial read while mounted blanked and does not schedule retry when in-flight read fails while hidden", async t => {
  const { doc, root, setVisibility } = setupDom(t)
  t.mock.timers.enable({ apis: ["setTimeout"] })
  let reads = 0
  let rejectInFlight: ((err: Error) => void) | null = null
  let resolveNext = false
  const readVisual = (path: string) => {
    reads += 1
    if (resolveNext) return Promise.resolve({ path, html: "<p>Done</p>" })
    return new Promise<{ readonly path: string; readonly html: string }>((_, reject) => {
      rejectInFlight = reject
    })
  }

  // Mount while already blanked -> 0 reads until wake
  setPageScreenBlanked(true)
  await act(async () => root.render(
    <PaneMentionContext.Provider value={{ agents: [], go: () => {}, readVisual }}>
      <HtmlVisualFrame path="deferred.html" caption="Deferred visual" />
    </PaneMentionContext.Provider>,
  ))
  await act(async () => { t.mock.timers.tick(visualPollMs * 2); await flushMicrotasks() })
  assert.equal(reads, 0, "must not read while mounted on a blanked screen")

  // Wake -> starts 1 in-flight read; hide tab before it rejects -> must NOT schedule any retry while hidden!
  await act(async () => { setPageScreenBlanked(false); await flushMicrotasks() })
  assert.equal(reads, 1, "wake triggers initial read")
  await act(async () => { setVisibility("hidden") })
  await act(async () => { rejectInFlight?.(new Error("transient")); await flushMicrotasks() })
  for (let i = 0; i < 4; i++) {
    await act(async () => { t.mock.timers.tick(visualPollMs); await flushMicrotasks() })
  }
  assert.equal(reads, 1, "in-flight failure while hidden must not schedule retries")

  // Return to visible -> recovers immediately in one read
  resolveNext = true
  await act(async () => { setVisibility("visible"); await flushMicrotasks() })
  assert.equal(reads, 2, "returning to visible recovers immediately")
  assert.equal(doc.querySelector("iframe") !== null, true, "recovered deferred visual renders iframe")
})
