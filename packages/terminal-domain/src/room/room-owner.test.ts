// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { readRoomSnapshot } from "./room-state.js"

const state = (session: Record<string, unknown>) => ({ SessionState: { session: { id: "r", agents: [], ...session }, agent_activity: {} } })

test("UT-13 the Room's owner is read from the kernel's session state; a state that names none has none", () => {
  assert.equal(readRoomSnapshot(state({ owner_user_id: "owner-1" }), "r").ownerUserId, "owner-1")
  assert.equal(readRoomSnapshot(state({}), "r").ownerUserId, null)
})
