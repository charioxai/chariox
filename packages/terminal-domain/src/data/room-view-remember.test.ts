// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { roomViewResource } from "./resources.js"

// MP-08 dataplane: a reopened Room drew its agent's work without the queued prompts, which arrived with the kernel's first answer and
// pushed the pane's work stack from one row to twelve (CLS 0.012 under F1/F3). The queue is the person's own words; questions,
// grants and trigger controls stay live authority and are never remembered.
test("MP-08 the remembered Room keeps its queued prompts and nothing that grants or decides", () => {
  const banners = [
    { id: "queue:q1", label: "Queued", text: "ship it", queuedPromptId: "q1", canSteer: true, canCancel: true },
    { id: "sudo:1", label: "Kernel access", text: "until 5 PM", revokeId: "grant-1", expiresAtMs: 1 },
    { id: "trigger:t1", label: "Schedule", text: "every hour", triggerId: "t1", triggerEnabled: true },
  ]
  const agent = { id: "a1", name: "agent-1", provider: "codex", model: "gpt-0-demo", unread: false, status: "working", banners, interactions: [{ id: "i1" }], decisions: [{ id: "d1" }] }
  const kept = roomViewResource.sanitize({ title: "Room", agents: [agent], transcripts: {} })!
  assert.deepEqual(kept.agents[0]!.banners.map(banner => banner.id), ["queue:q1"])
  assert.deepEqual(kept.agents[0]!.interactions, [])
})

// A stop can be resumed or decided in another client while this one is away, so a reopened Room shows none until the kernel answers.
test("the remembered Room keeps no usage-limit decision", () => {
  const agent = { id: "a1", name: "agent-1", provider: "codex", model: "gpt-0-demo", unread: false, status: "idle", banners: [], interactions: [], decisions: [], usageLimit: { promptId: "p1", provider: "codex", accountProfile: "default", accountLabel: "codex-1", resumesAtMs: 1, decision: { state: "asking" } } }
  const kept = roomViewResource.sanitize({ title: "Room", agents: [agent], transcripts: {} })!
  assert.equal("usageLimit" in kept.agents[0]!, false)
})

test("an oversized loaded stripe remembers its outline for reload", () => {
  const blob = { blob_id: "blob", kind: "provider_output", title: "Reply", summary: "", sequence_start: 2, sequence_end: 2, entry_count: 1, total_chars: 270_000, timestamp_ms: 1 }
  const turn = { turn_id: "turn", started_at_ms: 1, lifecycle: "completed", blobs: [blob] }
  const transcript = { turns: [turn], blobs: { blob: { entries: [{ entry_index: 2, entry: { kind: "provider_output", text: "x".repeat(blob.total_chars) } }] } }, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }
  const kept = roomViewResource.sanitize({ title: "Room", agents: [], transcripts: { child: transcript } })
  assert.deepEqual(kept?.transcripts.child?.turns, [turn])
  assert.deepEqual(kept?.transcripts.child?.blobs, {})
})

test("a Room with a very long stripe still remembers its other stripes", () => {
  const prompt = { entry_index: 1, entry: { kind: "user_prompt", text: "Prompt" } }
  const summary = { entry_index: 3, entry: { kind: "provider_output", text: "Answer" } }
  const turn = { turn_id: "turn", started_at_ms: 1, lifecycle: "completed", user_prompt: prompt, summary }
  const fields = { blobs: {}, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }
  const long = { ...fields, turns: [{ ...turn, entries: [{ entry_index: 2, entry: { kind: "provider_output", text: "x".repeat(270_000) } }] }] }
  const other = { ...fields, turns: [turn] }
  const kept = roomViewResource.sanitize({ title: "Room", agents: [], transcripts: { long, other } })
  assert.deepEqual(kept?.transcripts.long?.turns, [turn])
  assert.equal(kept?.transcripts.long?.partial, true)
  assert.deepEqual(kept?.transcripts.other, other)
})

test("row 2815: remembering a Room never serializes a hydrated long answer or repeatedly sizes its outline", () => {
  const blob = { blob_id: "answer", kind: "provider_output", title: "Reply", summary: "", sequence_start: 2, sequence_end: 2, entry_count: 1, total_chars: 524_288, timestamp_ms: 1 }
  const turn = { turn_id: "turn", started_at_ms: 1, lifecycle: "completed", blobs: [blob] }
  const answer = { entries: [{ entry_index: 2, entry: { kind: "provider_output", text: "x".repeat(blob.total_chars) } }] }
  let answers = 0, outlines = 0
  Object.defineProperty(answer, "toJSON", { value: () => { answers++; return { ...answer } } })
  Object.defineProperty(turn, "toJSON", { value: () => { outlines++; return { ...turn } } })
  const transcript = { turns: [turn], blobs: { answer }, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }
  const kept = roomViewResource.sanitize({ title: "Room", agents: [], transcripts: { child: transcript } })
  assert.deepEqual(kept?.transcripts.child?.turns, [turn])
  assert.deepEqual(kept?.transcripts.child?.blobs, {})
  assert.deepEqual({ answers, outlines }, { answers: 0, outlines: 1 })
})

test("row 2815: trimming counts escaped names, separators and the changed cursor at the exact Room limit", () => {
  const name = 'reader"\\'
  const turn = (index: number, text: string) => ({ turn_id: String(index), started_at_ms: index, lifecycle: "completed", entries: [{ entry_index: index, entry: { kind: "provider_output", text } }] })
  const fields = { revision: "", paging: false, loadingBlobs: [], blobs: {}, blobErrors: {}, error: null }
  const short = { ...fields, cursor: null, turns: [turn(1, "short")] }
  const page = (extra: number) => ({ title: "Room", agents: [], transcripts: { short, [name]: { ...fields, cursor: { before_sequence: 4 }, turns: [turn(4, "older"), turn(5, "middle"), turn(6, "x".repeat(extra))] } } })
  const atLimit = roomViewResource.maxBytes - JSON.stringify(page(0)).length
  assert.deepEqual(roomViewResource.sanitize(page(atLimit)), page(atLimit))
  const kept = roomViewResource.sanitize(page(atLimit + 1))!
  assert.ok(JSON.stringify(kept).length <= roomViewResource.maxBytes)
  assert.deepEqual(kept.transcripts.short, short)
  assert.deepEqual(kept.transcripts[name]?.turns.map(turn => turn.turn_id), ["5", "6"])
  assert.equal(kept.transcripts[name]?.cursor, null)
  assert.equal(kept.transcripts[name]?.partial, true)
})

test("a reopened Room keeps the newest complete answer within the view limit, leaving older answers as outlines", () => {
  const text = "garden ".repeat(18_720) + "last word"
  const turn = (id: string, index: number) => ({
    turn_id: id, started_at_ms: index, lifecycle: "completed",
    summary: { entry_index: index, fragment_start: 0, fragment_end: 16_384, total_chars: text.length, entry: { kind: "provider_output", text: text.slice(0, 16_384) } },
    blobs: [{ blob_id: id, kind: "provider_output", title: "Reply", summary: "", sequence_start: index, sequence_end: index, entry_count: 1, total_chars: text.length, timestamp_ms: index }],
  })
  const answer = (index: number) => ({ entries: [{ entry_index: index, entry: { kind: "provider_output", text } }] })
  const turns = [turn("old", 1), turn("new", 2)]
  const transcript = { turns, blobs: { old: answer(1), new: answer(2) }, revision: "", paging: false, cursor: null, loadingBlobs: [], blobErrors: {}, error: null }
  const saved = roomViewResource.sanitize({ title: "Garden", agents: [], transcripts: { reader: transcript } })
  assert.ok(saved && JSON.stringify(saved).length <= roomViewResource.maxBytes)
  const reopened = roomViewResource.sanitize(JSON.parse(JSON.stringify(saved)))!.transcripts.reader!
  assert.deepEqual(reopened.turns, turns)
  assert.deepEqual(Object.keys(reopened.blobs), ["new"])
  assert.deepEqual(reopened.blobs.new, answer(2))
})
