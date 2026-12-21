// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { fullReplyPending, longMessages, unfinishedLatestMessages } from "./long-message.js"
import type { SessionHistoryOutlineTurn } from "@chariox/kernel-transport/session-history-requests"
import type { RoomTranscript } from "./room-session.js"

function emptyTranscript(turns: readonly SessionHistoryOutlineTurn[], blobs: RoomTranscript["blobs"] = {}): RoomTranscript {
  return {
    agentId: "agent-1",
    turns,
    blobs,
    cursor: null,
    revision: "1",
    paging: false,
    error: null,
    loaded: true,
    latestLoaded: true,
  } as unknown as RoomTranscript
}

test("longMessages and fullReplyPending short-circuit turns with no blobs and avoid String[Symbol.iterator] array spread", () => {
  const plainTurn = {
    turn_id: "t1",
    user_prompt: { entry_index: 0, entry: { kind: "user", text: "hi" } },
    entries: [{ entry_index: 1, entry: { kind: "assistant", text: "hello" } }],
    summary: null,
    blobs: [],
  } as unknown as SessionHistoryOutlineTurn
  const transcript = emptyTranscript([plainTurn])

  const origFilter = Array.prototype.filter
  const origSome = Array.prototype.some
  let filterCalls = 0
  let someCalls = 0
  Array.prototype.filter = function (this: unknown, ...args: Parameters<typeof origFilter>) {
    filterCalls++
    return origFilter.apply(this, args)
  } as typeof origFilter
  Array.prototype.some = function (this: unknown, ...args: Parameters<typeof origSome>) {
    someCalls++
    return origSome.apply(this, args)
  } as typeof origSome
  try {
    assert.deepEqual(longMessages(plainTurn, transcript), [])
    assert.equal(fullReplyPending(transcript), false)
    assert.deepEqual(unfinishedLatestMessages({ "agent-1": transcript }), [])
    assert.equal(filterCalls, 0, "turns without blobs should not allocate filtered arrays")
    assert.equal(someCalls, 0, "fullReplyPending should not call Array.prototype.some")
  } finally {
    Array.prototype.filter = origFilter
    Array.prototype.some = origSome
  }
})

test("longMessages counts Unicode code points without String[Symbol.iterator] spread and avoids per-row blob re-filtering", () => {
  const emojiText = "a😀b😀c" // 5 code points, 7 UTF-16 code units
  const turn = {
    turn_id: "t2",
    user_prompt: null,
    entries: [
      { entry_index: 10, fragment_end: 2, total_chars: 5, entry: { kind: "assistant", text: "a😀" } },
      { entry_index: 20, fragment_end: 2, total_chars: 5, entry: { kind: "assistant", text: "a😀" } },
    ],
    summary: null,
    blobs: [
      { blob_id: "b1", kind: "assistant", sequence_start: 10, sequence_end: 15, total_chars: 5 },
      { blob_id: "b2", kind: "assistant", sequence_start: 20, sequence_end: 25, total_chars: 5 },
      { blob_id: "b3", kind: "tool", sequence_start: 1, sequence_end: 30, total_chars: 100 },
    ],
  } as unknown as SessionHistoryOutlineTurn
  const transcript = emptyTranscript([turn], {
    b1: { blob_id: "b1", entries: [{ entry_index: 10, entry: { kind: "assistant", text: emojiText } }] } as never,
    b2: { blob_id: "b2", entries: [{ entry_index: 20, entry: { kind: "assistant", text: emojiText } }] } as never,
  })

  const origIter = String.prototype[Symbol.iterator]
  const origFilter = Array.prototype.filter
  const origEvery = Array.prototype.every
  let iterCalls = 0
  let filterCalls = 0
  let everyCalls = 0
  String.prototype[Symbol.iterator] = function () {
    iterCalls++
    return origIter.call(this)
  }
  Array.prototype.filter = function (this: unknown, ...args: Parameters<typeof origFilter>) {
    filterCalls++
    return origFilter.apply(this, args)
  } as typeof origFilter
  Array.prototype.every = function (this: unknown, ...args: Parameters<typeof origEvery>) {
    everyCalls++
    return origEvery.apply(this, args)
  } as typeof origEvery
  try {
    const messages = longMessages(turn, transcript)
    assert.equal(messages.length, 2)
    assert.equal(messages[0]!.complete, true)
    assert.equal(messages[1]!.complete, true)
    assert.equal(messages[0]!.rows.length, 1)
    assert.equal(messages[1]!.rows.length, 1)
    assert.equal(iterCalls, 0, "charCount should not spread strings via Symbol.iterator")
    assert.equal(filterCalls, 0, "longMessages should not call Array.prototype.filter")
    assert.equal(everyCalls, 0, "longMessages should track loaded state without Array.prototype.every")
  } finally {
    String.prototype[Symbol.iterator] = origIter
    Array.prototype.filter = origFilter
    Array.prototype.every = origEvery
  }
})
