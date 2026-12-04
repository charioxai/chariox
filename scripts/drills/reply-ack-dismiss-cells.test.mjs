import assert from "node:assert/strict"
import test from "node:test"
import {
  computeExitCode,
  runDrillLifecycle,
  verifyDismissOutcome,
  verifyReplyScript,
} from "./reply-ack-dismiss-cells.mjs"

function toolEntry(tool) {
  return { kind: "provider_tool", text: JSON.stringify(tool) }
}

function makeOutline(turns, prefetchedBlobs) {
  return {
    agents: [
      {
        agent_id: "receiver",
        turns,
        prefetched_blobs: prefetchedBlobs,
      },
    ],
  }
}

test("#1856-1 FAIL verdict produces nonzero exit code even without uncaught exception", () => {
  assert.equal(computeExitCode([{ cell: "31-31a", result: "PASS" }], false), 0)
  assert.equal(computeExitCode([{ cell: "31-31a", result: "PASS" }, { cell: "31-31b", result: "FAIL" }], false), 1)
  assert.equal(computeExitCode([], true), 1)
})

test("#1856-2 rows 31 and 515 verify original turn read sent.sequence and 515 acked exact sequence", () => {
  const originalTurn = {
    turn_id: "t1",
    prompt_id: "prompt-orig",
    blobs: [{ blob_id: "b-inbox" }, { blob_id: "b-ack" }],
    entries: [],
  }
  const laterTurn = {
    turn_id: "t2",
    prompt_id: "prompt-wake",
    blobs: [{ blob_id: "b-wake-ack" }],
    entries: [],
  }

  // Row 31a: never called events_inbox -> must fail even without events_ack.
  const noInboxOutline = makeOutline([{ ...originalTurn, blobs: [] }], [])
  assert.equal(
    verifyReplyScript(noInboxOutline, { variant: "31a", sequence: 42, promptId: "prompt-orig" }).followed,
    false,
  )

  // Row 31a: events_inbox did not return sequence 42 -> must fail.
  const wrongSeqInbox = makeOutline(
    [{ ...originalTurn, blobs: [{ blob_id: "b-inbox" }] }],
    [{
      blob_id: "b-inbox",
      entries: [
        toolEntry({ id: "t1", tool: "mcp__chariox__chariox_events_inbox", status: "running", started_at_ms: 1, input: {} }),
        toolEntry({ id: "t1", tool: "mcp__chariox__chariox_events_inbox", status: "completed", started_at_ms: 1, input: {}, output: JSON.stringify({ events: [{ sequence: 99 }] }) }),
      ],
    }],
  )
  assert.equal(
    verifyReplyScript(wrongSeqInbox, { variant: "31a", sequence: 42, promptId: "prompt-orig" }).followed,
    false,
  )

  // Row 31a: original turn read sequence 42 and did not call events_ack -> pass.
  const valid31a = makeOutline(
    [{ ...originalTurn, blobs: [{ blob_id: "b-inbox" }] }],
    [{
      blob_id: "b-inbox",
      entries: [
        toolEntry({ id: "t1", tool: "mcp__chariox__chariox_events_inbox", status: "running", started_at_ms: 1, input: {} }),
        toolEntry({ id: "t1", tool: "mcp__chariox__chariox_events_inbox", status: "completed", started_at_ms: 1, input: {}, output: JSON.stringify({ events: [{ sequence: 42 }] }) }),
      ],
    }],
  )
  assert.equal(
    verifyReplyScript(valid31a, { variant: "31a", sequence: 42, promptId: "prompt-orig" }).followed,
    true,
  )

  // Row 515: acked wrong sequence (99 instead of 42) -> must fail.
  const wrongAck515 = makeOutline(
    [originalTurn],
    [
      {
        blob_id: "b-inbox",
        entries: [
          toolEntry({ id: "t1", tool: "mcp__chariox__chariox_events_inbox", status: "completed", started_at_ms: 1, input: {}, output: JSON.stringify({ events: [{ sequence: 42 }] }) }),
        ],
      },
      {
        blob_id: "b-ack",
        entries: [
          toolEntry({ id: "t2", tool: "mcp__chariox__chariox_events_ack", status: "completed", started_at_ms: 2, input: { sequence: 99, handled: true }, output: JSON.stringify({ acknowledged: 99 }) }),
        ],
      },
    ],
  )
  assert.equal(
    verifyReplyScript(wrongAck515, { variant: "515", sequence: 42, promptId: "prompt-orig" }).followed,
    false,
  )

  // Row 515: ack happened only in a later turn -> must fail.
  const laterTurnAck515 = makeOutline(
    [{ ...originalTurn, blobs: [{ blob_id: "b-inbox" }] }, laterTurn],
    [
      {
        blob_id: "b-inbox",
        entries: [
          toolEntry({ id: "t1", tool: "mcp__chariox__chariox_events_inbox", status: "completed", started_at_ms: 1, input: {}, output: JSON.stringify({ events: [{ sequence: 42 }] }) }),
        ],
      },
      {
        blob_id: "b-wake-ack",
        entries: [
          toolEntry({ id: "t2", tool: "mcp__chariox__chariox_events_ack", status: "completed", started_at_ms: 2, input: { sequence: 42, handled: true }, output: JSON.stringify({ acknowledged: 42 }) }),
        ],
      },
    ],
  )
  assert.equal(
    verifyReplyScript(laterTurnAck515, { variant: "515", sequence: 42, promptId: "prompt-orig" }).followed,
    false,
  )

  // Row 515: original turn read sequence 42 and acked sequence 42 with handled: true -> pass.
  const valid515 = makeOutline(
    [originalTurn],
    [
      {
        blob_id: "b-inbox",
        entries: [
          toolEntry({ id: "t1", tool: "mcp__chariox__chariox_events_inbox", status: "completed", started_at_ms: 1, input: {}, output: JSON.stringify({ events: [{ sequence: 42 }] }) }),
        ],
      },
      {
        blob_id: "b-ack",
        entries: [
          toolEntry({ id: "t2", tool: "mcp__chariox__chariox_events_ack", status: "completed", started_at_ms: 2, input: { sequence: 42, handled: true }, output: JSON.stringify({ acknowledged: 42 }) }),
        ],
      },
    ],
  )
  assert.equal(
    verifyReplyScript(valid515, { variant: "515", sequence: 42, promptId: "prompt-orig" }).followed,
    true,
  )
})

test("#1856-2 row 684 verdict requires repeat ACK outcome and settled inbox/card", () => {
  const base = {
    dismissed: { InteractionResponded: { outcome: "answered" } },
    first: { ok: true, value: { acknowledged: 17 } },
    second: { ok: true, value: { acknowledged: 17 } },
    sequence: 17,
    after: null,
    cardAfter: null,
  }
  assert.equal(verifyDismissOutcome(base), true)
  assert.equal(verifyDismissOutcome({ ...base, second: { ok: false, error: "unexpected error" } }), false)
  assert.equal(verifyDismissOutcome({ ...base, second: { ok: true, value: { acknowledged: 99 } } }), false)
  assert.equal(verifyDismissOutcome({ ...base, after: { sequence: 17, state: "pending" } }), false)
  assert.equal(verifyDismissOutcome({ ...base, cardAfter: { id: "still-open" } }), false)
})

test("#1856-3 setup/coldRestart failure still stops the started drill kernel", async () => {
  let stopped = false
  let notedError = false
  const { caughtError } = await runDrillLifecycle({
    start: async () => ({
      stop: async () => { stopped = true },
      note: () => {},
    }),
    setup: async () => { throw new Error("coldRestart failed") },
    run: async () => { throw new Error("should not run") },
    onError: () => { notedError = true },
  })
  assert.equal(stopped, true, "kernel.stop() must run when setup/coldRestart throws")
  assert.equal(caughtError, true)
  assert.equal(notedError, true)
})
