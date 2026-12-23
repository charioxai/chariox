// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { usePutAwayPage } from "./use-put-away-page.js"

test("a phone keeps the page of the window put away last for a minute, and only that one", async t => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const gone: Record<string, boolean> = {}
  const Page = ({ id, putAway, plays = false }: { readonly id: string; readonly putAway: boolean; readonly plays?: boolean }) => {
    gone[id] = usePutAwayPage(putAway, plays)
    return null
  }
  const host = document.createElement("div"), root = createRoot(host)
  const show = (shown: string | null, playing?: string) => act(async () => root.render(<>{["a", "b", "never"].map(id => <Page key={id} id={id} putAway={id !== shown} plays={id === playing} />)}</>))
  const painted = () => wait(120) // no frames here: the latest moment counts
  const wait = (ms: number) => act(async () => { t.mock.timers.tick(ms) })
  try {
    await show("a")
    await show(null)
    await wait(59_000)
    assert.deepEqual(gone, { a: false, b: true, never: true }, "a window that was never open keeps nothing")
    await wait(1_000)
    assert.equal(gone.a, true)
    await show("a")
    assert.equal(gone.a, true, "the window comes in first: a page is long work")
    await show(null)
    await wait(60_000)
    assert.equal(gone.a, true, "a window put away before its page was built builds none")
    await show("a")
    await painted()
    assert.equal(gone.a, false, "its page follows as soon as the window is on the screen")
    await show("b")
    await painted()
    assert.deepEqual([gone.a, gone.b], [false, false])
    await show(null)
    assert.deepEqual([gone.a, gone.b], [true, false], "the page put away last takes the one place")
    await show("b")
    await show(null, "b")
    assert.equal(gone.b, true, "a playing page stops with its window")
    await show("a")
    await painted()
    await show(null)
    assert.equal(gone.a, false)
    await show(null, "a")
    assert.equal(gone.a, true, "a page that starts to play, or a screen that is locked, within the minute ends it")
    await show(null)
    await wait(1_000)
    assert.equal(gone.a, true, "and nothing builds the page again behind the Desk")
    await show("a")
    await painted()
    assert.equal(gone.a, false)
  } finally {
    await act(async () => { root.unmount() })
    t.mock.timers.reset()
  }
})
