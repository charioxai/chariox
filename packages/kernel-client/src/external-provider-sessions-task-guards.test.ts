import assert from "node:assert/strict"
import test from "node:test"
import { withAgentTaskUpdate } from "./agent-task-state.js"
import {
  externalProviderSessionModifiedLabel,
  externalProviderSessionPage,
  externalProviderSessionSelectionIndex,
  externalProviderSessionTitle,
  mergeExternalProviderSessionsSorted,
  type ExternalProviderSessionRecord,
} from "./external-provider-sessions.js"
import type { AgentTaskExecution, RuntimeSession } from "./kernel-types-session.js"

test("external-provider-sessions guards out-of-Date-range timestamps, inherited page flags, and malformed records", () => {
  const inheritedPage = Object.create({ hasMore: true, nextCursor: "leaked", sessions: [] })
  assert.deepEqual(externalProviderSessionPage(inheritedPage), {
    sessions: [],
    hasMore: false,
    nextCursor: null,
  })
  assert.deepEqual(
    externalProviderSessionPage({ hasMore: "yes" as unknown as boolean, nextCursor: 123 as unknown as string }),
    { sessions: [], hasMore: false, nextCursor: null },
  )

  const overflow = {
    external_session_id: "codex:1",
    provider: "codex",
    provider_session_id: "1",
    last_modified_at_ms: 1e16,
  } as ExternalProviderSessionRecord
  assert.equal(externalProviderSessionModifiedLabel(overflow, { timeZone: "UTC" }), "-")
  assert.equal(externalProviderSessionTitle({ ...overflow, title: 42 as unknown as string }), "1")

  const merged = mergeExternalProviderSessionsSorted(
    null as unknown as ExternalProviderSessionRecord[],
    [null as unknown as ExternalProviderSessionRecord, overflow],
  )
  assert.equal(merged.length, 1)
  assert.equal(externalProviderSessionSelectionIndex(merged, null as unknown as Record<string, never>), 0)
})

test("withAgentTaskUpdate ignores null/array tasks and non-array session collections", () => {
  const session = {
    id: "room",
    agents: [{ id: "agent" }],
    agent_work: "bad" as unknown,
  } as unknown as RuntimeSession
  assert.equal(withAgentTaskUpdate(session, "room", null as unknown as AgentTaskExecution), session)
  assert.equal(withAgentTaskUpdate(session, "room", [] as unknown as AgentTaskExecution), session)
  const next = withAgentTaskUpdate(session, "room", {
    work_id: "w1",
    room_id: "room",
    agent_id: "agent",
    revision: 1,
    state: "working",
  } as AgentTaskExecution)
  assert.equal(next.agent_work?.length, 1)
})
