// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { attachBrowserDisplay } from "./display.js"

test("row 1448 a parked display says when a picture made after the kernel's own switch to video is on the screen", async () => {
  let presenter: any
  const canvas: any = { dataset: {}, ownerDocument: { hidden: false, addEventListener() {}, removeEventListener() {} } }
  const display: any = await attachBrowserDisplay(
    { localDaemonProtocolVersion: 1051, onKernelEvent: () => () => {}, send: async () => ({}) } as any, { tab_id: "t", generation: 1, device_scale_factor: 1 } as any, canvas,
    async () => ({ attachBrowserDisplay: async (_canvas: any, _transport: any, _tab: any, options: any) => { presenter = options; return { binding: { tab_display: true }, start() {}, park: async () => {}, close: async () => {} } } }) as any,
  )
  const picture = (sequence: number, reveal = false, drawn = true) => {
    const frame = { document_id: "d", css_width: 9, css_height: 9, sequence, kind: "video", ...(reveal ? { reveal } : {}) }
    presenter.onAccepted(frame)
    if (drawn) presenter.onPresented(frame)
    return display.switched()
  }
  assert.equal(display.switched(), false)
  assert.equal(picture(1), false, "a picture that only keeps the parked video current")
  assert.equal(picture(2, true), true)
  await display.park(true)
  assert.equal(display.switched(), false, "parked again")
  assert.equal(picture(3), false)
  assert.equal(picture(4, true, false), false, "arrived, not drawn yet")
  assert.equal(picture(5), true, "a newer picture was drawn in its place")
  await display.close()
})

test("row 1448 the page waits for the kernel's first picture on the front canvas, two frames at most after it, and never without one", async () => {
  let presenter: any, frames: Array<() => void> = []
  const front = { hidden: true }
  const view = { requestAnimationFrame: (run: () => void) => frames.push(run) }
  const canvas: any = { dataset: {}, ownerDocument: { hidden: false, defaultView: view, addEventListener() {}, removeEventListener() {} } }
  const display: any = await attachBrowserDisplay(
    { localDaemonProtocolVersion: 1051, onKernelEvent: () => () => {}, send: async () => ({}) } as any, { tab_id: "t", generation: 1, device_scale_factor: 1 } as any, canvas,
    async () => ({ attachBrowserDisplay: async (_canvas: any, _transport: any, _tab: any, options: any) => { presenter = options; return { binding: { tab_display: true }, presenter: { videoSink: { front, snapshot() {} } }, start() {}, park: async () => ({}), input: async () => ({}), close: async () => {} } } }) as any,
  )
  const picture = (sequence: number, reveal = false) => {
    const frame = { document_id: "d", css_width: 9, css_height: 9, sequence, kind: "video", ...(reveal ? { reveal } : {}) }
    presenter.onAccepted(frame); presenter.onPresented(frame)
  }
  const nextFrame = async () => { for (const run of frames.splice(0)) run(); await new Promise(resolve => setImmediate(resolve)) }
  const watch = (ms: number) => { const state = { settled: false }; void display.revealed(ms).then(() => { state.settled = true }); return state }
  const none = watch(60_000); await nextFrame()
  assert.equal(none.settled, true, "no front canvas: nothing to wait for")
  front.hidden = false
  const waits = watch(60_000)
  picture(1); await nextFrame(); await nextFrame()
  assert.equal(waits.settled, false, "an older picture does not count")
  picture(2, true); await nextFrame()
  assert.equal(waits.settled, false, "drawn, but not on the screen for certain")
  await nextFrame()
  assert.equal(waits.settled, true)
  const already = watch(60_000); await nextFrame(); await nextFrame(); await nextFrame()
  assert.equal(already.settled, true, "the picture was there before the page was asked to change")
  await display.park(true)
  const late = watch(5); await new Promise(resolve => setTimeout(resolve, 30))
  assert.equal(late.settled, true, "no picture came: the page changes anyway")
  const closing = watch(60_000); await display.close(); await nextFrame()
  assert.equal(closing.settled, true, "closed meanwhile")
})
