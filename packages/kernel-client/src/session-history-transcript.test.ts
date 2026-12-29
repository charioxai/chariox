// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import type {
  SessionHistoryEntry,
  SessionHistoryOutlineAgent,
  SessionHistoryPageEntry,
  SessionHistoryOutlineTurn,
} from "./kernel-types.js"
import {
  deferredSessionHistoryRoomNotices,
  hydrateSessionHistoryOutlineAgentEntries,
  hydrateSessionHistoryTranscriptEntries,
  mergePrependedHistoryTranscriptFragments,
  replaceSessionHistoryBlobPlaceholder,
  resolveSessionHistoryBlobLoadTarget,
  stitchPrependedHistoryTranscript,
  type SessionHistoryTranscriptEntry,
  adoptLoadedLiveToolRows,
} from "./session-history-transcript.js"
import { sessionHistoryOutlinePrefetchBlobIds } from "./session-history-outline.js"
import {
  EXTERNAL_PROVIDER_OBSERVED_SOURCE,
} from "./external-provider-observation.js"

test("session history transcript hydration reconstructs tools and suppresses ordinary status noise", () => {
  const entries = hydrateSessionHistoryTranscriptEntries([
    pageEntry(0, "user_prompt", "build\n"),
    pageEntry(1, "provider_reasoning", "thinking...\n", { merge_key: "r-1" }),
    pageEntry(2, "provider_tool", JSON.stringify({
      id: "tool-1",
      tool: "bash",
      status: "running",
      input: { command: "npm test" },
    })),
    pageEntry(3, "provider_status", "OpenCode is idle."),
    pageEntry(4, "provider_output", "all green\n", { merge_key: "a-1" }),
  ])

  assert.deepEqual(entries.map((entry) => entry.role), ["user", "reasoning", "tool", "assistant"])
  assert.equal(entries[0]?.text, "build")
  assert.match(entries[2]?.text ?? "", /\*\*Running npm test\*\*/)
  assert.match(entries[2]?.text ?? "", /npm test/)
  assert.equal(entries[3]?.text, "all green\n")
})

test("a compaction is one compaction row between the turns, never a user prompt", () => {
  const entries = hydrateSessionHistoryTranscriptEntries([
    pageEntry(0, "user_prompt", "plan the migration\n"),
    pageEntry(1, "provider_output", "step one\n", { merge_key: "a-1" }),
    pageEntry(2, "context_compacted", JSON.stringify({ state: "done", summary: "Earlier work, condensed by Claude." }), {
      merge_key: "claude:run-1:compaction:summary-1",
      timestamp_ms: 1_700_000_000_000,
    }),
    pageEntry(3, "provider_output", "step two\n", { merge_key: "a-2" }),
  ])

  assert.deepEqual(entries.map((entry) => entry.role), ["user", "assistant", "compaction", "assistant"])
  assert.deepEqual(JSON.parse(entries[2]?.text ?? "null"), { state: "done", summary: "Earlier work, condensed by Claude." })
  assert.equal(entries.filter((entry) => entry.role === "user").length, 1)
})

test("a compaction that ran and then finished is one row holding its last state", () => {
  const key = "claude:run-1:compaction:0"
  const entries = hydrateSessionHistoryTranscriptEntries([
    pageEntry(0, "user_prompt", "plan\n"),
    pageEntry(1, "context_compacted", JSON.stringify({ state: "running", started_at_ms: 5 }), { merge_key: key }),
    pageEntry(2, "context_compacted", JSON.stringify({ state: "done", summary: "condensed" }), { merge_key: key }),
  ])

  assert.deepEqual(entries.map((entry) => entry.role), ["user", "compaction"])
  assert.deepEqual(JSON.parse(entries[1]?.text ?? "null"), { state: "done", summary: "condensed" })
})

test("session history transcript hydration keeps repeated merge keys scoped to turns", () => {
  const entries = hydrateSessionHistoryTranscriptEntries([
    pageEntry(0, "user_prompt", "first\n", { provider_run_id: "run-1" }),
    pageEntry(1, "provider_output", "first reply\n", {
      provider_run_id: "run-1",
      merge_key: "assistant",
    }),
    pageEntry(2, "user_prompt", "second\n", { provider_run_id: "run-2" }),
    pageEntry(3, "provider_output", "second reply\n", {
      provider_run_id: "run-2",
      merge_key: "assistant",
    }),
  ])

  assert.deepEqual(entries.map((entry) => entry.text), [
    "first",
    "first reply\n",
    "second",
    "second reply\n",
  ])
  assert.deepEqual(entries.map((entry) => entry.turnId), [1, 1, 3, 3])
  assert.deepEqual(entries.map((entry) => entry.providerRunId), ["run-1", "run-1", "run-2", "run-2"])
})

test("session history transcript hydration scopes repeated merge keys by provider run before a turn exists", () => {
  const entries = hydrateSessionHistoryTranscriptEntries([
    pageEntry(0, "provider_output", "first partial\n", {
      provider_run_id: "run-1",
      merge_key: "assistant",
    }),
    pageEntry(1, "provider_output", "second partial\n", {
      provider_run_id: "run-2",
      merge_key: "assistant",
    }),
  ])

  assert.deepEqual(entries.map((entry) => entry.text), [
    "first partial\n",
    "second partial\n",
  ])
  assert.deepEqual(entries.map((entry) => entry.providerRunId), ["run-1", "run-2"])
})

test("session history transcript hydration keeps adjacent unkeyed assistant entries separate", () => {
  const entries = hydrateSessionHistoryTranscriptEntries([
    pageEntry(1, "provider_output", "first blob\n", { provider_run_id: "run-1" }),
    pageEntry(2, "provider_output", "second blob\n", { provider_run_id: "run-1" }),
  ])

  assert.deepEqual(entries.map((entry) => entry.role), ["assistant", "assistant"])
  assert.deepEqual(entries.map((entry) => entry.text), ["first blob\n", "second blob\n"])
  assert.deepEqual(entries.map((entry) => entry.historyEntryIndex), [1, 2])
})

test("session history transcript hydration marks only head partial fragment deferred", () => {
  const entries = hydrateSessionHistoryTranscriptEntries([
    pageEntry(5, "provider_output", "continued reply\n", {
      merge_key: "reply-1",
    }, {
      fragmentStart: 120,
      fragmentEnd: 240,
      totalChars: 240,
    }),
    pageEntry(6, "notice", "reattached"),
  ])

  assert.equal(entries[0]?.historyDeferred, true)
  assert.equal(entries[1]?.historyDeferred, undefined)
})

test("session history transcript hydration preserves external observed metadata", () => {
  const entries = hydrateSessionHistoryTranscriptEntries([
    pageEntry(7, "provider_output", "native ", {
      merge_key: "external:codex:thread-1:item-1",
      source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "item-1",
      observed_at_ms: 123,
      external_observation: {
        settles_active_prompt: false,
        passive_telemetry: true,
      },
    }, { fragmentStart: 0, fragmentEnd: 7, totalChars: 12 }),
    pageEntry(7, "provider_output", "reply", {
      merge_key: "external:codex:thread-1:item-1",
      source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "item-1",
      external_observation: {
        settles_active_prompt: true,
        passive_telemetry: false,
      },
    }, { fragmentStart: 7, fragmentEnd: 12, totalChars: 12 }),
  ])

  assert.equal(entries.length, 1)
  assert.equal(entries[0]?.text, "native reply")
  assert.equal(entries[0]?.source, EXTERNAL_PROVIDER_OBSERVED_SOURCE)
  assert.equal(entries[0]?.externalProvider, "codex")
  assert.equal(entries[0]?.externalProviderSessionId, "thread-1")
  assert.equal(entries[0]?.externalProviderTurnId, "item-1")
  assert.equal(entries[0]?.observedAtMs, 123)
  assert.deepEqual(entries[0]?.externalObservation, {
    settles_active_prompt: true,
    passive_telemetry: false,
  })
})

test("session history transcript hydration does not merge conflicting external observed turns", () => {
  const entries = hydrateSessionHistoryTranscriptEntries([
    pageEntry(7, "provider_output", "first turn\n", {
      merge_key: "assistant",
      source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "turn-1",
    }),
    pageEntry(8, "provider_output", "second turn\n", {
      merge_key: "assistant",
      source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "turn-2",
    }),
  ])

  assert.equal(entries.length, 2)
  assert.deepEqual(entries.map((entry) => entry.text), ["first turn\n", "second turn\n"])
  assert.deepEqual(entries.map((entry) => entry.externalProviderTurnId), ["turn-1", "turn-2"])
})

test("session history transcript hydration preserves external identity across sparse merged chunks", () => {
  const entries = hydrateSessionHistoryTranscriptEntries([
    pageEntry(7, "provider_output", "native ", {
      merge_key: "assistant",
      source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "turn-1",
      observed_at_ms: 1_000,
    }),
    pageEntry(8, "provider_output", "reply", {
      merge_key: "assistant",
      source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
      external_provider: null,
      external_provider_session_id: null,
      external_provider_turn_id: null,
      observed_at_ms: null,
    }),
  ])

  assert.equal(entries.length, 1)
  assert.equal(entries[0]?.text, "native reply")
  assert.equal(entries[0]?.externalProvider, "codex")
  assert.equal(entries[0]?.externalProviderSessionId, "thread-1")
  assert.equal(entries[0]?.externalProviderTurnId, "turn-1")
  assert.equal(entries[0]?.observedAtMs, 1_000)
})

test("session history transcript hydration treats merge keys as opaque metadata", () => {
  const entries = hydrateSessionHistoryTranscriptEntries([
    pageEntry(7, "provider_output", "native reply", {
      merge_key: "external:codex:thread-1:item-1",
      source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
    }),
  ])

  assert.equal(entries.length, 1)
  assert.equal(entries[0]?.source, EXTERNAL_PROVIDER_OBSERVED_SOURCE)
  assert.equal(entries[0]?.externalProvider, null)
  assert.equal(entries[0]?.externalProviderSessionId, null)
  assert.equal(entries[0]?.externalProviderTurnId, null)
})

test("session history transcript hydration hides only metadata-marked passive external provider statuses", () => {
  const entries = hydrateSessionHistoryTranscriptEntries([
    pageEntry(1, "provider_status", "OpenCode status: reconnecting"),
    pageEntry(2, "provider_status", "codex event turn_aborted {\"reason\":\"user\"}", {
      source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "turn-aborted",
    }),
    pageEntry(3, "provider_status", "codex token_count {\"total\":42}", {
      source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "token-count",
      external_observation: {
        settles_active_prompt: false,
        passive_telemetry: true,
      },
    }),
    pageEntry(4, "provider_status", "codex token_count {\"total\":43}", {
      source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "token-count-unmarked",
    }),
  ])

  assert.deepEqual(entries.map((entry) => entry.text), [
    "codex event turn_aborted {\"reason\":\"user\"}",
    "codex token_count {\"total\":43}",
  ])
  assert.equal(entries[0]?.role, "status")
  assert.equal(entries[0]?.source, EXTERNAL_PROVIDER_OBSERVED_SOURCE)
})

test("session history transcript hydration keeps multiple external provider statuses", () => {
  const entries = hydrateSessionHistoryTranscriptEntries([
    pageEntry(0, "user_prompt", "external prompt\n", {
      source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "turn-1",
    }),
    pageEntry(1, "provider_status", "codex turn started", {
      source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "status-started",
      external_observation: {
        settles_active_prompt: false,
        passive_telemetry: false,
      },
    }),
    pageEntry(2, "provider_status", "codex turn aborted", {
      source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "status-aborted",
      external_observation: {
        settles_active_prompt: true,
        passive_telemetry: false,
      },
    }),
  ])

  const statuses = entries.filter((entry) => entry.role === "status")
  assert.deepEqual(statuses.map((entry) => entry.text), [
    "codex turn started",
    "codex turn aborted",
  ])
  assert.deepEqual(statuses.map((entry) => entry.externalProviderTurnId), [
    "status-started",
    "status-aborted",
  ])
  assert.deepEqual(statuses.map((entry) => entry.externalObservation), [
    { settles_active_prompt: false, passive_telemetry: false },
    { settles_active_prompt: true, passive_telemetry: false },
  ])
})

test("session history transcript hydration preserves prompt attachment and prompt identity", () => {
  const attachments = [{
    url: "chariox-terminal://prompt-attachment/attachment-1/Screenshot.png",
    mime: "image/png",
    filename: "Screenshot.png",
    preview_url: "data:image/png;base64,aW1hZ2U=",
  }]
  const entries = hydrateSessionHistoryTranscriptEntries([
    pageEntry(0, "user_prompt", "build\n", {
      source_attachment_id: "attachment-1",
      attachments,
    }),
    pageEntry(1, "provider_output", "native reply\n", {
      source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "turn-1",
      external_observation: {
        settles_active_prompt: true,
        passive_telemetry: false,
      },
    }),
  ], { promptId: "prompt-1" })

  assert.equal(entries[0]?.promptId, "prompt-1")
  assert.equal(entries[0]?.sourceAttachmentId, "attachment-1")
  assert.deepEqual(entries[0]?.attachments, attachments)
  assert.equal(entries[1]?.promptId, "prompt-1")
  assert.deepEqual(entries[1]?.externalObservation, {
    settles_active_prompt: true,
    passive_telemetry: false,
  })
})

test("session history transcript hydration preserves explicit prompt ownership", () => {
  const entries = hydrateSessionHistoryTranscriptEntries([
    pageEntry(0, "user_prompt", "external prompt", {
      prompt_origin: " External ",
    }),
    pageEntry(1, "provider_output", "external reply\n", {
      prompt_origin: "external",
    }),
    pageEntry(2, "user_prompt", "chariox prompt", {
      prompt_origin: "chariox",
    }),
    pageEntry(3, "provider_output", "chariox reply\n", {
      prompt_origin: null,
    }),
  ])

  assert.deepEqual(entries.map((entry) => entry.promptOrigin), [
    "external",
    "external",
    "chariox",
    null,
  ])
})

test("shared history transcript stitch helpers preserve metadata", () => {
  const stitched = stitchPrependedHistoryTranscript(
    [transcriptEntry(1, "assistant", "native ", {
      source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
      externalProvider: "codex",
      externalProviderSessionId: "thread-1",
      externalProviderTurnId: "turn-1",
      observedAtMs: 1_000,
      externalObservation: {
        settles_active_prompt: true,
        passive_telemetry: false,
      },
      historyEntryIndex: 8,
      historyFragmentStart: 0,
      historyFragmentEnd: 7,
      historyTotalChars: 12,
    })],
    [transcriptEntry(2, "assistant", "reply", {
      source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
      externalProvider: "codex",
      externalProviderSessionId: "thread-1",
      externalProviderTurnId: "turn-1",
      observedAtMs: 1_000,
      externalObservation: {
        settles_active_prompt: true,
        passive_telemetry: false,
      },
      historyEntryIndex: 8,
      historyFragmentStart: 7,
      historyFragmentEnd: 12,
      historyTotalChars: 12,
    })],
  )

  assert.equal(stitched.length, 1)
  assert.equal(stitched[0]?.text, "native reply")
  assert.equal(stitched[0]?.source, EXTERNAL_PROVIDER_OBSERVED_SOURCE)
  assert.equal(stitched[0]?.externalProvider, "codex")
  assert.equal(stitched[0]?.externalProviderSessionId, "thread-1")
  assert.equal(stitched[0]?.externalProviderTurnId, "turn-1")
  assert.equal(stitched[0]?.observedAtMs, 1_000)
  assert.deepEqual(stitched[0]?.externalObservation, {
    settles_active_prompt: true,
    passive_telemetry: false,
  })
})

test("shared history transcript fragment merge rebuilds structured tool fragments", () => {
  const toolPayload = JSON.stringify({
    id: "tool-1",
    tool: "bash",
    status: "completed",
    input: { command: "pnpm test" },
    output: "ok",
  })
  const splitAt = Math.floor(toolPayload.length / 2)

  const merged = mergePrependedHistoryTranscriptFragments(
    transcriptEntry(1, "tool", toolPayload.slice(0, splitAt), {
      sourceText: toolPayload.slice(0, splitAt),
      historyEntryIndex: 9,
      historyFragmentStart: 0,
      historyFragmentEnd: splitAt,
      historyTotalChars: toolPayload.length,
      mergeKey: "stale",
    }),
    transcriptEntry(2, "tool", toolPayload.slice(splitAt), {
      sourceText: toolPayload.slice(splitAt),
      historyEntryIndex: 9,
      historyFragmentStart: splitAt,
      historyFragmentEnd: toolPayload.length,
      historyTotalChars: toolPayload.length,
      mergeKey: "stale",
    }),
  )

  assert.equal(merged.mergeKey, "tool-1")
  assert.match(merged.text, /\*\*(Ran|Running) pnpm test\*\*/)
  assert.match(merged.text, /pnpm test/)
  assert.equal(merged.sourceText, toolPayload)
})

test("session history outline hydration carries prompt identity into entries and blob placeholders", () => {
  const entries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [{
      turn_id: "turn-1",
      prompt_id: "prompt-1",
      prompt_origin: "external",
      external_provider: " codex ",
      external_provider_session_id: " thread-1 ",
      external_provider_turn_id: " user-1 ",
      started_at_ms: 1,
      lifecycle: "completed",
      completed_at_ms: 2,
      user_prompt: pageEntry(0, "user_prompt", "build\n", {
        source_attachment_id: "attachment-1",
        attachments: [{
          url: "chariox-terminal://prompt-attachment/attachment-1/Screenshot.png",
          mime: "image/png",
          filename: "Screenshot.png",
          preview_url: "data:image/png;base64,aW1hZ2U=",
        }],
      }),
      entries: [pageEntry(1, "provider_reasoning", "thinking\n")],
      summary: pageEntry(2, "provider_output", "done\n"),
      blobs: [blob("blob-1", "provider_tool", 3, "tool", "1 tool called")],
    }],
    next_cursor: null,
  } satisfies SessionHistoryOutlineAgent)

  assert.equal(entries.find((entry) => entry.role === "user")?.promptId, "prompt-1")
  assert.equal(entries.find((entry) => entry.role === "user")?.promptOrigin, "external")
  assert.equal(entries.find((entry) => entry.role === "reasoning")?.promptId, "prompt-1")
  assert.equal(entries.find((entry) => entry.role === "reasoning")?.promptOrigin, "external")
  assert.equal(entries.find((entry) => entry.role === "reasoning")?.sourceAttachmentId, "attachment-1")
  assert.equal(entries.find((entry) => entry.role === "reasoning")?.attachments, undefined)
  assert.equal(entries.find((entry) => entry.historyBlobId === "blob-1")?.promptId, "prompt-1")
  assert.equal(entries.find((entry) => entry.historyBlobId === "blob-1")?.promptOrigin, "external")
  assert.equal(entries.find((entry) => entry.historyBlobId === "blob-1")?.sourceAttachmentId, "attachment-1")
  assert.equal(entries.find((entry) => entry.historyBlobId === "blob-1")?.attachments, undefined)
  const prompt = entries.find((entry) => entry.role === "user")
  assert.equal(prompt?.source, EXTERNAL_PROVIDER_OBSERVED_SOURCE)
  assert.equal(prompt?.externalProvider, "codex")
  assert.equal(prompt?.externalProviderSessionId, "thread-1")
  assert.equal(prompt?.externalProviderTurnId, "user-1")
  const placeholder = entries.find((entry) => entry.historyBlobId === "blob-1")
  assert.equal(placeholder?.source, EXTERNAL_PROVIDER_OBSERVED_SOURCE)
  assert.equal(placeholder?.externalProvider, "codex")
  assert.equal(placeholder?.externalProviderSessionId, "thread-1")
  assert.equal(placeholder?.externalProviderTurnId, "user-1")
})

test("session history outline hydration coalesces adjacent keyed provider output chunks", () => {
  const entries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [{
      turn_id: "turn-1",
      prompt_id: "prompt-1",
      started_at_ms: 1,
      lifecycle: "completed",
      completed_at_ms: 2,
      user_prompt: pageEntry(0, "user_prompt", "reply exactly\n"),
      entries: [
        pageEntry(1, "provider_output", "LOCAL_DEPLOYED", {
          provider_run_id: "run-1",
          merge_key: "assistant-part-1",
        }),
        pageEntry(2, "provider_output", "_WORKFLOW_COMPLETED", {
          provider_run_id: "run-1",
          merge_key: "assistant-part-1",
        }),
      ],
      summary: null,
      blobs: [],
    }],
    next_cursor: null,
  } satisfies SessionHistoryOutlineAgent)

  const assistantEntries = entries.filter((entry) => entry.role === "assistant")
  assert.equal(assistantEntries.length, 1)
  assert.equal(assistantEntries[0]?.text, "LOCAL_DEPLOYED_WORKFLOW_COMPLETED")
  assert.equal(assistantEntries[0]?.providerRunId, "run-1")
})

test("session history outline hydration preserves repeated substring deltas", () => {
  const response = "LOCAL_DEPLOYED_WORKFLOW_SOURCE_39669-1784318586221_COMPLETED"
  const chunks = [
    "LOCAL",
    "_DEP",
    "LOY",
    "ED",
    "_WORK",
    "FLOW",
    "_SOURCE",
    "_",
    "396",
    "69",
    "-",
    "178",
    "431",
    "858",
    "622",
    "1",
    "_COMPLE",
    "TED",
  ]
  const entries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [{
      turn_id: "turn-1",
      prompt_id: "prompt-1",
      started_at_ms: 1,
      lifecycle: "completed",
      completed_at_ms: 2,
      user_prompt: pageEntry(0, "user_prompt", "reply exactly\n"),
      entries: chunks.slice(0, -1).map((text, index) => pageEntry(index + 1, "provider_output", text, {
        provider_run_id: "run-1",
        merge_key: "assistant-part-1",
      })),
      summary: pageEntry(chunks.length, "provider_output", chunks.at(-1) ?? "", {
        provider_run_id: "run-1",
        merge_key: "assistant-part-1",
      }),
      blobs: [],
    }],
    next_cursor: null,
  } satisfies SessionHistoryOutlineAgent)

  const assistantEntries = entries.filter((entry) => entry.role === "assistant")
  assert.equal(assistantEntries.length, 1)
  assert.equal(assistantEntries[0]?.text, response)
})

test("session history outline hydration maps blob kinds to stable transcript roles", () => {
  const entries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [{
      turn_id: "turn-1",
      prompt_id: "prompt-1",
      started_at_ms: 1,
      lifecycle: "completed",
      completed_at_ms: 2,
      user_prompt: pageEntry(0, "user_prompt", "prompt\n"),
      entries: [],
      summary: null,
      blobs: [
        blob("blob-output", "provider_output", 1, "assistant", "assistant summary"),
        blob("blob-reasoning", "provider_reasoning", 2, "reasoning", "reasoning summary"),
        blob("blob-tool", "provider_tool", 3, "tool", "tool summary"),
        blob("blob-error", "provider_error", 4, "error", "error summary"),
        blob("blob-status", "provider_status", 5, "status", "status summary"),
        blob("blob-notice", "notice", 6, "notice", "notice summary"),
      ],
    }],
    next_cursor: null,
  } satisfies SessionHistoryOutlineAgent)

  assert.deepEqual(
    entries
      .filter((entry) => entry.historyBlobId)
      .map((entry) => [entry.historyBlobId, entry.role]),
    [
      ["blob-output", "tool"],
      ["blob-reasoning", "reasoning"],
      ["blob-tool", "tool"],
      ["blob-error", "error"],
      ["blob-status", "status"],
      ["blob-notice", "status"],
    ],
  )
})

test("session history blob load target resolves only expandable unloaded placeholders", () => {
  const placeholder = transcriptEntry(1, "tool", "placeholder", {
    historyBlobId: "blob-1",
    historyBlobAgentId: "agent-1",
  })

  assert.deepEqual(resolveSessionHistoryBlobLoadTarget(placeholder, false), {
    agentId: "agent-1",
    blobId: "blob-1",
  })
  const { historyBlobAgentId: _agentId, ...withoutAgentId } = placeholder
  const { historyBlobId: _blobId, ...withoutBlobId } = placeholder
  assert.equal(resolveSessionHistoryBlobLoadTarget(placeholder, true), null)
  assert.equal(resolveSessionHistoryBlobLoadTarget({ ...placeholder, historyBlobLoaded: true }, false), null)
  assert.equal(resolveSessionHistoryBlobLoadTarget({ ...placeholder, historyBlobLoading: true }, false), null)
  assert.equal(resolveSessionHistoryBlobLoadTarget(withoutAgentId, false), null)
  assert.equal(resolveSessionHistoryBlobLoadTarget(withoutBlobId, false), null)
  assert.equal(resolveSessionHistoryBlobLoadTarget(null, false), null)
})

test("session history outline hydration orders turns and keeps stable turn ids", () => {
  const currentOnlyEntries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [outlineTurn(20, "prompt-current", "current prompt\n", "current reply\n")],
    next_cursor: null,
  })
  const currentOnlyTurnId = currentOnlyEntries.find((entry) => entry.promptId === "prompt-current" && entry.role === "user")?.turnId

  const prependedEntries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [
      outlineTurn(10, "prompt-older", "older prompt\n", "older reply\n"),
      outlineTurn(20, "prompt-current", "current prompt\n", "current reply\n"),
    ],
    next_cursor: null,
  })
  const semanticEntries = prependedEntries.filter((entry) => entry.text !== "click to collapse")
  const prependedTurnId = prependedEntries.find((entry) => entry.promptId === "prompt-current" && entry.role === "user")?.turnId

  assert.deepEqual(semanticEntries.map((entry) => entry.text.trim()), [
    "older prompt",
    "older reply",
    "current prompt",
    "current reply",
  ])
  assert.equal(currentOnlyTurnId, 21)
  assert.equal(prependedTurnId, currentOnlyTurnId)
})

test("session history outline hydration keeps incomplete external turns active", () => {
  const entries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [{
      turn_id: "turn-1",
      prompt_id: "prompt-1",
      prompt_origin: "external",
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "user-1",
      started_at_ms: 1,
      lifecycle: "open",
      completed_at_ms: null,
      user_prompt: pageEntry(0, "user_prompt", "external prompt\n"),
      entries: [pageEntry(1, "provider_reasoning", "still thinking\n")],
      summary: pageEntry(2, "provider_output", "partial assistant\n"),
      blobs: [blob("blob-1", "provider_tool", 3, "tool", "running tool")],
    }],
    next_cursor: null,
  } satisfies SessionHistoryOutlineAgent)

  assert.equal(entries.find((entry) => entry.role === "turn_toggle"), undefined)
  assert.deepEqual(entries.filter((entry) => !entry.hidden).map((entry) => entry.role), [
    "user",
    "reasoning",
    "assistant",
    "tool",
  ])
  assert.equal(entries.find((entry) => entry.role === "user")?.historyTurnCompletedAtMs, null)
  assert.equal(entries.find((entry) => entry.role === "assistant")?.historyTurnCompletedAtMs, null)
  assert.equal(entries.find((entry) => entry.role === "user")?.historyTurnLifecycle, "open")
  assert.equal(entries.find((entry) => entry.role === "assistant")?.historyTurnLifecycle, "open")
})

test("session history outline hydration treats invalid completion markers as incomplete", () => {
  const entries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [{
      turn_id: "turn-1",
      prompt_id: "prompt-1",
      started_at_ms: 1,
      lifecycle: "open",
      completed_at_ms: Number.NaN,
      user_prompt: pageEntry(0, "user_prompt", "external prompt\n"),
      entries: [pageEntry(1, "provider_reasoning", "still thinking\n")],
      summary: pageEntry(2, "provider_output", "partial assistant\n"),
      blobs: [blob("blob-1", "provider_tool", 3, "tool", "running tool")],
    }],
    next_cursor: null,
  } satisfies SessionHistoryOutlineAgent)

  assert.equal(entries.find((entry) => entry.role === "turn_toggle"), undefined)
  assert.deepEqual(entries.filter((entry) => !entry.hidden).map((entry) => entry.role), [
    "user",
    "reasoning",
    "assistant",
    "tool",
  ])
  assert.equal(entries.find((entry) => entry.role === "user")?.historyTurnCompletedAtMs, null)
  assert.equal(entries.find((entry) => entry.role === "assistant")?.historyTurnCompletedAtMs, null)
  assert.equal(entries.find((entry) => entry.role === "user")?.historyTurnLifecycle, "open")
  assert.equal(entries.find((entry) => entry.role === "assistant")?.historyTurnLifecycle, "open")
})

test("session history outline hydration keeps absent completion markers active", () => {
  const entries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [({
      turn_id: "turn-1",
      prompt_id: "prompt-1",
      started_at_ms: 1,
      lifecycle: "open",
      user_prompt: pageEntry(0, "user_prompt", "external prompt\n"),
      entries: [pageEntry(1, "provider_reasoning", "still thinking\n")],
      summary: pageEntry(2, "provider_output", "partial assistant\n"),
      blobs: [blob("blob-1", "provider_tool", 3, "tool", "running tool")],
    } as SessionHistoryOutlineTurn)],
    next_cursor: null,
  } satisfies SessionHistoryOutlineAgent)

  assert.equal(entries.find((entry) => entry.role === "turn_toggle"), undefined)
  assert.deepEqual(entries.filter((entry) => !entry.hidden).map((entry) => entry.role), [
    "user",
    "reasoning",
    "assistant",
    "tool",
  ])
  assert.equal(entries.find((entry) => entry.role === "user")?.historyTurnCompletedAtMs, undefined)
  assert.equal(entries.find((entry) => entry.role === "assistant")?.historyTurnCompletedAtMs, undefined)
  assert.equal(entries.find((entry) => entry.role === "user")?.historyTurnLifecycle, "open")
  assert.equal(entries.find((entry) => entry.role === "assistant")?.historyTurnLifecycle, "open")
})

test("session history outline hydration does not mark sparse external turn metadata as observed", () => {
  const entries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [{
      turn_id: "turn-1",
      prompt_id: "prompt-1",
      prompt_origin: " External ",
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: null,
      started_at_ms: 1,
      lifecycle: "completed",
      completed_at_ms: 2,
      user_prompt: pageEntry(0, "user_prompt", "external prompt\n"),
      entries: [pageEntry(1, "provider_output", "external reply\n")],
      summary: null,
      blobs: [blob("blob-1", "provider_reasoning", 2, "thinking", "reasoning")],
    }],
    next_cursor: null,
  } satisfies SessionHistoryOutlineAgent)

  const prompt = entries.find((entry) => entry.role === "user")
  const assistant = entries.find((entry) => entry.role === "assistant")
  const placeholder = entries.find((entry) => entry.historyBlobId === "blob-1")
  assert.equal(prompt?.source, undefined)
  assert.equal(prompt?.promptOrigin, "external")
  assert.equal(assistant?.source, undefined)
  assert.equal(assistant?.promptOrigin, "external")
  assert.equal(placeholder?.source, undefined)
  assert.equal(placeholder?.promptOrigin, "external")
  assert.equal(prompt?.externalProvider, "codex")
  assert.equal(prompt?.externalProviderSessionId, "thread-1")
  assert.equal(prompt?.externalProviderTurnId, null)
  assert.equal(prompt?.historyTurnLifecycle, "completed")
  assert.equal(assistant?.historyTurnLifecycle, "completed")
  assert.equal(placeholder?.historyTurnLifecycle, "completed")
})

test("session history outline hydration preserves provider identity without inferring prompt ownership", () => {
  const entries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [{
      turn_id: "turn-1",
      prompt_id: "prompt-1",
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "user-1",
      started_at_ms: 1,
      lifecycle: "completed",
      completed_at_ms: 2,
      user_prompt: pageEntry(0, "user_prompt", "external prompt\n"),
      entries: [pageEntry(1, "provider_output", "external reply\n")],
      summary: null,
      blobs: [blob("blob-1", "provider_reasoning", 2, "thinking", "reasoning")],
    }],
    next_cursor: null,
  } satisfies SessionHistoryOutlineAgent)

  const prompt = entries.find((entry) => entry.role === "user")
  const assistant = entries.find((entry) => entry.role === "assistant")
  const placeholder = entries.find((entry) => entry.historyBlobId === "blob-1")
  assert.equal(prompt?.source, undefined)
  assert.equal(assistant?.source, undefined)
  assert.equal(placeholder?.source, undefined)
  assert.equal(prompt?.promptOrigin, undefined)
  assert.equal(assistant?.promptOrigin, undefined)
  assert.equal(placeholder?.promptOrigin, undefined)
  assert.equal(prompt?.externalProvider, "codex")
  assert.equal(prompt?.externalProviderSessionId, "thread-1")
  assert.equal(prompt?.externalProviderTurnId, "user-1")
  assert.equal(assistant?.externalProvider, "codex")
  assert.equal(assistant?.externalProviderSessionId, "thread-1")
  assert.equal(assistant?.externalProviderTurnId, "user-1")
  assert.equal(placeholder?.externalProvider, "codex")
  assert.equal(placeholder?.externalProviderSessionId, "thread-1")
  assert.equal(placeholder?.externalProviderTurnId, "user-1")
})

test("session history outline hydration does not infer external ownership for chariox-origin turns", () => {
  const entries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [{
      turn_id: "turn-1",
      prompt_id: "prompt-1",
      prompt_origin: "chariox",
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "user-1",
      started_at_ms: 1,
      lifecycle: "completed",
      completed_at_ms: 2,
      user_prompt: pageEntry(0, "user_prompt", "chariox prompt\n"),
      entries: [pageEntry(1, "provider_output", "chariox reply\n")],
      summary: null,
      blobs: [blob("blob-1", "provider_tool", 2, "tool", "1 tool called")],
    }],
    next_cursor: null,
  } satisfies SessionHistoryOutlineAgent)

  const prompt = entries.find((entry) => entry.role === "user")
  const assistant = entries.find((entry) => entry.role === "assistant")
  const placeholder = entries.find((entry) => entry.historyBlobId === "blob-1")
  assert.equal(prompt?.source, undefined)
  assert.equal(prompt?.promptOrigin, "chariox")
  assert.equal(assistant?.source, undefined)
  assert.equal(assistant?.promptOrigin, "chariox")
  assert.equal(placeholder?.source, undefined)
  assert.equal(placeholder?.promptOrigin, "chariox")
  assert.equal(prompt?.externalProvider, "codex")
  assert.equal(prompt?.externalProviderSessionId, "thread-1")
  assert.equal(prompt?.externalProviderTurnId, "user-1")
  assert.equal(placeholder?.externalProvider, "codex")
  assert.equal(placeholder?.externalProviderSessionId, "thread-1")
  assert.equal(placeholder?.externalProviderTurnId, "user-1")
})

test("session history blob replacement keeps incomplete external turns active", () => {
  const entries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [{
      turn_id: "turn-1",
      prompt_id: "prompt-1",
      prompt_origin: "external",
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "user-1",
      started_at_ms: 1,
      lifecycle: "open",
      completed_at_ms: null,
      user_prompt: pageEntry(0, "user_prompt", "external prompt\n"),
      entries: [pageEntry(1, "provider_reasoning", "still thinking\n")],
      summary: pageEntry(3, "provider_output", "partial assistant\n"),
      blobs: [blob("blob-1", "provider_tool", 2, "tool", "running tool")],
    }],
    next_cursor: null,
  } satisfies SessionHistoryOutlineAgent)
  const placeholder = entries.find((entry) => entry.historyBlobId === "blob-1")
  assert.ok(placeholder)

  const replaced = replaceSessionHistoryBlobPlaceholder(
    entries,
    "blob-1",
    {
      blob_id: "blob-1",
      entries: [pageEntry(2, "provider_tool", JSON.stringify({
        id: "tool-1",
        tool: "bash",
        status: "running",
        output: "",
      }))],
    },
    [],
  )

  assert.equal(replaced.find((entry) => entry.role === "turn_toggle"), undefined)
  assert.deepEqual(replaced.filter((entry) => !entry.hidden).map((entry) => entry.role), [
    "user",
    "reasoning",
    "tool",
    "assistant",
  ])
  assert.equal(replaced.find((entry) => entry.role === "tool")?.historyTurnCompletedAtMs, null)
  assert.equal(replaced.find((entry) => entry.role === "tool")?.historyTurnLifecycle, "open")
})

test("session history blob replacement preserves prompt and external turn metadata", () => {
  const entries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [{
      turn_id: "turn-1",
      prompt_id: "prompt-1",
      prompt_origin: "external",
      external_provider: "codex",
      external_provider_session_id: "thread-1",
      external_provider_turn_id: "user-1",
      started_at_ms: 1,
      lifecycle: "completed",
      completed_at_ms: 2,
      user_prompt: pageEntry(0, "user_prompt", "build\n", {
        source_attachment_id: "attachment-1",
        attachments: [{
          url: "chariox-terminal://prompt-attachment/attachment-1/Screenshot.png",
          mime: "image/png",
          filename: "Screenshot.png",
          preview_url: "data:image/png;base64,aW1hZ2U=",
        }],
      }),
      entries: [],
      summary: pageEntry(2, "provider_output", "done\n"),
      blobs: [blob("blob-1", "provider_tool", 1, "tool", "1 tool called")],
    }],
    next_cursor: null,
  } satisfies SessionHistoryOutlineAgent)
  const placeholder = entries.find((entry) => entry.historyBlobId === "blob-1")
  assert.ok(placeholder)

  const replaced = replaceSessionHistoryBlobPlaceholder(
    entries,
    "blob-1",
    {
      blob_id: "blob-1",
      entries: [pageEntry(1, "provider_tool", JSON.stringify({
        id: "tool-1",
        tool: "bash",
        status: "completed",
        output: "ok",
      }))],
    },
    [],
  )

  const tool = replaced.find((entry) => entry.role === "tool")
  assert.equal(tool?.promptId, "prompt-1")
  assert.equal(tool?.promptOrigin, "external")
  assert.equal(tool?.sourceAttachmentId, "attachment-1")
  assert.equal(tool?.attachments, undefined)
  assert.equal(tool?.source, EXTERNAL_PROVIDER_OBSERVED_SOURCE)
  assert.equal(tool?.externalProvider, "codex")
  assert.equal(tool?.externalProviderSessionId, "thread-1")
  assert.equal(tool?.externalProviderTurnId, "user-1")
  assert.equal(tool?.historyTurnLifecycle, "completed")
})

function pageEntry(
  entryIndex: number,
  kind: SessionHistoryEntry["kind"],
  text: string,
  overrides: Partial<SessionHistoryEntry> = {},
  pageOverrides: {
    fragmentStart?: number
    fragmentEnd?: number
    totalChars?: number
  } = {},
): SessionHistoryPageEntry {
  return {
    entry_index: entryIndex,
    fragment_start: pageOverrides.fragmentStart ?? 0,
    fragment_end: pageOverrides.fragmentEnd ?? text.length,
    total_chars: pageOverrides.totalChars ?? text.length,
    entry: {
      kind,
      text,
      ...overrides,
    },
  }
}

test("failed outline hydration preserves settled failure on prompt and output", () => {
  const entries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [{ ...outlineTurn(10, "prompt-1", "run the check", "partial progress"), lifecycle: "failed" }],
    next_cursor: null,
  })

  assert.deepEqual(entries.map((entry) => entry.role), ["user", "assistant"])
  for (const entry of entries) {
    assert.equal(entry.historyTurnLifecycle, "failed")
    assert.equal(entry.historyTurnCompletedAtMs, 11)
  }
})

function outlineTurn(
  entryIndex: number,
  promptId: string,
  promptText: string,
  replyText: string,
) {
  return {
    turn_id: `turn-${entryIndex}`,
    prompt_id: promptId,
    started_at_ms: entryIndex,
    lifecycle: "completed",
    completed_at_ms: entryIndex + 1,
    user_prompt: pageEntry(entryIndex, "user_prompt", promptText),
    entries: [pageEntry(entryIndex + 1, "provider_output", replyText)],
    summary: null,
    blobs: [],
  }
}

function blob(
  blobId: string,
  kind: SessionHistoryEntry["kind"],
  sequenceStart: number,
  title: string,
  summary: string,
) {
  return {
    blob_id: blobId,
    kind,
    title,
    summary,
    sequence_start: sequenceStart,
    sequence_end: sequenceStart,
    entry_count: 1,
    total_chars: 80,
    timestamp_ms: sequenceStart,
  }
}

function transcriptEntry(
  id: number,
  role: SessionHistoryTranscriptEntry["role"],
  text: string,
  overrides: Partial<SessionHistoryTranscriptEntry> = {},
): SessionHistoryTranscriptEntry {
  return {
    id,
    role,
    text,
    ...overrides,
  }
}

// MP-08 / MP-10 (panes R11): a turn-end rebuild keeps tool rows the TUI has in
// full; only calls it never saw stay unloaded placeholders.
test("turn-end history rebuild adopts loaded live tool rows by tool id", () => {
  const snapshot = JSON.stringify({ id: "call-1", tool: "bash", status: "completed", input: { command: "ls" }, output: "README.md" })
  const history = [
    { id: 1, role: "tool", text: "", sourceText: "", turnId: 1, mergeKey: "call-1", historyBlobId: "history:3:4", blobCollapsible: true, blobCollapsed: true, blobTitle: "Listed files" },
    { id: 2, role: "tool", text: "", sourceText: "", turnId: 1, mergeKey: "call-2", historyBlobId: "history:6:7", blobCollapsible: true, blobCollapsed: true, blobTitle: "Ran pwd" },
  ]
  const live = [
    { id: 9, role: "tool", text: "Listed files", sourceText: snapshot, turnId: 1, mergeKey: "call-1", blobCollapsible: true, blobCollapsed: false },
  ]

  const adopted = adoptLoadedLiveToolRows(history as never[], live as never[]) as Array<Record<string, unknown>>

  assert.equal(adopted[0]?.historyBlobId, undefined)
  assert.equal(adopted[0]?.sourceText, snapshot)
  assert.equal(adopted[0]?.blobCollapsed, false)
  assert.equal(adopted[1]?.historyBlobId, "history:6:7")
})

// MP-08 / MP-10 (panes Phase-1 drill, PANE-01/PANE-06): blobs loaded with the
// outline render as real rows (assistant text, one row per tool call in
// output order), not "assistant output · N entries" placeholders.
test("session history outline hydration renders blobs loaded with the outline in place", () => {
  const call = (status: string) => JSON.stringify({ id: "call-1", tool: "read", status, input: { filePath: "README.md" } })
  const entries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [{
      turn_id: "turn-1",
      prompt_id: "prompt-1",
      started_at_ms: 1,
      lifecycle: "completed",
      completed_at_ms: 2,
      user_prompt: pageEntry(10, "user_prompt", "read it"),
      entries: [pageEntry(12, "provider_output", "Reading the file.", { merge_key: "text-12" })],
      summary: null,
      blobs: [
        { ...blob("history:11:13", "provider_tool", 11, "1 tool called", ""), sequence_end: 13, entry_count: 2 },
        blob("history:14:14", "provider_output", 14, "assistant output", "1 entries, 5 chars"),
      ],
    }],
    next_cursor: null,
    loadedBlobs: [
      { blob_id: "history:11:13", entries: [pageEntry(11, "provider_tool", call("running")), pageEntry(13, "provider_tool", call("completed"))] },
      { blob_id: "history:14:14", entries: [pageEntry(14, "provider_output", "Done.", { merge_key: "text-14" })] },
    ],
  })

  const rows = entries.filter((entry) => entry.role !== "turn_toggle")
  assert.deepEqual(rows.map((entry) => entry.role), ["user", "tool", "assistant", "assistant"])
  assert.equal(rows.some((entry) => entry.historyBlobId), false)
  assert.match(rows[1]!.sourceText ?? "", /completed/)
  assert.deepEqual(rows.slice(2).map((entry) => entry.text), ["Reading the file.", "Done."])
})

test("session history outline prefetch loads assistant blobs and the latest turn's rows", () => {
  const turn = (index: number, blobs: ReturnType<typeof blob>[]) => ({ ...outlineTurn(index, `prompt-${index}`, "go", "ok"), blobs })
  const ids = sessionHistoryOutlinePrefetchBlobIds({
    turns: [
      turn(10, [blob("old-tool", "provider_tool", 11, "", ""), blob("old-text", "provider_output", 12, "", "")]),
      turn(20, [blob("new-tool", "provider_tool", 21, "", ""), blob("new-thought", "provider_reasoning", 22, "", ""), blob("new-text", "provider_output", 23, "", "")]),
    ],
  })
  assert.deepEqual(ids, ["new-tool", "new-thought", "new-text", "old-text"])
})

test("MP-08/MP-10 empty internal prompt projection retains only the provider reply", () => {
  const entries = hydrateSessionHistoryOutlineAgentEntries({
    agent_id: "agent-1",
    turns: [outlineTurn(10, "agent-event-1", "", "Reminder delivered")],
    next_cursor: null,
  })
  assert.deepEqual(entries.map(entry => entry.role), ["assistant"])
  assert.equal(entries[0]?.text, "Reminder delivered")
  assert.equal(entries[0]?.promptId, "agent-event-1")
})

test("row325 turn-less agent and room notices hydrate before turns in sequence order without duplicates", () => {
  const noticePage = (entry_index: number, agent_id: string | null, text: string, timestamp_ms: number) => ({
    entry_index,
    fragment_start: 0,
    fragment_end: text.length,
    total_chars: text.length,
    entry: {
      provider_run_id: null,
      agent_id,
      source_attachment_id: null,
      kind: "notice" as const,
      notice_kind: "error" as const,
      text,
      timestamp_ms,
    },
  })
  const entries = hydrateSessionHistoryOutlineAgentEntries(
    {
      agent_id: "agent-1",
      notices: [noticePage(5, "agent-1", "Chariox trusted /work/proj for Claude Code.", 100)],
      turns: [outlineTurn(10, "prompt-1", "hi", "hello")],
      next_cursor: null,
    },
    {
      roomNotices: [
        noticePage(3, null, "Kernel storage has space again. The kernel is saving changes again.", 90),
        noticePage(5, "agent-1", "Chariox trusted /work/proj for Claude Code.", 100),
      ],
    },
  )
  assert.deepEqual(
    entries.map((entry) => ({ role: entry.role, text: entry.text })),
    [
      { role: "notice", text: "Kernel storage has space again. The kernel is saving changes again." },
      { role: "notice", text: "Chariox trusted /work/proj for Claude Code." },
      { role: "user", text: "hi" },
      { role: "assistant", text: "hello" },
    ],
  )

  // Mid-conversation and post-turn Room notices are merged chronologically by entry_index
  // between turns rather than hoisted ahead of the first turn.
  const multiTurnEntries = hydrateSessionHistoryOutlineAgentEntries(
    {
      agent_id: "agent-1",
      turns: [
        outlineTurn(10, "prompt-1", "first", "reply-1"),
        outlineTurn(20, "prompt-2", "second", "reply-2"),
      ],
      next_cursor: null,
    },
    {
      roomNotices: [
        noticePage(3, null, "Pre-turn room notice.", 90),
        noticePage(15, null, "Mid-conversation room notice.", 150),
        noticePage(25, null, "Post-turn room notice.", 250),
      ],
    },
  )
  assert.deepEqual(
    multiTurnEntries.map((entry) => ({ role: entry.role, text: entry.text })),
    [
      { role: "notice", text: "Pre-turn room notice." },
      { role: "user", text: "first" },
      { role: "assistant", text: "reply-1" },
      { role: "notice", text: "Mid-conversation room notice." },
      { role: "user", text: "second" },
      { role: "assistant", text: "reply-2" },
      { role: "notice", text: "Post-turn room notice." },
    ],
  )

  // When next_cursor is non-null (older turns remain above this page), pre-turn roomNotices older
  // than the earliest loaded turn are held back, while notices at or after the turn render chronologically.
  const pagedEntries = hydrateSessionHistoryOutlineAgentEntries(
    {
      agent_id: "agent-1",
      turns: [outlineTurn(10, "prompt-2", "second", "reply-2")],
      next_cursor: { before_sequence: 10 },
    },
    {
      roomNotices: [
        noticePage(3, null, "Pre-turn room notice.", 90),
        noticePage(15, null, "Recent room notice.", 150),
      ],
    },
  )
  assert.deepEqual(
    pagedEntries.map((entry) => ({ role: entry.role, text: entry.text })),
    [
      { role: "user", text: "second" },
      { role: "assistant", text: "reply-2" },
      { role: "notice", text: "Recent room notice." },
    ],
  )

  // deferredSessionHistoryRoomNotices returns ONLY pre-turn roomNotices (< earliestTurnSeq) so
  // loading the oldest page delivers held-back pre-turn notices without duplicating recent ones.
  const deferred = deferredSessionHistoryRoomNotices(
    {
      agent_id: "agent-1",
      turns: [outlineTurn(10, "prompt-2", "second", "reply-2")],
      next_cursor: { before_sequence: 10 },
    },
    [
      noticePage(3, null, "Pre-turn room notice.", 90),
      noticePage(15, null, "Recent room notice.", 150),
    ],
  )
  assert.deepEqual(deferred.map((entry) => entry.entry_index), [3])
})

test("row 2174 / row 2950: session history transcript hydration keeps only error notices and hides internal/status notices", () => {
  const entries = hydrateSessionHistoryTranscriptEntries([
    pageEntry(1, "notice", "Attachment att-1 requested cancellation of active prompt p-1.", {
      notice_kind: "internal",
    }),
    pageEntry(2, "notice", "A message from agent-1 is waiting for worker, which you stopped.", {
      notice_kind: "status",
    }),
    pageEntry(3, "notice", "Prompt dispatch failed after acknowledgement: timeout", {
      notice_kind: "error",
    }),
  ])

  assert.deepEqual(
    entries.map((entry) => ({ role: entry.role, text: entry.text })),
    [
      { role: "notice", text: "Prompt dispatch failed after acknowledgement: timeout" },
    ],
  )
})
