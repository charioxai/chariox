// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { readRoomSnapshot } from "./room-state.js"
import { parseSessionHistoryOutlineResponse } from "./history.js"
import { turnOutcomeExplanation } from "./turn-outcome.js"

const kinds = ["completed", "cancelled", "interrupted_by_restart", "overloaded", "usage_limit", "sign_in_required", "provider_crashed", "model_refused", "network", "stream_ended", "other", "future_failure"]
for (const kind of kinds) test(`MP-08 EA2-80 state and history retain ${kind}`, () => {
  const success = kind === "completed" || kind === "cancelled"
  const outcome = { kind, retryable: !success, reason: success ? "" : "The provider stopped\nTry later" }
  const expected = { ...outcome, kind: kind === "future_failure" ? "unknown" : kind }
  const state = readRoomSnapshot({ SessionState: { session: { id: "r", agents: [{ id: "a" }] }, agent_activity: { a: { status: success ? "idle" : "error", last_completed_turn: { turn_id: "t", outcome } } } } }, "r")
  assert.deepEqual((state.agents[0] as unknown as { outcome: unknown }).outcome, expected)
  assert.equal(state.agents[0]!.status, success ? "idle" : "error")
  const history = parseSessionHistoryOutlineResponse({ SessionHistoryOutline: { agents: [{ agent_id: "a", turns: [{ turn_id: "t", started_at_ms: 1, lifecycle: success ? kind : "failed", outcome }] }] } })
  assert.deepEqual((history.agents![0]!.turns![0] as unknown as { outcome: unknown }).outcome, expected)
})

test("MP-08 EA2-80 a prior failed outcome does not mark a new turn as failed", () => {
  const state = readRoomSnapshot({ SessionState: { session: { id: "r", agents: [{ id: "a" }] }, agent_activity: { a: { status: "working", busy: true, last_completed_turn: { outcome: { kind: "network", reason: "Lost connection", retryable: true } } } } } }, "r")
  assert.equal(state.agents[0]!.status, "working")
})

for (const outcome of [{ kind: 9, retryable: true, reason: "bad" }, { kind: "network", retryable: "yes", reason: "bad" }]) test("MP-08 EA2-80 malformed outcomes fail at the history boundary", () => {
  assert.throws(() => parseSessionHistoryOutlineResponse({ SessionHistoryOutline: { agents: [{ agent_id: "a", turns: [{ turn_id: "t", started_at_ms: 1, lifecycle: "failed", outcome }] }] } }), /outcome/)
})

test("MP-08 EA2-80 completed and cancelled are not error states", () => {
  for (const kind of ["completed", "cancelled"]) {
    const state = readRoomSnapshot({ SessionState: { session: { id: "r", agents: [{ id: "a" }] }, agent_activity: { a: { status: "error", last_completed_turn: { outcome: { kind, reason: "", retryable: false } } } } } }, "r")
    assert.equal(state.agents[0]!.status, "idle")
  }
})

test("UIHC-FAILED-TURN a failed turn is explained in plain words, with the kernel's reason when it adds something", () => {
  assert.deepEqual(turnOutcomeExplanation({ kind: "sign_in_required", retryable: false, reason: "claude account Work: not authenticated" }), { headline: "The provider needs you to sign in again.", reason: "claude account Work: not authenticated" })
  assert.deepEqual(turnOutcomeExplanation({ kind: "other", retryable: true, reason: "  " }), { headline: "This turn could not finish.", reason: "" })
  assert.deepEqual(turnOutcomeExplanation({ kind: "network", retryable: true, reason: "The connection to the provider failed." }), { headline: "The connection to the provider failed.", reason: "" }, "a reason that only repeats the headline is not said twice")
})

test("row 1509: stream_ended (unresponsive provider) shows plain words and next step without duplicating it", () => {
  assert.deepEqual(
    turnOutcomeExplanation({ kind: "stream_ended", retryable: true, reason: "" }),
    { headline: "The provider stopped responding.", reason: "Send your message again to continue." },
  )
  assert.deepEqual(
    turnOutcomeExplanation({ kind: "stream_ended", retryable: true, reason: "OpenCode stopped responding, so Chariox stopped this reply." }),
    { headline: "The provider stopped responding.", reason: "OpenCode stopped responding, so Chariox stopped this reply. Send your message again to continue." },
  )
  assert.deepEqual(
    turnOutcomeExplanation({ kind: "stream_ended", retryable: true, reason: "Claude stopped responding, so Chariox stopped this reply. Send your message again to continue." }),
    { headline: "The provider stopped responding.", reason: "Claude stopped responding, so Chariox stopped this reply. Send your message again to continue." },
  )
})
