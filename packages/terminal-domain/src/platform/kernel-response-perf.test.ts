// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import {
  mergeAgentActivityIntoSession,
  readRecordArrayField,
  readStringArrayField,
  sessionHasAgentId,
  sessionHasAgentIdentity,
  sessionStatePayload,
} from "./kernel-response.js"

test("kernel-response helpers avoid Array.some/filter closure allocations and build SessionState in one shallow clone", () => {
  const session = {
    id: "room-1",
    focused_agent_id: "agent-2",
    agents: [
      { id: "agent-1", agent_ref: "ref-1" },
      { id: "agent-2", agent_ref: "ref-2" },
    ],
    tags: ["alpha", "", 42, "beta"],
    rows: [{ id: 1 }, null, ["bad"], { id: 2 }],
  }

  const originalSome = Array.prototype.some
  const originalFilter = Array.prototype.filter

  let someCalls = 0
  let filterCalls = 0

  Array.prototype.some = function (this: unknown[], ...args: Parameters<typeof originalSome>) {
    someCalls += 1
    return originalSome.apply(this, args)
  } as typeof Array.prototype.some
  Array.prototype.filter = function (this: unknown[], ...args: Parameters<typeof originalFilter>) {
    filterCalls += 1
    return originalFilter.apply(this, args)
  } as typeof Array.prototype.filter

  try {
    assert.equal(sessionHasAgentId(session, "agent-2"), true)
    assert.equal(sessionHasAgentId(session, "agent-9"), false)
    assert.equal(sessionHasAgentIdentity(session, "ref-2"), true)
    assert.equal(sessionHasAgentIdentity(session, "agent-1"), true)
    assert.equal(sessionHasAgentIdentity(session, "missing"), false)
    assert.deepEqual(readStringArrayField(session, "tags"), ["alpha", "beta"])
    assert.deepEqual(readRecordArrayField(session, "rows"), [{ id: 1 }, { id: 2 }])

    assert.equal(someCalls, 0)
    assert.equal(filterCalls, 0)
  } finally {
    Array.prototype.some = originalSome
    Array.prototype.filter = originalFilter
  }

  const projected = sessionStatePayload(recordedSessionStateReply({
    replaceSession: session,
    room_workflows: [{ id: "wf-1" }],
    agent_activity: { "agent-1": { state: "idle" } },
    agent_activity_revision: 7,
  }))
  assert.ok(projected)
  assert.equal(projected.id, "room-1")
  assert.deepEqual(projected.room_workflows, [{ id: "wf-1" }])
  assert.equal(projected.room_workflows_fresh, true)
  assert.deepEqual(projected.agent_activity, { "agent-1": { state: "idle" } })
  assert.equal(projected.agent_activity_revision, 7)
  assert.equal("agent_activity" in session, false)

  assert.equal(mergeAgentActivityIntoSession(session, null), null)
  assert.equal(mergeAgentActivityIntoSession(session, []), null)
})
