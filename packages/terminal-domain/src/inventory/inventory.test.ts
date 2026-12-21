// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { getPublicSnapshotRequest, inventorySnapshotSupported, readPublicSnapshotResponse } from "./public-snapshot.js"
import { activitySummaryWorkLabel, itemActivityBadgeState, listableSessions, sessionActivityBadgeState, sortedByCreation } from "./session-activity.js"

test("the snapshot request and the supported schemas are the kernel's", () => {
  assert.deepEqual(getPublicSnapshotRequest(), { GetRoomListSnapshot: null })
  const base = { inventory_version: "v", structural_version: "s", activity_revision: "a", sessions: [] }
  assert.equal(inventorySnapshotSupported({ ...base, schema_version: 12 }), true)
  assert.equal(inventorySnapshotSupported({ ...base, schema_version: 13 }), true)
  assert.equal(inventorySnapshotSupported({ ...base, schema_version: 14 }), true)
  assert.equal(inventorySnapshotSupported({ ...base, schema_version: 11 }), false)
  assert.equal(inventorySnapshotSupported({ ...base, schema_version: 14, sessions: null }), false)
  assert.equal(inventorySnapshotSupported(null), false)
})

test("a reply without a snapshot, or with one this terminal cannot read, says which", () => {
  assert.match(readPublicSnapshotResponse({}).kind === "unsupported" ? (readPublicSnapshotResponse({}) as { reason: string }).reason : "", /without a Room list/)
  const old = readPublicSnapshotResponse({ RoomListSnapshot: { snapshot: { schema_version: 1 } } })
  assert.equal(old.kind, "unsupported")
  const good = readPublicSnapshotResponse({ RoomListSnapshot: { snapshot: { schema_version: 14, inventory_version: "v", structural_version: "s", activity_revision: "a", sessions: [] } } })
  assert.equal(good.kind, "snapshot")
})

test("Rooms a person can open are not ended or hidden, most recently active first", () => {
  const sessions = [
    { id: "a", last_activity_at_ms: 1 },
    { id: "b", last_activity_at_ms: 9 },
    { id: "c", status: "Ended", last_activity_at_ms: 99 },
    { id: "d", hidden: true, last_activity_at_ms: 99 },
    { id: "e", is_hidden: true },
  ]
  assert.deepEqual(listableSessions(sessions).map(session => session.id), ["b", "a"])
  assert.deepEqual(sessions.map(session => session.id), ["a", "b", "c", "d", "e"], "the input is not reordered")
  assert.deepEqual(listableSessions(null), [])
})

test("activity badges combine working, queued and done-and-unseen", () => {
  assert.equal(itemActivityBadgeState({ id: "a", activity: { unread_idle_output: true } }), "done")
  assert.equal(itemActivityBadgeState({ id: "a", activity: { working: true, unread_idle_output: true } }), "mixedWorkingDone")
  assert.equal(itemActivityBadgeState({ id: "a", activity: { queued_prompt_count: 1, unread_idle_output: true } }), "mixedQueuedDone")
  assert.equal(itemActivityBadgeState({ id: "a" }), "none")
  assert.equal(sessionActivityBadgeState({ id: "s", activity: { unread_idle_agent_count: 2 } }), "done")
  assert.equal(sessionActivityBadgeState({ id: "s", activity: { working_agent_count: 1 } }), "working")
  assert.equal(activitySummaryWorkLabel({ working: true, active_prompt_count: 2, queued_prompt_count: 1 }), "working, 2 active prompts, 1 queued prompt")
})

test("agents keep their place by creation time, then id", () => {
  assert.deepEqual(sortedByCreation([{ id: "b", created_at_ms: 2 }, { id: "z" }, { id: "a", created_at_ms: 2 }]).map(item => item.id), ["z", "a", "b"])
})

test("MP-08 / MP-09 / MP-10 / MP-11 idle presence never reorders Rooms, and equal activity uses creation then id", () => {
  const sessions = [
    { id: "late", created_at_ms: 2, last_activity_at_ms: 10, last_used_at_ms: 300 },
    { id: "early-b", created_at_ms: 1, last_activity_at_ms: 10, last_used_at_ms: 400 },
    { id: "early-a", created_at_ms: 1, last_activity_at_ms: 10, last_used_at_ms: 500 },
    { id: "never-prompted", created_at_ms: 0, last_used_at_ms: 900 },
  ]
  const expected = ["early-a", "early-b", "late", "never-prompted"]
  assert.deepEqual(listableSessions(sessions).map(room => room.id), expected)
  assert.deepEqual(listableSessions([...sessions].reverse().map(room => ({ ...room, last_used_at_ms: 1000 }))).map(room => room.id), expected)
})

test("MP-08 / MP-09 / MP-10 / MP-11 pins keep pin order ahead of creation and newer activity", () => {
  const rooms = [{ id: "new", pinned: false, created_at_ms: 3, last_activity_at_ms: 30 }, { id: "pin-b", pinned: true, pinned_at_ms: 20, created_at_ms: 1 }, { id: "pin-a", pinned: true, pinned_at_ms: 10, created_at_ms: 2 }]
  assert.deepEqual(listableSessions(rooms).map(room => room.id), ["pin-a", "pin-b", "new"])
})

test("MP-08 / MP-09 / MP-10 / MP-11 complete inventory pages replace the tree atomically", async () => {
  const { readCompletePublicSnapshot } = await import("./public-snapshot.js")
  const requests: unknown[] = []
  const result = await readCompletePublicSnapshot({ send: async <T>(request: unknown) => {
    requests.push(request)
    return (requests.length === 1
      ? { RoomListSnapshot: { snapshot: { schema_version: 14, inventory_version: "v", structural_version: "s", activity_revision: "a", sessions: [{ id: "first" }], sessions_total: 3, sessions_next_cursor: "next" } } }
      : { RoomListSessionsListed: { page: { sessions: [{ id: "second" }, { id: "third" }], total: 3, next_cursor: null } } }) as T
  } })
  assert.ok(result.kind === "snapshot")
  assert.deepEqual(result.snapshot.sessions.map(room => room.id), ["first", "second", "third"])
  assert.deepEqual(requests[1], { ListRoomListSessions: { cursor: "next", limit: 200, inventory_version: "v" } })
})

test("MP-08 / MP-09 / MP-10 / MP-11 a changed inventory retries without returning partial Rooms", async () => {
  const { readCompletePublicSnapshot } = await import("./public-snapshot.js")
  let snapshots = 0
  const result = await readCompletePublicSnapshot({ send: async <T>(request: unknown) => {
    if ("GetRoomListSnapshot" in (request as object)) {
      snapshots++
      return { RoomListSnapshot: { snapshot: { schema_version: 14, inventory_version: "v" + snapshots, structural_version: "s", activity_revision: "a", sessions: [{ id: snapshots === 1 ? "stale" : "current" }], sessions_total: 2, sessions_next_cursor: "next" } } } as T
    }
    if (snapshots === 1) throw new Error("Session activity changed during listing")
    return { RoomListSessionsListed: { page: { sessions: [{ id: "other" }], total: 2, next_cursor: null } } } as T
  } })
  assert.ok(result.kind === "snapshot")
  assert.deepEqual(result.snapshot.sessions.map(room => room.id), ["current", "other"])
  assert.equal(snapshots, 2)
})
