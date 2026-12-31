// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { FakeLink, kernelId } from "../navigator/test-support.js"
import { startRoomSession } from "./room-session.js"

for (const initiallyUnread of [true, false]) for (const acknowledged of [true, false]) test(`R10 initially unread ${initiallyUnread}: presentation receipt hides no kernel state and rolls back when acknowledgement is ${acknowledged}`, async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 572 }
  const state = recordedSessionStateReply({ session: { id: "r1", agents: [{ id: "a1", provider: "codex" }] }, agent_activity: { a1: { unread_idle_output: initiallyUnread } } })
  const history = { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [{ turn_id: "t1", lifecycle: "completed", started_at_ms: 1, summary: { entry_index: 1, entry: { kind: "provider_output", text: "visible output" } } }] }] } }
  link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state, history } } : "GetSessionState" in request ? state : "GetSessionHistoryOutline" in request ? history : {}
  let release = () => {}
  const gate = new Promise<void>(resolve => { release = resolve })
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => { await gate; return acknowledged ? { acknowledged: true } : { acknowledged: false, reason: "Kernel refused the receipt" } } })
  try {
    for (let i = 0; i < 30; i++) await Promise.resolve()
    const revision = room.state.get().transcripts.a1!.revision
    assert.ok(revision)
    if (!initiallyUnread) {
      await room.presentOutput("a1", revision)
      assert.equal(room.state.get().presentedOutput?.a1, revision, "a completed reply can be seen before the kernel announces unread")
      state.SessionState.agent_activity.a1.unread_idle_output = true
      link.emit({ event: "session_metadata_changed" })
      for (let i = 0; i < 30; i++) await Promise.resolve()
    }
    const pending = room.presentOutput("a1", revision)
    assert.equal(room.state.get().presentedOutput?.a1, revision)
    assert.equal(room.state.get().agents[0]!.unread, true, "the kernel's unread flag remains authoritative")
    release(); await pending
    assert.equal(room.state.get().presentedOutput?.a1, acknowledged ? revision : undefined)
  } finally { release(); await room.close() }
})
