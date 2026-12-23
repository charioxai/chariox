// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { agentStatusState, roomActivityState } from "./agent-status.js"

test("Agent status prioritizes working, then unread completion, then idle", () => {
  assert.equal(agentStatusState({ working: true, doneUnread: true }), "working")
  assert.equal(agentStatusState({ working: false, doneUnread: true }), "unread")
  assert.equal(agentStatusState({ working: false, doneUnread: false }), "idle")
  assert.equal(agentStatusState(), "idle")
})

test("Kernel-reported errors take precedence over working and unread completion", () => {
  assert.equal(agentStatusState({ error: true, working: true, doneUnread: true }), "error")
  assert.equal(agentStatusState({ failed: true, doneUnread: true }), "error")
  assert.equal(agentStatusState({ working: false, doneUnread: true }), "unread")
})

test("Room activity prioritizes working, then unread completion, then idle", () => {
  assert.equal(roomActivityState([{ working: false }, { working: false }]), "idle")
  assert.equal(roomActivityState([{ working: false, doneUnread: true }]), "unread")
  assert.equal(roomActivityState([{ working: true }, { doneUnread: true }]), "working")
  assert.equal(roomActivityState([]), "idle")
})

test("Kernel waiting and unread completion are separate states; errors and active work still show", () => {
  assert.equal(agentStatusState({ waiting: true }), "waiting")
  assert.equal(agentStatusState({ waiting: true, working: true }), "working")
  assert.equal(agentStatusState({ waiting: true, error: true }), "error")
  assert.equal(roomActivityState([{ waiting: true }, { waiting: false }]), "waiting")
  assert.equal(roomActivityState([{ waiting: true }, { doneUnread: true }]), "unread")
})
