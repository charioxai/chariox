// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createStore } from "../store.js"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { Navigator } from "../navigator/navigator.js"
import type { RoomsState } from "../navigator/rooms-store.js"
import type { RoomSession, RoomState } from "./room-session.js"
import { readRoomSnapshot } from "./room-state.js"
import { followLinkedRoomCard } from "./room-card-link.js"

test("followLinkedRoomCard locates interactions and tracks rooms without find/filter/map/some chains", () => {
  const kernel = "k1" as KernelId
  const card = {
    surface: "card", card_type: "provider_native_permission", id: "c1", kernel_operation_id: "c1",
    related_agent_id: "a1", shown_in_agent_id: "a1", message: "Approve?", choices: [{ id: "approve", label: "Approve" }],
  }
  const snapshot = readRoomSnapshot(recordedSessionStateReply({
    session: { id: "room-1", agents: [{ id: "a1" }], active_interactions: [card] },
    agent_activity: {},
  }), "room-1")
  const sessionState = createStore<RoomState>({
    refreshing: false, phase: "ready", title: "Room", setup: [], viewerOwnsRoom: false, collaborators: null,
    agents: snapshot.agents, interactions: snapshot.interactions, decisions: snapshot.decisions,
    sudoWindows: [], transcripts: {}, error: null,
  } as RoomState)
  const rooms = createStore<RoomsState>({
    [kernel]: {
      phase: { state: "ready" }, projects: [],
      rooms: [{ kernelId: kernel, id: "room-1", title: "Room", projectId: null, status: "needs-input", agentCount: 1, agents: [], unreadAgentCount: 0, lastActiveMs: 1, workflows: [] }],
    },
  } as unknown as RoomsState)
  const navigator = {
    rooms,
    openRoom: () => ({ kernelId: kernel, roomId: "room-1", state: sessionState, close: async () => {} }) as unknown as RoomSession,
  } as unknown as Navigator

  const origFind = Array.prototype.find
  const origFilter = Array.prototype.filter
  const origMap = Array.prototype.map
  const origSome = Array.prototype.some
  let findCalls = 0
  let filterCalls = 0
  let mapCalls = 0
  let someCalls = 0
  Array.prototype.find = function (this: unknown, ...args: Parameters<typeof origFind>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("room-card-link.js:")) findCalls++
    return origFind.apply(this, args)
  } as typeof origFind
  Array.prototype.filter = function (this: unknown, ...args: Parameters<typeof origFilter>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("room-card-link.js:")) filterCalls++
    return origFilter.apply(this, args)
  } as typeof origFilter
  Array.prototype.map = function (this: unknown, ...args: Parameters<typeof origMap>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("room-card-link.js:")) mapCalls++
    return origMap.apply(this, args)
  } as typeof origMap
  Array.prototype.some = function (this: unknown, ...args: Parameters<typeof origSome>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("room-card-link.js:")) someCalls++
    return origSome.apply(this, args)
  } as typeof origSome

  const seen: string[] = []
  const stop = followLinkedRoomCard(navigator, kernel, "c1", linked => {
    seen.push(linked === "absent" ? "absent" : linked.card.id)
  })
  try {
    sessionState.update(prev => ({ ...prev, interactions: [], decisions: [] }))
    assert.deepEqual(seen, ["c1", "absent"])
    assert.equal(findCalls, 0, "cardIn should locate interactions/decisions without Array.prototype.find")
    assert.equal(filterCalls, 0, "followLinkedRoomCard should scan asking rooms without Array.prototype.filter")
    assert.equal(mapCalls, 0, "followLinkedRoomCard should collect asking room ids without Array.prototype.map")
    assert.equal(someCalls, 0, "followLinkedRoomCard should check unread rooms without Array.prototype.some")
  } finally {
    stop()
    Array.prototype.find = origFind
    Array.prototype.filter = origFilter
    Array.prototype.map = origMap
    Array.prototype.some = origSome
  }
})
