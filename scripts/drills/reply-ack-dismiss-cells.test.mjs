import assert from "node:assert/strict"
import test from "node:test"
import {
  computeExitCode,
  hydrateOutlineToolBlobs,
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

test("#1856-2 rows 31 and 515 verify original turn read sent.sequence and 515 acked exact sequence", async () => {
  const originalTurn = {
    turn_id: "t1",
    prompt_id: "prompt-orig",
    blobs: [
      { blob_id: "b-inbox", kind: "provider_tool" },
      { blob_id: "b-ack", kind: "provider_tool" },
    ],
    entries: [],
  }
  const laterTurn = {
    turn_id: "t2",
    prompt_id: "prompt-wake",
    blobs: [{ blob_id: "b-wake-ack", kind: "provider_tool" }],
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
    [{ ...originalTurn, blobs: [{ blob_id: "b-inbox", kind: "provider_tool" }] }],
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
    [{ ...originalTurn, blobs: [{ blob_id: "b-inbox", kind: "provider_tool" }] }],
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

  // Row 515: ack happened only in a later turn (kernel only prefetches the latest turn's provider_tool blobs) ->
  // hydrating the older target turn sees its inbox read, while the later turn's ack still fails row 515.
  const laterTurnAck515 = makeOutline(
    [{ ...originalTurn, blobs: [{ blob_id: "b-inbox", kind: "provider_tool" }] }, laterTurn],
    [
      {
        blob_id: "b-wake-ack",
        entries: [
          toolEntry({ id: "t2", tool: "mcp__chariox__chariox_events_ack", status: "completed", started_at_ms: 2, input: { sequence: 42, handled: true }, output: JSON.stringify({ acknowledged: 42 }) }),
        ],
      },
    ],
  )
  const fetchedRequests = []
  const hydratedLaterTurnAck515 = await hydrateOutlineToolBlobs(laterTurnAck515, {
    sessionId: "room-1",
    promptId: "prompt-orig",
    rpc: async request => {
      fetchedRequests.push(request)
      return {
        SessionHistoryBlobContents: {
          blobs: [
            {
              blob_id: "b-inbox",
              entries: [
                toolEntry({ id: "t1", tool: "mcp__chariox__chariox_events_inbox", status: "completed", started_at_ms: 1, input: {}, output: JSON.stringify({ events: [{ sequence: 42 }] }) }),
              ],
            },
          ],
        },
      }
    },
  })
  assert.deepEqual(fetchedRequests, [
    {
      GetSessionHistoryBlobContents: {
        session_id: "room-1",
        agent_id: "receiver",
        blob_ids: ["b-inbox"],
      },
    },
  ])
  const laterTurnCheck = verifyReplyScript(hydratedLaterTurnAck515, { variant: "515", sequence: 42, promptId: "prompt-orig" })
  assert.equal(laterTurnCheck.readExactRequest, true)
  assert.equal(laterTurnCheck.ackOk, false)
  assert.equal(laterTurnCheck.followed, false)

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

test("#1954-P2 hydrateOutlineToolBlobs fetches unprefetched provider_tool blobs for older turns in 64-blob batches", async () => {
  // Kernel prefetch_outline_blobs only prefetches provider_tool blobs for the latest turn (index 0).
  // When a later wake turn runs on receiver, the original turn's provider_tool blobs are absent from prefetched_blobs.
  const originalTurn = {
    turn_id: "t1",
    prompt_id: "prompt-orig",
    blobs: [
      { blob_id: "history:10:10", kind: "provider_reasoning" },
      { blob_id: "history:11:12", kind: "provider_tool" },
      { blob_id: "history:13:14", kind: "provider_tool" },
      { blob_id: "history:15:15", kind: "provider_output" },
    ],
    entries: [],
  }
  const wakeTurn = {
    turn_id: "t2",
    prompt_id: "prompt-wake",
    blobs: [{ blob_id: "history:20:21", kind: "provider_tool" }],
    entries: [],
  }
  const rawOutline = makeOutline(
    [originalTurn, wakeTurn],
    [
      {
        blob_id: "history:20:21",
        entries: [
          toolEntry({ id: "wake-1", tool: "mcp__chariox__chariox_events_inbox", status: "completed", started_at_ms: 9, input: {}, output: JSON.stringify({ events: [] }) }),
        ],
      },
    ],
  )

  // Without hydration, verifyReplyScript misses the older turn's unprefetched provider_tool blobs.
  const unhydrated = verifyReplyScript(rawOutline, { variant: "515", sequence: 42, promptId: "prompt-orig" })
  assert.equal(unhydrated.followed, false)
  assert.equal(unhydrated.readExactRequest, false)

  const calls = []
  const hydrated = await hydrateOutlineToolBlobs(rawOutline, {
    sessionId: "room-42",
    promptId: "prompt-orig",
    rpc: async request => {
      calls.push(request)
      return {
        SessionHistoryBlobContents: {
          blobs: [
            {
              blob_id: "history:11:12",
              entries: [
                toolEntry({ id: "t1", tool: "mcp__chariox__chariox_events_inbox", status: "completed", started_at_ms: 1, input: {}, output: JSON.stringify({ events: [{ sequence: 42 }] }) }),
              ],
            },
            {
              blob_id: "history:13:14",
              entries: [
                toolEntry({ id: "t2", tool: "mcp__chariox__chariox_events_ack", status: "completed", started_at_ms: 2, input: { sequence: 42, handled: true }, output: JSON.stringify({ acknowledged: 42 }) }),
              ],
            },
          ],
        },
      }
    },
  })

  assert.deepEqual(calls, [
    {
      GetSessionHistoryBlobContents: {
        session_id: "room-42",
        agent_id: "receiver",
        blob_ids: ["history:11:12", "history:13:14"],
      },
    },
  ])
  const after = verifyReplyScript(hydrated, { variant: "515", sequence: 42, promptId: "prompt-orig" })
  assert.equal(after.readExactRequest, true)
  assert.equal(after.ackOk, true)
  assert.equal(after.followed, true)
  assert.deepEqual(after.called, ["events_inbox", "events_ack"])

  // Re-hydrating an already hydrated outline makes no RPC calls.
  let repeatCalls = 0
  await hydrateOutlineToolBlobs(hydrated, {
    sessionId: "room-42",
    promptId: "prompt-orig",
    rpc: async () => { repeatCalls++; return { SessionHistoryBlobContents: { blobs: [] } } },
  })
  assert.equal(repeatCalls, 0)

  // Missing blobs above the kernel's 64-blob per-request cap are fetched in chunks of 64.
  const manyBlobs = Array.from({ length: 70 }, (_, i) => ({ blob_id: `history:${i}:${i}`, kind: "provider_tool" }))
  const batchSizes = []
  const chunked = await hydrateOutlineToolBlobs(
    makeOutline([{ turn_id: "t-many", prompt_id: "prompt-many", blobs: manyBlobs, entries: [] }], []),
    {
      sessionId: "room-42",
      promptId: "prompt-many",
      rpc: async request => {
        const ids = request.GetSessionHistoryBlobContents.blob_ids
        batchSizes.push(ids.length)
        return { SessionHistoryBlobContents: { blobs: ids.map(blob_id => ({ blob_id, entries: [] })) } }
      },
    },
  )
  assert.deepEqual(batchSizes, [64, 6])
  assert.equal(chunked.agents[0].prefetched_blobs.length, 70)

  // Missing blob in response fails clearly instead of silently leaving the outline unhydrated.
  await assert.rejects(
    hydrateOutlineToolBlobs(rawOutline, {
      sessionId: "room-42",
      promptId: "prompt-orig",
      rpc: async () => ({ SessionHistoryBlobContents: { blobs: [{ blob_id: "history:11:12", entries: [] }] } }),
    }),
    /omitted blob/,
  )
})

test("#1856-2 row 684 verdict requires repeat ACK outcome and settled inbox/card", () => {
  const base = {
    dismissed: { InteractionResponded: { outcome: "dismissed" } },
    first: { ok: true, value: { acknowledged: 17 } },
    second: { ok: true, value: { acknowledged: 17 } },
    sequence: 17,
    after: null,
    cardAfter: null,
  }
  assert.equal(verifyDismissOutcome(base), true)
  assert.equal(verifyDismissOutcome({ ...base, dismissed: { InteractionResponded: { outcome: "answered" } } }), false)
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
