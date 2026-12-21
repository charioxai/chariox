// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId } from "../platform/kernel-link.js"
import { searchConversations, searchRoomsAtOnce } from "./agents-search-request.js"

// Row 1214: a kernel answers at most 32 requests in flight per browser connection and refuses the rest (target_backpressure), the
// page's health question and Inbox watch included. One search of a machine with many Rooms must leave that queue to the rest of the page.
test("search: a machine with many Rooms is asked a few Rooms at a time, and every Room still answers", async () => {
  let inFlight = 0, most = 0
  const asked: string[] = []
  const navigator = {
    requestKernel: async (_kernel: KernelId, request: { readonly SearchRecall?: { readonly session_id: string } }) => {
      const room = request.SearchRecall!.session_id
      asked.push(room)
      most = Math.max(most, ++inFlight)
      await new Promise(resolve => setTimeout(resolve, 1))
      inFlight--
      return { RecallEvents: { events: [{ kind: "provider_output", session_id: room, agent_id: `agent-${room}`, content: "purple", sequence: 1, timestamp_ms: 1 }], next_sequence: null } }
    },
  }
  const rooms = Array.from({ length: 40 }, (_, index) => `room-${index}`)
  const hits = await searchConversations(navigator as never, "mac" as KernelId, "purple", rooms)
  assert.ok(most <= searchRoomsAtOnce, `at most ${searchRoomsAtOnce} Rooms in flight, not ${most}`)
  assert.deepEqual([...asked].sort(), [...rooms].sort())
  assert.equal(hits.length, rooms.length)
})

test("search: a replaced search starts no further Room", async () => {
  const replaced = new AbortController()
  const asked: string[] = []
  const navigator = {
    requestKernel: async (_kernel: KernelId, request: { readonly SearchRecall?: { readonly session_id: string } }) => {
      asked.push(request.SearchRecall!.session_id)
      await new Promise(resolve => setTimeout(resolve, 1))
      // The person typed on while the first Rooms were answering.
      replaced.abort()
      return { RecallEvents: { events: [], next_sequence: null } }
    },
  }
  const rooms = Array.from({ length: 20 }, (_, index) => `room-${index}`)
  await assert.rejects(searchConversations(navigator as never, "mac" as KernelId, "purple", rooms, { signal: replaced.signal }), { name: "AbortError" })
  assert.ok(asked.length <= searchRoomsAtOnce, `${asked.length} Rooms asked after the search was replaced`)
})
