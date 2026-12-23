// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { withRunningTurn } from "./goal-follow-up.js"
import type { RoomTranscript } from "./room-session.js"
import { readRoomSnapshot } from "./room-state.js"

const follows = (promptId: string | null) => readRoomSnapshot(recordedSessionStateReply({
  agent_activity: { "agent-1": { status: "working", ...(promptId ? { active_turn: { prompt_id: promptId } } : {}) } },
  session: { id: "room-1", owner_user_id: "user-owner", agents: [{ id: "agent-1", alias: "one", provider: "codex" }] },
}), "room-1").agents[0]?.followsPromptId

test("Row 1790: the agent says which prompt its running turn goes on with, for the kernel's own follow-up turns only", () => {
  assert.equal(follows("task-resume-prompt-1798024021668-7"), "prompt-1798024021668")
  assert.equal(follows("goal-continue-prompt-1-3"), "prompt-1")
  assert.equal(follows("goal-continue-prompt-1-1-3"), "prompt-1-1")
  assert.equal(follows("task-correction-prompt-1-2"), "prompt-1")
  for (const other of ["prompt-2", "goal-check-prompt-1-1-1", "task-resume-prompt", null]) assert.equal(follows(other), undefined, String(other))
})

test("Row 1790: the turn of a resumed goal runs again, without how it had ended; the others stay as they are", () => {
  const cancelled = { turn_id: "turn-1", prompt_id: "prompt-1", started_at_ms: 1_000, completed_at_ms: 2_000, lifecycle: "cancelled", outcome: { kind: "cancelled", retryable: false, reason: "" } }
  const later = { turn_id: "turn-2", prompt_id: "prompt-2", started_at_ms: 3_000, completed_at_ms: 4_000, lifecycle: "completed" }
  const transcript = { turns: [cancelled, later], blobs: {}, revision: "r" } as unknown as RoomTranscript
  const shown = withRunningTurn(transcript, "prompt-1")
  assert.deepEqual(shown.turns[0], { turn_id: "turn-1", prompt_id: "prompt-1", started_at_ms: 1_000, lifecycle: "open" })
  assert.equal(shown.turns[1], transcript.turns[1])
  assert.equal(shown.revision, "r")
  // Nothing to change keeps the same object, so the pane does not draw again.
  for (const id of [undefined, "prompt-3"]) assert.equal(withRunningTurn(transcript, id), transcript)
  const open = { ...transcript, turns: [{ ...cancelled, lifecycle: "open" }] } as unknown as RoomTranscript
  assert.equal(withRunningTurn(open, "prompt-1"), open)
})
