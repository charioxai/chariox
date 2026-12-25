// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId } from "../platform/kernel-link.js"
import { conversationHits, searchConversations, searchRoomsAtOnce } from "./agents-search-request.js"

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

// Row 2047: a workflow step is asked and answered in the kernel's data format. The line under the agent's name showed that data.
const handOver = JSON.stringify([{
  id: "01a2", source_node_run_id: "532d", target_node_id: "01a3", message_type: "handoff", summary: "handoff from `01a2` to `01a3`",
  handoff_payload: JSON.stringify({ workflow_run_id: "ae0d", source_agent_id: "agent-e2a8", invocation_prompt: "Write one line about the weather.", completion: { summary: "Sunny today.", output: { message: "It is \"sunny\".\nTake a hat." } } }),
}])
const answer = JSON.stringify({ summary: "Sunny today.", output: { message: "It is sunny in the harbour." } })
const linesFor = (kind: string, content: string, query: string) =>
  conversationHits({ RecallEvents: { events: [{ kind, session_id: "room", agent_id: "agent", content, sequence: 1, timestamp_ms: 1 }] } }, query).map(hit => hit.line)

for (const [form, content] of [["bare", handOver], ["in its tags", `<workflow-handoff-payloads>\n${handOver}\n</workflow-handoff-payloads>`]] as const) {
  test(`search: a workflow step's hand-over (${form}) shows the words that were written, not its data`, () => {
    assert.deepEqual(linesFor("user_prompt", content, "weather"), ["Write one line about the weather."])
    assert.deepEqual(linesFor("user_prompt", content, "sunny\""), ['It is "sunny".'])
    assert.deepEqual(linesFor("user_prompt", content, "hat"), ["Take a hat."])
    for (const data of ["completion", "handoff", "agent-e2a8"]) assert.deepEqual(linesFor("user_prompt", content, data), [], `${data} is nobody's word`)
  })
}

test("search: a workflow step's answer shows what the agent wrote, with and without its fence", () => {
  for (const content of [answer, "```json\n" + answer + "\n```", "I looked it up.\n```json\n" + answer + "\n```"]) {
    assert.deepEqual(linesFor("provider_output", content, "harbour"), ["It is sunny in the harbour."])
    assert.deepEqual(linesFor("provider_output", content, "output"), [])
  }
})

test("search: a code block in a step's answer does not end it, and its closing fence can be missing", () => {
  const block = JSON.stringify({ summary: "Done.", output: { message: "Run this in the harbour:\n```sh\nls \"a}b\"\n```\nthen stop" } })
  for (const content of ["```json\n" + block + "\n```", "```json\n" + block, "First.\n```json\n" + block + "\n```\nLast words."]) {
    assert.deepEqual(linesFor("provider_output", content, "harbour"), ["Run this in the harbour:"])
    assert.deepEqual(linesFor("provider_output", content, "then stop"), ["then stop"])
    assert.deepEqual(linesFor("provider_output", content, "output"), [])
  }
  assert.deepEqual(linesFor("provider_output", "```json\n" + block + "\n```\nLast words.", "last"), ["Last words."])
  const broken = '```json\n{"summary":"the harbour'
  assert.deepEqual(linesFor("provider_output", broken, "harbour"), ['{"summary":"the harbour'], "an answer cut off is shown as it came")
})

test("search: a message with fields reads the same in the answer and in the hand-over", () => {
  const message = { verdict: "sunny in the harbour", files: ["a.ts"], pull_request: 4064 }
  const passedOn = JSON.stringify([{ id: "01a2", handoff_payload: JSON.stringify({ invocation_prompt: "Look.", completion: { summary: "Looked.", output: { message: JSON.stringify(message), artifacts: [{ id: "image:map.png", kind: "image", path: "/tmp/map.png", display_name: "map.png" }] } } }) }])
  for (const [kind, content] of [["provider_output", JSON.stringify({ summary: "Looked.", output: { message } })], ["user_prompt", passedOn]] as const) {
    assert.deepEqual(linesFor(kind, content, "harbour"), ["sunny in the harbour"])
    assert.deepEqual(linesFor(kind, content, "4064"), ["4064"], "a number is found too")
    for (const data of ["verdict", "map.png", "image"]) assert.deepEqual(linesFor(kind, content, data), [], `${data} is nobody's word`)
  }
})

test("search: an answer that goes to several next steps shows its words, not where they go", () => {
  const routes = [{ edge_id: "edge-harbour", to_node_id: "node-harbour", summary: "To the boat.", output: { message: "Sail at noon." } }]
  for (const content of [JSON.stringify({ workflow_handoffs: routes }), JSON.stringify({ summary: "Sorted.", output: { message: { workflow_handoffs: routes } } })]) {
    assert.deepEqual(linesFor("provider_output", content, "noon"), ["Sail at noon."])
    assert.deepEqual(linesFor("provider_output", content, "harbour"), [])
  }
})

test("search: data a person or an agent wrote themselves is shown as written", () => {
  assert.deepEqual(linesFor("user_prompt", '{"port":8080,"name":"harbour"}', "harbour"), ['{"port":8080,"name":"harbour"}'])
  assert.deepEqual(linesFor("user_prompt", "[harbour] is not data", "harbour"), ["[harbour] is not data"])
  const own = '{"summary":"Looked.","output":{"result":"sunny in the harbour"}}'
  for (const content of [own, "```json\n" + own + "\n```"]) assert.deepEqual(linesFor("provider_output", content, "harbour"), [own], "a summary alone does not make it a step's answer")
  assert.deepEqual(linesFor("provider_output", '{"summary":"Looked at the harbour.","output":null}', "harbour"), ["Looked at the harbour."])
})
