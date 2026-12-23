// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { paneScrollState, promptAbove, paneScrollUpdate, reservedTurnSpace } from "./pane-scroll-state.js"

test("MP-08 a sent prompt starts at the top without following; only deliberate scrolling resumes follow", () => {
  let state = paneScrollState()
  state = paneScrollUpdate(state, { kind: "sent" })
  assert.equal(state.following, false)
  assert.equal(paneScrollUpdate(state, { kind: "output" }).unread, true)
  state = paneScrollUpdate(state, { kind: "scroll", atEnd: true, user: false })
  assert.equal(state.following, false)
  state = paneScrollUpdate(state, { kind: "scroll", atEnd: true, user: true })
  assert.equal(state.following, true)
  state = paneScrollUpdate(state, { kind: "scroll", atEnd: false, user: true })
  assert.equal(state.following, false)
  state = paneScrollUpdate(paneScrollUpdate(state, { kind: "output" }), { kind: "latest" })
  assert.deepEqual(state, { following: true, unread: false })
})

test("MP-08 reserved space shrinks with the reply and never adds space to finished turns", () => {
  assert.equal(reservedTurnSpace(400, 70, true), 330)
  assert.equal(reservedTurnSpace(400, 470, true), 0)
  assert.equal(reservedTurnSpace(400, 70, false), 0)
})

test("RW-C-03 the previous prompt is the nearest one starting above the viewport, and none inside the first", () => {
  assert.equal(promptAbove([-900, -420, -30, 250]), 2, "walks back from the nearest prompt above")
  assert.equal(promptAbove([-900, -420, 0, 250]), 1, "a prompt at the viewport top is on screen, so the one before it is next")
  assert.equal(promptAbove([-3, 400]), undefined, "a prompt a few pixels off the top still counts as at the top")
  assert.equal(promptAbove([120, 500]), undefined, "inside the first turn there is no earlier prompt")
  assert.equal(promptAbove([]), undefined)
})
