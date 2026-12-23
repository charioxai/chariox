import assert from "node:assert/strict"
import test from "node:test"
import {
  sessionAgentActivityRecordForAgent,
  sessionHasAgentActivityProjection,
  sessionHasPromptStateProjection,
} from "./session-agent-prompt-state.js"
import { decideBootstrapAction, selectAttachableSession } from "./session-bootstrap-policy.js"
import { mergeAdjacentSessionHistoryPageEntries } from "./session-history-page-entries.js"
import { formatTranscriptPreview, previewLineForSessionHistoryEntry } from "./session-history-preview.js"
import type { RuntimeSession, SessionHistoryEntry, SessionHistoryPageEntry } from "./kernel-types.js"

test("session-agent-prompt-state ignores prototype keys and array projection maps", () => {
  const session = {
    id: "s1",
    agents: [{ id: "toString" }],
    prompt_states: [] as unknown,
    agent_activity: Object.create({ toString: { status: "working" } }),
  } as unknown as RuntimeSession
  assert.equal(sessionHasPromptStateProjection(session), false)
  assert.equal(sessionHasAgentActivityProjection(session), true)
  assert.equal(sessionAgentActivityRecordForAgent(session, "toString"), null)
})

test("session-bootstrap-policy guards NaN created_at_ms and whitespace-only sessionId", () => {
  const picked = selectAttachableSession(
    [
      { id: "nan", workspace_id: "/w", worktree_id: "/w", status: "Active", created_at_ms: Number.NaN },
      { id: "real", workspace_id: "/w", worktree_id: "/w", status: "Active", created_at_ms: 50 },
    ],
    "/w",
    "/w",
  )
  assert.equal(picked?.id, "real")
  assert.deepEqual(decideBootstrapAction({ sessionId: "   " }, [], "/w", "/w"), { action: "none" })
})

test("session-history-page-entries and preview guard NaN total_chars, circular observations, and non-string text", () => {
  const circular: Record<string, unknown> = {}
  circular.self = circular
  const merged = mergeAdjacentSessionHistoryPageEntries([
    null as unknown as SessionHistoryPageEntry,
    {
      entry_index: 1,
      fragment_start: 0,
      fragment_end: 3,
      total_chars: Number.NaN,
      entry: { kind: "provider_output", text: "abc", external_observation: circular } as unknown as SessionHistoryEntry,
    },
    {
      entry_index: 1,
      fragment_start: 3,
      fragment_end: 6,
      total_chars: 6,
      entry: { kind: "provider_output", text: "def", external_observation: circular } as unknown as SessionHistoryEntry,
    },
  ])
  assert.equal(merged.length, 1)
  assert.equal(merged[0]!.total_chars, 6)
  assert.equal(merged[0]!.entry.text, "abcdef")

  assert.equal(formatTranscriptPreview(null as unknown as []), "")
  assert.equal(previewLineForSessionHistoryEntry({ kind: "provider_output", text: null as unknown as string }), null)
})
