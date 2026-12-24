// SPDX-License-Identifier: AGPL-3.0-only
import "../terminal-os/test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { BAND_NAVIGATION_FALLBACK_MS, BAND_SAME_DOCUMENT_MS, SLOW_NAVIGATION_MS, useBandNavigation } from "./band-navigation.js"
import type { BrowserPaintMode } from "./page-runtime.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

type NavProps = { paintMode: BrowserPaintMode | null; documentId?: string; modeReports: number; url?: string }

function mountBandNavigation(t: test.TestContext, initial: NavProps) {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  let current: ReturnType<typeof useBandNavigation> | null = null
  let props = initial

  function Harness({ state }: { state: NavProps }) {
    current = useBandNavigation(state.paintMode, state.documentId, state.modeReports, state.url)
    return null
  }

  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  return {
    async render(next: NavProps = props) {
      props = next
      await act(async () => root.render(<Harness state={props} />))
    },
    get nav() {
      assert.ok(current)
      return current
    },
  }
}

test("useBandNavigation resets fallback and same-document timers when a second navigation starts", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const harness = mountBandNavigation(t, {
    paintMode: "mirror",
    documentId: "doc-1",
    modeReports: 1,
    url: "https://example.test/#sec1",
  })
  await harness.render()

  // First navigation arms a same-document timer when the fragment changes.
  await act(async () => { harness.nav.onInput({ kind: "key", key: "Enter" }) })
  assert.equal(harness.nav.navigating, true)
  await harness.render({ paintMode: "mirror", documentId: "doc-1", modeReports: 1, url: "https://example.test/#sec2" })
  t.mock.timers.tick(BAND_SAME_DOCUMENT_MS - 100)

  // Starting a second navigation before 400ms must cancel the first navigation's same-doc timer.
  await act(async () => { harness.nav.onInput({ kind: "key", key: "Enter" }) })
  await act(async () => { t.mock.timers.tick(200) })
  assert.equal(harness.nav.navigating, true, "second navigation must not be cancelled by the first same-document timer")

  // Advance close to the first navigation's fallback deadline, then start a third navigation.
  await act(async () => { t.mock.timers.tick(BAND_NAVIGATION_FALLBACK_MS - 1_000) })
  assert.equal(harness.nav.navigating, true)
  await act(async () => { harness.nav.onInput({ kind: "key", key: "Enter" }) })
  await act(async () => { t.mock.timers.tick(1_500) })
  assert.equal(harness.nav.navigating, true, "third navigation must get a fresh fallback deadline")

  await act(async () => { t.mock.timers.tick(BAND_NAVIGATION_FALLBACK_MS) })
  assert.equal(harness.nav.navigating, false, "fallback deadline still clears an unresolved navigation")
})

test("useBandNavigation re-tracks non-mirror paintMode after re-beginning in video mode", async (t) => {
  const harness = mountBandNavigation(t, {
    paintMode: "video",
    documentId: "doc-2",
    modeReports: 2,
    url: "https://example.test/page2",
  })
  await harness.render()

  await act(async () => { harness.nav.onInput({ kind: "key", key: "Enter" }) })
  assert.equal(harness.nav.navigating, true)

  // Second Enter while still in video mode resets left.current and must re-observe paintMode === "video".
  await act(async () => { harness.nav.onInput({ kind: "key", key: "Enter" }) })
  assert.equal(harness.nav.navigating, true)

  // Returning to mirror lands immediately rather than waiting 8s for the fallback timer.
  await harness.render({ paintMode: "mirror", documentId: "doc-2", modeReports: 3, url: "https://example.test/page2" })
  assert.equal(harness.nav.navigating, false)
})

test("a navigation known to be loading keeps its sign past the fallback and past its own early address", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const page = { paintMode: "mirror" as const, documentId: "doc-1", modeReports: 1, url: "https://example.test/" }
  const harness = mountBandNavigation(t, page)
  await harness.render()
  let first = 0, second = 0
  await act(async () => { first = harness.nav.begin() })
  await act(async () => { harness.nav.keepWaiting(first) })
  await harness.render({ ...page, url: "https://slow.test/" })
  await act(async () => { t.mock.timers.tick(BAND_NAVIGATION_FALLBACK_MS + 1000) })
  assert.equal(harness.nav.navigating, true, "the page still loads")
  await harness.render({ ...page, documentId: "doc-2", url: "https://slow.test/" })
  await harness.render({ ...page, documentId: "doc-2", url: "https://slow.test/", modeReports: 2 })
  assert.equal(harness.nav.navigating, false, "the page is there")

  // The longer wait belongs to that navigation only, and ends as well.
  await act(async () => { second = harness.nav.begin(); harness.nav.keepWaiting(first) })
  await act(async () => { t.mock.timers.tick(BAND_NAVIGATION_FALLBACK_MS) })
  assert.equal(harness.nav.navigating, false)
  await act(async () => { second = harness.nav.begin(); harness.nav.keepWaiting(second) })
  await harness.render({ ...page, documentId: "doc-2", url: "https://slow.test/#part", modeReports: 2 })
  await act(async () => { harness.nav.stopWaiting(second) })
  await act(async () => { t.mock.timers.tick(BAND_SAME_DOCUMENT_MS) })
  assert.equal(harness.nav.navigating, false, "once answered, a jump inside the page has landed")
  await act(async () => { second = harness.nav.begin() })
  await act(async () => { harness.nav.keepWaiting(second) })
  await act(async () => { t.mock.timers.tick(SLOW_NAVIGATION_MS) })
  assert.equal(harness.nav.navigating, false)
})
