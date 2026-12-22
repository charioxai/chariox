// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { useCallScreenDrawn, type CallScreenDrawn } from "./use-call-screen-drawn.js"

const reports: string[] = []
const report: CallScreenDrawn = card => { reports.push(card) }
function Screen({ card }: { readonly card: string | null }) {
  useCallScreenDrawn(card, report)
  return null
}

test("a ringing screen is told once, after its frame is finished, and never when the call ends or the page stays dark before that", async t => {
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
  assert.deepEqual(reports, [], "rendered is not drawn; a dark screen stays here")
  frame()
  assert.deepEqual(reports, [], "the frame with the button only starts here")
  frame()
  assert.deepEqual(reports, ["call-ring-c1"])
  await show("call-ring-c1")
  frame(); frame()
  assert.deepEqual(reports, ["call-ring-c1"], "a late name draws the same call again")

  await show("call-ring-c2")
  frame()
  await show(null)
  frame(); frame()
  assert.deepEqual(reports, ["call-ring-c1"], "a call that ended before its frame was finished is not told")

  await show("call-ring-c3")
  frame()
  await show("call-ring-c4")
  frame(); frame()
  assert.deepEqual(reports, ["call-ring-c1", "call-ring-c4"], "each report names the call on the screen")
})
