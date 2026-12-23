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
