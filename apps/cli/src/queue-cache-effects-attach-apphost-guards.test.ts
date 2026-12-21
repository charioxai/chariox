import assert from "node:assert/strict"
import test from "node:test"

import { acceptAppHostOffer, visibleAppClipboardText } from "./app-host-action.js"
import { settleAttachProviderRun } from "./attach-provider-run.js"
import {
  computeTranscriptRebuildScrollTop,
  evaluateTranscriptScrollMonitor,
  shouldLoadShortViewportHistory,
} from "./background-effects.js"
import { reconcileCachedHistory } from "./cached-history-reconciliation.js"
import type { RuntimeSession } from "./cli-types.js"
import type { CliCachedView } from "./client-view-cache.js"
import { LocalIpcError } from "./ipc.js"
import { createTerminalOutputRecordQueue } from "./terminal-output-record-queue.js"

test("createTerminalOutputRecordQueue guards NaN limits and negative delayMs without infinite loops", () => {
  const timers: Array<{ delayMs: number; callback: () => void }> = []
  const processed: number[][] = []
  const queue = createTerminalOutputRecordQueue<number, number>({
    delayMs: -50,
    maxRecordsPerFlush: Number.NaN,
    maxPendingRecords: Number.NaN,
    scheduleTimer(callback, delayMs) {
      timers.push({ delayMs, callback })
      return timers.length
    },
    clearTimer() {},
    processRecords(records) {
      processed.push(records)
    },
  })

  queue.queue([1, 2, 3])
  assert.equal(timers[0]?.delayMs, 0)
  queue.drain()
  assert.deepEqual(processed, [[1], [2], [3]])
  assert.equal(queue.pendingCount(), 0)
})

test("reconcileCachedHistory handles large histories without stack overflow and rejects prototype agent keys", () => {
  const session = { id: "s1", agents: [{ id: "toString" }, { id: "a1" }] } as RuntimeSession
  const protoHistory = {
    sessionId: "s1",
    visibleAgentId: "toString",
    agentEntries: {},
    historyEntries: [],
    promptHistoryEntries: [],
    nextHistoryCursor: { agentId: "toString", cursor: { before_sequence: 1 } },
  }
  const protoCached: CliCachedView = {
    scope: { owner: "u", kernel: "k" },
    sessionId: "s1",
    agentId: "toString",
    alias: "toString",
    sequence: 1,
    savedAt: 1,
    entries: [],
  }
  assert.equal(reconcileCachedHistory(protoCached, session, protoHistory).history, protoHistory)

  // Large entry list (>130k sequences) must not throw RangeError in Math.min/Math.max spread
  const count = 130_000
  const largeCurrent = Array.from({ length: count }, (_, idx) => ({
    id: idx + 10,
    role: "user" as const,
    text: "x",
    historyEntryIndex: idx + 10,
    turnId: idx + 10,
  }))
  const largeHistory = {
    sessionId: "s1",
    visibleAgentId: "a1",
    agentEntries: { a1: largeCurrent },
    historyEntries: largeCurrent,
    promptHistoryEntries: [],
    nextHistoryCursor: { agentId: "a1", cursor: { before_sequence: 10 } },
  }
  const largeCached: CliCachedView = {
    scope: { owner: "u", kernel: "k" },
    sessionId: "s1",
    agentId: "a1",
    alias: "a1",
    sequence: count + 9,
    savedAt: 1,
    entries: [
      { id: 1, role: "user", text: "old", historyEntryIndex: 1, turnId: 1 },
      { id: 10, role: "user", text: "overlap", historyEntryIndex: 10, turnId: 10 },
    ],
  }
  const reconciled = reconcileCachedHistory(largeCached, session, largeHistory)
  assert.equal(reconciled.discard, false)
  assert.equal(reconciled.history.historyEntries.length, count + 1)
  assert.deepEqual(reconciled.history.nextHistoryCursor, { agentId: "a1", cursor: { before_sequence: 1 } })
})

test("background-effects guards NaN scroll coordinates and intro steps", () => {
  assert.deepEqual(evaluateTranscriptScrollMonitor({
    hasScrollbox: true,
    pendingHistoryScrollRestore: 0,
    currentScrollTop: Number.NaN,
    lastTranscriptScrollTop: 15,
    hasMoreHistory: true,
    loadingHistory: false,
  }), { shouldLoadOlderHistory: false, nextLastScrollTop: 15 })

  assert.equal(shouldLoadShortViewportHistory({
    hasScrollbox: true,
    attached: true,
    loadingHistory: false,
    hasMoreHistory: true,
    scrollTop: Number.NaN,
    scrollHeight: 10,
    viewportHeight: 20,
  }), false)

  assert.equal(computeTranscriptRebuildScrollTop({
    previousScrollTop: Number.NaN,
    previousScrollHeight: 40,
    nextScrollHeight: 80,
    viewportHeight: 20,
  }), 0)
})

test("settleAttachProviderRun preserves original launchError when refreshed session lacks agents array", async () => {
  const session = {
    id: "s1",
    project_id: "p1",
    alias: null,
    workspace_id: "/tmp/w",
    worktree_id: "/tmp/w",
    created_at_ms: 1,
    status: "Active",
    active_provider_run_id: null,
    connected_cli_count: 1,
    active_prompt: null,
    queued_prompts: [],
    focused_agent_id: "ag-1",
    agents: [{
      id: "ag-1",
      agent_ref: "ag-1",
      session_id: "s1",
      alias: null,
      provider: "vendor",
      model: "m1",
      effort: "low",
      worktree_id: "/tmp/w",
      state: "Idle",
      is_processing: false,
      grid_row: 0,
      grid_col: 0,
      grid_row_span: 1,
      grid_col_span: 1,
      created_at_ms: 1,
      last_activity_at_ms: 1,
    }],
    config_state: { version: 1, values: {} },
  } as unknown as RuntimeSession

  const launchError = new LocalIpcError("launch", "launch failed", "launch_error", false)
  await assert.rejects(
    settleAttachProviderRun(session, { provider: "vendor", model: "m1", effort: "low" }, "default", false, {
      launchProviderRun: async () => { throw launchError },
      getSessionState: async () => ({ ...session, agents: null as unknown as RuntimeSession["agents"] }),
      tryGetProviderRun: async () => null,
    }),
    (error) => error === launchError,
  )
})

test("app-host-action escapes C1 controls, rejects blank operationId, inherited envelopes, and C1/malformed links", async () => {
  const escaped = visibleAppClipboardText("a\u009b31mb")
  assert.equal(escaped.includes("\u009b"), false)
  assert.equal(JSON.parse(escaped), "a\u009b31mb")

  await assert.rejects(
    acceptAppHostOffer("s1", "   ", async () => { throw new Error("should not send") }, () => {}),
    /operation id must not be empty/,
  )

  const inherited = Object.create({
    AppHostActionAccepted: { operation_id: "op1", action: { kind: "clipboard_write", text: "hi" } },
  })
  await assert.rejects(
    acceptAppHostOffer("s1", "op1", async () => inherited, () => {}),
    /unavailable, already answered, or expired/,
  )

  for (const badUrl of ["not-a-url", "https://example.org/\u009b31m", "https://"]) {
    await assert.rejects(
      acceptAppHostOffer(
        "s1",
        "op1",
        async () => ({ AppHostActionAccepted: { operation_id: "op1", action: { kind: "open_link", url: badUrl } } }),
        () => {},
      ),
      /Invalid App link/,
    )
  }
})
