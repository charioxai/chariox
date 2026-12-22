// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { readRoomSnapshot } from "./room-state.js"

const state = (answer: Record<string, unknown>, session: Record<string, unknown> = {}) => ({ SessionState: { ...answer, session: { id: "r", agents: [], ...session }, agent_activity: {} } })

test("UT-13 only the kernel's own answer makes the viewer the Room's owner", () => {
  assert.equal(readRoomSnapshot(state({ viewer_owns_room: true }), "r").viewerOwnsRoom, true)
  assert.equal(readRoomSnapshot(state({ viewer_owns_room: false }), "r").viewerOwnsRoom, false)
  assert.equal(readRoomSnapshot(state({}, { owner_user_id: "local" }), "r").viewerOwnsRoom, false)
})
