// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { renderToStaticMarkup } from "react-dom/server"
import type { RoomSession, RoomTranscript as Transcript } from "@chariox/terminal-domain"
import { shouldHideTurnClock } from "./agent-pane.js"
import { RoomTranscript } from "./room-transcript.js"

const openTurnWithReply = {
  revision: "r1",
  turns: [{
    turn_id: "turn-1",
    prompt_id: "prompt-1",
    started_at_ms: 1_700_000_000_000,
    lifecycle: "open" as const,
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt" as const, text: "Hello" } },
    summary: { entry_index: 2, entry: { kind: "provider_output" as const, text: "Partial answer before hard stop" } },
    entries: [],
    blobs: [],
  }],
} as unknown as Transcript

const stubSession = { kernelId: "k1", roomId: "r1" } as unknown as RoomSession

test("row 2918: shouldHideTurnClock hides the live Writing clock when the agent is already idle, unread, error, or unreachable", () => {
  const idleOpts = { stopping: false, inlineConfirmOnly: false, awaiting: undefined }
  assert.equal(shouldHideTurnClock({ status: "idle" }, idleOpts), true, "idle agent after hard stop must not show Writing")
  assert.equal(shouldHideTurnClock({ status: "unread" }, idleOpts), true, "unread settled agent must not show Writing")
  assert.equal(shouldHideTurnClock({ status: "error" }, idleOpts), true, "errored agent must not show Writing")
  assert.equal(shouldHideTurnClock({ status: "unreachable" }, idleOpts), true, "unreachable agent keeps clock hidden")

  // Active, waiting, starting, or stopping states keep their live clock.
  assert.equal(shouldHideTurnClock({ status: "working" }, idleOpts), false)
  assert.equal(shouldHideTurnClock({ status: "waiting" }, idleOpts), false)
  assert.equal(shouldHideTurnClock({ status: "idle", starting: true }, idleOpts), false)
  assert.equal(shouldHideTurnClock({ status: "idle" }, { ...idleOpts, stopping: true }), false)
  assert.equal(shouldHideTurnClock({ status: "idle" }, { ...idleOpts, awaiting: "Waiting for your answer" }), false)
  assert.equal(shouldHideTurnClock({ status: "working" }, { ...idleOpts, inlineConfirmOnly: true }), true)
})

test("row 2918: RoomTranscript renders Writing for a working agent's open turn and omits it when hideClock is true for an idle agent", () => {
  const workingHtml = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={openTurnWithReply}
      session={stubSession}
      hideClock={shouldHideTurnClock({ status: "working" }, { stopping: false, inlineConfirmOnly: false, awaiting: undefined })}
    />,
  )
  assert.match(workingHtml, /Writing/, "working agent shows Writing while open turn streams its reply")

  const idleHtml = renderToStaticMarkup(
    <RoomTranscript
      agentId="a1"
      transcript={openTurnWithReply}
      session={stubSession}
      hideClock={shouldHideTurnClock({ status: "idle" }, { stopping: false, inlineConfirmOnly: false, awaiting: undefined })}
    />,
  )
  assert.doesNotMatch(idleHtml, /Writing/, "idle agent after hard stop must never show Writing beside an unclosed turn")
})
