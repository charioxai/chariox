// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { FakeLink, kernelId } from "../navigator/test-support.js"
import { startRoomSession, type RoomSession } from "../room/room-session.js"
import { roomViewResource } from "./resources.js"
import { createDataStore } from "./store.js"
import { flushPromises, manualTime, memoryPersistence } from "./test-support.js"

const sessionState = () => recordedSessionStateReply({ session: { id: "r1", active_interactions: [], agents: [{ id: "a1", alias: "Agent", provider: "codex", model: "gpt-0-demo" }] }, agent_activity: {} })
/** A turn of ten rows, as the kernel's outline returns it; its prompt has the kernel sequence `10 * (index + 1)`. */
const turn = (index: number) => ({
  turn_id: `t${index}`, started_at_ms: index, lifecycle: "completed", user_prompt: { entry_index: 10 * (index + 1), entry: { kind: "user_prompt", text: `prompt ${index}` } },
  summary: { entry_index: 10 * (index + 1) + 1, entry: { kind: "provider_output", text: `answer ${index}` } }, entries: Array.from({ length: 10 }, (_, row) => ({ entry_index: 10 * (index + 1) + row, entry: { kind: "provider_output", text: `row ${row}` } })),
})

/** A kernel holding `count` turns that answers like the real outline: the newest prompts before a cursor, and a cursor to the prompt before the oldest returned. */
function kernelWith(count: number) {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 572 }
  const page = (take: number, cursor: { before_sequence: number } | null) => {
    const before = cursor?.before_sequence ?? Infinity
    const older = Array.from({ length: count }, (_, index) => index).filter(index => 10 * (index + 1) < before)
    const chosen = older.slice(-take)
    return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: chosen.map(turn), next_cursor: chosen.length < older.length ? { before_sequence: 10 * (chosen[0]! + 1) } : null }] } }
  }
  link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: sessionState(), history: page(20, null) } }
    if ("GetSessionState" in request) return sessionState()
    if ("GetSessionHistoryOutline" in request) { const asked = request.GetSessionHistoryOutline as { latest_prompt_count: number; cursor: { before_sequence: number } | null }; return page(asked.latest_prompt_count, asked.cursor) }
    return {}
  }
  return link
}
const settle = async () => { for (let i = 0; i < 40; i++) await Promise.resolve() }
const openRoom = (link: FakeLink, preview?: Parameters<typeof startRoomSession>[0]["preview"]): RoomSession =>
  startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), ...(preview ? { preview } : {}) })
const loadAllEarlier = async (room: RoomSession) => {
  for (let pages = 0; pages < 40 && room.state.get().transcripts.a1?.cursor; pages++) { await room.pageOlder("a1"); await settle() }
}

/** The page is left and reopened: the Room's view goes through the layer and the disk, as a reload does. */
async function reloadedPreview(room: RoomSession) {
  const time = manualTime()
  const disk = memoryPersistence()
  const first = createDataStore({ principal: "p1", persistence: disk.persistence, ...time })
  first.put(roomViewResource, kernelId("k1"), { roomId: "r1" }, room.state.get() as never)
  await first.flush(); await flushPromises()
  const second = createDataStore({ principal: "p1", persistence: disk.persistence, remembered: await disk.persistence.readAll("p1") })
  const view = second.view(roomViewResource, kernelId("k1"), { roomId: "r1" })
  assert.ok(view.state === "data", "the Room's view was remembered")
  return view.data
}

test("dp-S2 r2 a Room whose whole history was loaded and trimmed on save can still page to its first turn after a reload", async () => {
  const first = openRoom(kernelWith(30))
  await settle(); await loadAllEarlier(first)
  assert.equal(first.state.get().transcripts.a1!.turns.length, 30, "everything was loaded")
  assert.equal(first.state.get().transcripts.a1!.cursor, null)
  const preview = await reloadedPreview(first)
  await first.close()
  assert.ok(preview.transcripts.a1!.turns.length < 30, "the saved view is trimmed to the newest blocks")

  const reopened = openRoom(kernelWith(30), preview)
  await settle(); await loadAllEarlier(reopened)
  const ids = reopened.state.get().transcripts.a1!.turns.map(item => item.turn_id)
  assert.deepEqual(ids, Array.from({ length: 30 }, (_, index) => `t${index}`), "earlier pages load all the way to the first turn, with no gap")
  assert.equal(reopened.state.get().transcripts.a1!.cursor, null)
  await reopened.close()
})

test("dp-S2 r2 a trimmed preview with history cursor does not skip the interval it removed", async () => {
  const first = openRoom(kernelWith(80))
  await settle()
  for (let pages = 0; pages < 3; pages++) { await first.pageOlder("a1"); await settle() }
  const held = first.state.get().transcripts.a1!
  assert.ok(held.turns.length > 20 && held.cursor !== null, "part of a long history was loaded")
  const preview = await reloadedPreview(first)
  await first.close()

  const reopened = openRoom(kernelWith(80), preview)
  await settle(); await loadAllEarlier(reopened)
  const ids = reopened.state.get().transcripts.a1!.turns.map(item => item.turn_id)
  assert.deepEqual(ids, Array.from({ length: 80 }, (_, index) => `t${index}`), "every turn between the first and the newest is reachable")
  await reopened.close()
})
