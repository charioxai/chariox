// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId } from "../platform/kernel-link.js"
import {
  readVoiceConversationResponse,
  voiceConversationFeedEventOf,
  voiceConversationStartRequest,
  voiceReadAloudRequest,
} from "./kernel-conversation.js"

const view = {
  conversation_id: "voice-1",
  target: { session_id: "room-1", agent_id: "agent-1" },
  agent_name: "Ada",
  engine: { kind: "live", provider_id: "openai", stand_in: true },
  state: "listening",
  speaker: true,
  started_at_unix_ms: 1,
}

test("a conversation starts with the agent it talks to", () => {
  assert.deepEqual(
    voiceConversationStartRequest({ kernelId: "k1" as KernelId, sessionId: "room-1", agentId: "agent-1" }),
    { VoiceConversation: { command: { op: "start", target: { session_id: "room-1", agent_id: "agent-1" } } } },
  )
  assert.deepEqual(
    voiceReadAloudRequest({ kernelId: "k1" as KernelId, sessionId: "room-1", agentId: "agent-1" }),
    { VoiceConversation: { command: { op: "read_aloud", target: { session_id: "room-1", agent_id: "agent-1" } } } },
  )
  assert.deepEqual(
    readVoiceConversationResponse({ VoiceConversation: { result: { event: "conversation", conversation: { ...view, engine: { kind: "read_aloud", service: "local" } } } } })?.engine,
    { kind: "read_aloud", service: "local" },
  )
  assert.deepEqual(readVoiceConversationResponse({ VoiceConversation: { result: { event: "conversation", conversation: view } } }), view)
})

test("the feed reads every kernel event and refuses malformed ones", () => {
  assert.deepEqual(voiceConversationFeedEventOf({ kind: "ready", conversation: view }), { kind: "ready", conversation: view })
  assert.deepEqual(voiceConversationFeedEventOf({ kind: "state", state: "thinking" }), { kind: "state", state: "thinking" })
  assert.deepEqual(voiceConversationFeedEventOf({ kind: "state", state: "reconnecting" }), { kind: "state", state: "reconnecting" })
  assert.deepEqual(
    voiceConversationFeedEventOf({ kind: "caption", line: 3, speaker: "voice", text: "On it" }),
    { kind: "caption", line: 3, speaker: "voice", text: "On it" },
  )
  assert.deepEqual(
    voiceConversationFeedEventOf({ kind: "audio", seq: 0, sample_rate_hz: 24000, pcm_base64: "AAA=" }),
    { kind: "audio", seq: 0, sample_rate_hz: 24000, pcm_base64: "AAA=" },
  )
  assert.deepEqual(voiceConversationFeedEventOf({ kind: "stop_playback" }), { kind: "stop_playback" })
  assert.deepEqual(voiceConversationFeedEventOf({ kind: "ended", reason: "You ended the conversation." }), { kind: "ended", reason: "You ended the conversation." })
  assert.equal(voiceConversationFeedEventOf({ kind: "state", state: "dreaming" }), undefined)
  assert.equal(voiceConversationFeedEventOf({ kind: "caption", line: -1, speaker: "voice", text: "x" }), undefined)
  assert.equal(voiceConversationFeedEventOf({ kind: "ready", conversation: { ...view, engine: { kind: "magic" } } }), undefined)
})
