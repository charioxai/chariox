import assert from "node:assert/strict"
import test from "node:test"
import { makeSession } from "./shell-executor.test-support.js"
import { formatProviderProcesses } from "./shell-provider-format.js"
import { formatCloudCollaborators, formatSessionInvites, formatSessionList } from "./shell-session-format.js"
import { splitTerminalOutputSequences } from "./terminal-output-sequences.js"
import { formatSessionUsage } from "./usage-report.js"
import { deriveWorkflowPromptState, resolveActiveWorkflowRun } from "./workflow-prompt-state.js"
import { workflowPublicationPackageDigest } from "./workflow-publication-package-digest.js"

test("splitTerminalOutputSequences rejects null records and integer-overflow length sums", () => {
  assert.throws(() => splitTerminalOutputSequences(null as unknown as Record<string, unknown>), /malformed/)
  assert.throws(
    () => splitTerminalOutputSequences({
      sequence: 0,
      sequence_end: 1,
      sequence_byte_lengths: [Number.MAX_SAFE_INTEGER, 2],
      bytes: [1, 2],
    }),
    /malformed/,
  )
  assert.throws(
    () => splitTerminalOutputSequences({
      sequence: 0,
      sequence_end: Number.MAX_SAFE_INTEGER,
      sequence_byte_lengths: [1],
      bytes: [1],
    }),
    /malformed/,
  )
})

test("formatSessionUsage guards missing maps and non-finite counters", () => {
  const text = formatSessionUsage({
    session_id: "s1",
    turns: [],
    agents: null as unknown as Record<string, never>,
    delegation_trees: [] as unknown as Record<string, never>,
    total: {
      turns: Number.NaN,
      unavailable_turns: -2,
      usage: {
        input_tokens: Number.NaN,
        cached_input_tokens: Number.POSITIVE_INFINITY,
        output_tokens: -5,
        reasoning_tokens: 7,
        cache_write: null,
        cache_write_5m: null,
        cache_write_1h: null,
      },
    },
  })
  assert.match(text, /Session: 0 turns; input unavailable; cached unavailable; output unavailable; reasoning 7; 0 unavailable turns/)
})

test("workflowPublicationPackageDigest rejects malformed entries and duplicate paths", () => {
  assert.throws(
    () => workflowPublicationPackageDigest(null as unknown as never),
    /must be an array/,
  )
  assert.throws(
    () => workflowPublicationPackageDigest([{ path: "a.txt", content: "not-bytes" as unknown as Uint8Array, executable: false }]),
    /entry is invalid/,
  )
  assert.throws(
    () => workflowPublicationPackageDigest([
      { path: "dup.txt", content: Buffer.from("a"), executable: false },
      { path: "dup.txt", content: Buffer.from("b"), executable: false },
    ]),
    /duplicate path: dup\.txt/,
  )
})

test("resolveActiveWorkflowRun and deriveWorkflowPromptState handle NaN timestamps and non-array inputs", () => {
  const active = resolveActiveWorkflowRun("wf-1", [
    { id: "run-nan", workflow_id: "wf-1", status: "Running", created_at_ms: Number.NaN },
    { id: "run-good", workflow_id: "wf-1", status: "Running", created_at_ms: 10 },
    { id: "run-nan-2", workflow_id: "wf-1", status: "Queued", created_at_ms: Number.NaN },
  ])
  assert.equal(active?.id, "run-good")
  assert.equal(resolveActiveWorkflowRun("wf-1", null as unknown as never), null)

  const state = deriveWorkflowPromptState({
    workflowScreenActive: true,
    workflows: null as unknown as never,
    workflowRuns: null as unknown as never,
    agents: null as unknown as never,
    selectedWorkflowId: "wf-1",
    selectedWorkflowNodeId: "n1",
  })
  assert.equal(state.enabled, false)
  assert.equal(state.disabledReason, "no workflow selected")
})

test("shell-session-format and shell-provider-format survive non-finite counts and non-array fields", () => {
  const list = formatSessionList([
    makeSession({
      id: "s1",
      connected_cli_count: Number.NaN,
      agents: null as unknown as never,
    }),
  ])
  assert.match(list, /0 CLIs/)

  const invites = formatSessionInvites([
    { invite_id: "bad-exp", revoked_at_ms: null, expires_at_ms: Number.NaN, max_uses: 5, used_count: 0 } as never,
    { invite_id: "bad-uses", revoked_at_ms: null, expires_at_ms: null, max_uses: 5, used_count: Number.NaN } as never,
    { invite_id: "ok-1", revoked_at_ms: null, expires_at_ms: 2000, max_uses: 5, used_count: 1 } as never,
  ], 1000)
  assert.match(invites, /ok-1 uses=1\/5/)
  assert.doesNotMatch(invites, /bad-exp|bad-uses/)

  assert.match(
    formatCloudCollaborators([{ user_id: "u1", email: "u1@example.com", shared_session_count: Number.NaN } as never]),
    /shared_sessions=0/,
  )

  const procs = formatProviderProcesses([
    {
      process_id: "p1",
      provider: "codex",
      process_label: "codex",
      pid: 123,
      resident_set_bytes: null,
      status: "idle",
      teardown_safe: false,
      owner_session_ids: null,
      attached_session_ids: null,
      active_workflow_run_ids: null,
      teardown_blockers: null,
    } as never,
  ])
  assert.match(procs, /p1 codex codex pid=123 rss=unknown status=idle safe=false sessions=- next=inspect/)
})
