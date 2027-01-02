// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { fakeElementTiming } from "../../fake-element-timing.js"
import { answerShownTiming, useCallScreenDrawn, type CallScreenDrawn } from "./use-call-screen-drawn.js"

const reports: string[] = []
const report: CallScreenDrawn = card => { reports.push(card) }
function Screen({ card }: { readonly card: string | null }) {
  useCallScreenDrawn(card, report)
  return card ? <button key={card} {...answerShownTiming(card)}>Answer</button> : null
}

test("a ringing screen is told once, when the browser has shown its Answer button, and never when the call ends or the page stays dark before that", async t => {
  const view = window
  const real = { request: view.requestAnimationFrame, cancel: view.cancelAnimationFrame }
  const waiting = new Map<number, FrameRequestCallback>()
  let last = 0
  view.requestAnimationFrame = callback => { waiting.set(++last, callback); return last }
  view.cancelAnimationFrame = handle => { waiting.delete(handle) }
  const frame = () => {
    const due = [...waiting.values()]
    waiting.clear()
    for (const callback of due) callback(view.performance.now())
  }
  const { paint } = fakeElementTiming(t, view)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    Object.assign(view, { requestAnimationFrame: real.request, cancelAnimationFrame: real.cancel })
  })
  const show = (card: string | null) => act(async () => root.render(<Screen card={card} />))

  await show("call-ring-c1")
  frame(); frame(); frame()
  assert.deepEqual(reports, [], "a frame the page has handed over is not shown yet; a dark screen stays here")
  paint()
  assert.deepEqual(reports, ["call-ring-c1"])
  await show("call-ring-c1")
  paint()
  assert.deepEqual(reports, ["call-ring-c1"], "a late name draws the same call again")

  await show("call-ring-c2")
  await show(null)
  paint()
  assert.deepEqual(reports, ["call-ring-c1"], "a call that ended before its button was shown is not told")

  await show("call-ring-c3")
  await show("call-ring-c4")
  paint()
  assert.deepEqual(reports, ["call-ring-c1", "call-ring-c4"], "each report names the call on the screen")

  await show(null)
  await show("call-ring-c4")
  assert.equal(reports.length, 2, "a later call with the same name is not told by the button of the earlier one")
  paint()
  assert.deepEqual(reports.slice(2), ["call-ring-c4"])
  await act(async () => root.render(null))
  await show("call-ring-c4")
  assert.equal(reports.length, 3, "nor when the call layer has gone in between")
  paint()
  assert.deepEqual(reports.slice(3), ["call-ring-c4"])
})
