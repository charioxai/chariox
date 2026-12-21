// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { FakeLink, kernelId } from "../navigator/test-support.js"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { startRoomSession } from "./room-session.js"

const makeTurn = (i: number) => ({
  turn_id: `t-${i}`,
  started_at_ms: 1000 + i,
  lifecycle: "completed",
  user_prompt: { entry_index: i * 2, entry: { kind: "user_prompt", text: `prompt ${i}` } },
  summary: { entry_index: i * 2 + 1, entry: { kind: "provider_output", text: `answer ${i}` } },
})

test("startRoomSession checks transcript contiguity in O(T1 + T2) via Set instead of O(T1 * T2) nested some", async () => {
  const count = 80
  const initialTurns = Array.from({ length: count }, (_, i) => makeTurn(i))
  // Put the single overlapping turn last so O(T1 * T2) nested .some scans almost every pair.
  const nextTurns = [...Array.from({ length: count - 1 }, (_, i) => makeTurn(count + i)), makeTurn(count - 1)]
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 572 }
  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: recordedSessionStateReply({ session: { id: "r1", agents: [{ id: "a1", alias: "Agent" }] }, agent_activity: {} }),
          history: { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: initialTurns, next_cursor: null }] } },
        },
      }
    }
    if ("GetSessionHistoryOutline" in request) {
      return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: nextTurns, next_cursor: null }] } }
    }
    return {}
  }

  const room = startRoomSession({
    kernelId: link.kernelId,
    roomId: "r1",
    openKernelLink: () => link,
    acknowledge: async () => ({ acknowledged: true }),
  })
  try {
    for (let i = 0; i < 20; i++) await Promise.resolve()
    assert.equal(room.state.get().transcripts.a1?.turns.length, count)

    const originalSome = Array.prototype.some
    let largeSomeCalls = 0
    Array.prototype.some = function (this: unknown[], predicate: (value: unknown, index: number, array: unknown[]) => unknown, thisArg?: unknown) {
      if (this.length >= count) largeSomeCalls += 1
      return originalSome.call(this, predicate, thisArg)
    }
    try {
      await room.refreshHistory()
    } finally {
      Array.prototype.some = originalSome
    }

    assert.equal(room.state.get().transcripts.a1?.turns.length, count * 2 - 1)
    assert.ok(largeSomeCalls <= 2, `expected <= 2 large Array.prototype.some calls during contiguous merge, got ${largeSomeCalls}`)
  } finally {
    await room.close()
  }
})
