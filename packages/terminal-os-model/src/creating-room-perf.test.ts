// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { resolveCreatingRoom, updateCreatingRoom, type CreatingRoom } from "./creating-room.js"
import { addDesk, initialShellState, openWindow, switchDesk } from "./shell-state.js"

const sampleCreating: CreatingRoom = {
  id: "create-1",
  provider: "claude",
  model: "claude-sonnet",
  effort: "high",
  mode: "build",
  permission: "required",
  project: null,
}

test("updateCreatingRoom and resolveCreatingRoom preserve references of unaffected Desks", () => {
  let state = initialShellState()
  state = openWindow(state, { id: "t-1", kind: "room", kernel: "k-1", roomId: "", title: "New Room", creating: sampleCreating })
  const desk0Id = state.desks[0]!.id
  state = addDesk(state)
  state = openWindow(state, { id: "t-2", kind: "room", kernel: "k-1", roomId: "room-b", title: "Room B" })
  state = switchDesk(state, desk0Id)

  const unaffectedDesk = state.desks[1]!
  const afterProgress = updateCreatingRoom(state, "create-1", { progress: "Cloning…" })
  assert.equal(afterProgress.desks[1] === unaffectedDesk, true, "updateCreatingRoom must preserve unaffected Desk reference")
  assert.equal((afterProgress.desks[0]!.windows[0]!.creating as CreatingRoom).progress, "Cloning…")

  const afterResolve = resolveCreatingRoom(afterProgress, "create-1", { roomId: "room-1", agentId: "agent-1", title: "Ready" })
  assert.equal(afterResolve.desks[1] === unaffectedDesk, true, "resolveCreatingRoom must preserve unaffected Desk reference")
  assert.equal(afterResolve.desks[0]!.windows[0]!.roomId, "room-1")
  assert.equal(afterResolve.desks[0]!.windows[0]!.creating, undefined)
})
