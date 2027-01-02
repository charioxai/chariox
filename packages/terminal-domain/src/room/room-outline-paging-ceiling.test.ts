// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"

import { FakeLink, kernelId } from "../navigator/test-support.js"
import { historyBlobReader } from "./history-blob-reader.js"
import { createOutlineFitLoader } from "./load-outline-fit.js"
import { startRoomSession } from "./room-session.js"

const replyTooLarge = () =>
  new BrowserKernelRequestError({
    code: "reply_too_large",
    message: "the answer is larger than one relay reply; ask for it in pages (offset/length or the list's cursor)",
    retryable: false,
  })

const settle = async () => {
  for (let i = 0; i < 60; i++) await Promise.resolve()
}

const sessionState = (agents: readonly { id: string; alias: string }[] = [{ id: "a1", alias: "Agent" }], activity: Record<string, unknown> = {}) => ({
  SessionState: {
    session: { id: "r1", active_interactions: [], agents: agents.map(agent => ({ ...agent, provider: "codex", model: "gpt-0-demo" })) },
    agent_activity: activity,
  },
})

const makeEntry = (sequence: number, kind: string, text: string) => ({
  entry_index: sequence,
  entry: { kind, text },
})

const makeBlob = (start: number, end: number, preview = `call-${start}`) => ({
  blob_id: `history:${start}-${end}`,
  kind: "provider_tool",
  title: "Tool",
  summary: preview,
  sequence_start: start,
  sequence_end: end,
  entry_count: end - start + 1,
  total_chars: 100,
  timestamp_ms: 1000 + start,
  preview,
})

test("row3127: scrolling up through a split turn merges all pieces with zero doubled or missing steps and survives live refreshes", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1124 }

  const page1Turn = {
    turn_id: "turn-giant",
    started_at_ms: 100,
    lifecycle: "completed",
    completed_at_ms: 500,
    user_prompt: makeEntry(10, "user_prompt", "run giant turn"),
    summary: makeEntry(100, "provider_output", "final summary"),
    entries: [makeEntry(80, "provider_output", "step 80")],
    blobs: [makeBlob(11, 95, "straddling-completed"), makeBlob(70, 70), makeBlob(90, 90)],
  }
  const page2Turn = {
    turn_id: "turn-giant",
    started_at_ms: 100,
    lifecycle: "completed",
    completed_at_ms: 500,
    user_prompt: makeEntry(10, "user_prompt", "run giant turn"),
    entries: [makeEntry(50, "provider_output", "step 50")],
    blobs: [makeBlob(40, 40), makeBlob(60, 60)],
  }
  const page3GiantPiece = {
    turn_id: "turn-giant",
    started_at_ms: 100,
    lifecycle: "completed",
    completed_at_ms: 500,
    user_prompt: makeEntry(10, "user_prompt", "run giant turn"),
    entries: [makeEntry(20, "provider_output", "step 20")],
    blobs: [makeBlob(11, 11, "straddling-running"), makeBlob(30, 30)],
  }
  const olderTurn = {
    turn_id: "turn-prev",
    started_at_ms: 50,
    lifecycle: "completed",
    completed_at_ms: 60,
    user_prompt: makeEntry(1, "user_prompt", "earlier prompt"),
    summary: makeEntry(5, "provider_output", "earlier answer"),
    entries: [],
    blobs: [],
  }
  const liveRefreshTail = {
    turn_id: "turn-giant",
    started_at_ms: 100,
    lifecycle: "completed",
    completed_at_ms: 600,
    user_prompt: makeEntry(10, "user_prompt", "run giant turn"),
    summary: makeEntry(106, "provider_output", "updated final summary"),
    entries: [makeEntry(80, "provider_output", "step 80")],
    blobs: [makeBlob(11, 95, "straddling-completed"), makeBlob(70, 70), makeBlob(90, 90), makeBlob(105, 105)],
  }

  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState(),
          history: { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [page1Turn], next_cursor: { before_sequence: 70 } }] } },
        },
      }
    }
    if ("GetSessionState" in request) return sessionState()
    if ("GetSessionHistoryOutline" in request) {
      const asked = request.GetSessionHistoryOutline as { cursor?: { before_sequence: number } | null }
      if (asked.cursor?.before_sequence === 70) {
        return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [page2Turn], next_cursor: { before_sequence: 40 } }] } }
      }
      if (asked.cursor?.before_sequence === 40) {
        return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [olderTurn, page3GiantPiece], next_cursor: null }] } }
      }
      return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [liveRefreshTail], next_cursor: { before_sequence: 70 } }] } }
    }
    return {}
  }

  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  t.after(() => room.close())
  await settle()
  assert.equal(room.state.get().phase, "ready")
  assert.deepEqual(room.state.get().transcripts.a1!.cursor, { before_sequence: 70 })

  await room.pageOlder("a1")
  await settle()
  assert.deepEqual(room.state.get().transcripts.a1!.cursor, { before_sequence: 40 })

  await room.pageOlder("a1")
  await settle()
  const afterScroll = room.state.get().transcripts.a1!
  assert.equal(afterScroll.cursor, null)
  assert.deepEqual(afterScroll.turns.map(turn => turn.turn_id), ["turn-prev", "turn-giant"])
  const merged = afterScroll.turns[1]!
  assert.equal((merged.summary as { entry: { text: string } }).entry.text, "final summary")
  assert.deepEqual((merged.entries ?? []).map(entry => (entry as { entry_index: number }).entry_index), [20, 50, 80])
  assert.deepEqual((merged.blobs ?? []).map(blob => blob.blob_id), [
    "history:11-95",
    "history:30-30",
    "history:40-40",
    "history:60-60",
    "history:70-70",
    "history:90-90",
  ])

  // A live refresh carrying only the newest tail (>= 70) must keep the already-loaded older pieces (< 70) and cursor=null.
  link.emit({ event: "terminal_output", session_id: "r1", agent_id: "a1", records: [] } as never)
  await settle()
  const afterLive = room.state.get().transcripts.a1!
  assert.equal(afterLive.cursor, null)
  const mergedAfterLive = afterLive.turns.find(turn => turn.turn_id === "turn-giant")!
  assert.equal((mergedAfterLive.summary as { entry: { text: string } }).entry.text, "updated final summary")
  assert.deepEqual((mergedAfterLive.entries ?? []).map(entry => (entry as { entry_index: number }).entry_index), [20, 50, 80])
  assert.deepEqual((mergedAfterLive.blobs ?? []).map(blob => blob.blob_id), [
    "history:11-95",
    "history:30-30",
    "history:40-40",
    "history:60-60",
    "history:70-70",
    "history:90-90",
    "history:105-105",
  ])

  await room.close()
})

test("row3127: reply_too_large on AttachSessionView or live refresh stops cleanly without arming a retry loop", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1124 }
  const seenAttach: number[] = []
  const scheduled: (() => void)[] = []

  link.answer = request => {
    if ("AttachSessionView" in request) {
      seenAttach.push((request.AttachSessionView as { latest_prompt_count: number }).latest_prompt_count)
      throw replyTooLarge()
    }
    return {}
  }

  const room = startRoomSession({
    kernelId: link.kernelId,
    roomId: "r1",
    openKernelLink: () => link,
    acknowledge: async () => ({ acknowledged: true }),
    schedule: run => {
      scheduled.push(run)
      return () => {}
    },
  })
  t.after(() => room.close())
  await settle()
  assert.deepEqual(seenAttach, [4], "must send a single attach request without retry")
  assert.equal(room.state.get().phase, "failed")
  assert.equal(scheduled.length, 0, "reply_too_large must never arm a background retry loop")
  await room.close()

  const refreshLink = new FakeLink(kernelId("k2"))
  refreshLink.statusValue = { state: "ready", protocol: 1124 }
  const seenOutline: number[] = []
  const refreshScheduled: (() => void)[] = []
  refreshLink.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState(),
          history: { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [], next_cursor: null }] } },
        },
      }
    }
    if ("GetSessionHistoryOutline" in request) {
      seenOutline.push((request.GetSessionHistoryOutline as { latest_prompt_count: number }).latest_prompt_count)
      throw replyTooLarge()
    }
    return {}
  }
  const room2 = startRoomSession({
    kernelId: refreshLink.kernelId,
    roomId: "r1",
    openKernelLink: () => refreshLink,
    acknowledge: async () => ({ acknowledged: true }),
    schedule: run => {
      refreshScheduled.push(run)
      return () => {}
    },
  })
  t.after(() => room2.close())
  await settle()
  refreshLink.emit({ event: "terminal_output", session_id: "r1", agent_id: "a1", records: [] } as never)
  await settle()
  assert.deepEqual(seenOutline, [2], "refresh sends one 2-turn request without retry")
  assert.equal(refreshScheduled.length, 0, "reply_too_large on refresh must never arm a background retry loop")
  await room2.close()
})

test("row3127: AttachSessionView omitting an idle agent with last_completed_turn fetches it via follow-up outline", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1124 }
  const fetchedAgents: string[][] = []

  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState(
            [{ id: "a1", alias: "Primary" }, { id: "a2", alias: "IdleSecond" }],
            { a2: { working: false, unread_idle_output: false, last_completed_turn: { turn_id: "t-a2" } } },
          ),
          history: {
            SessionHistoryOutline: {
              agents: [{
                agent_id: "a1",
                turns: [{
                  turn_id: "t-a1",
                  started_at_ms: 10,
                  lifecycle: "completed",
                  user_prompt: makeEntry(10, "user_prompt", "p1"),
                  summary: makeEntry(11, "provider_output", "a1"),
                  entries: [],
                  blobs: [],
                }],
                next_cursor: null,
              }],
              remaining_agent_ids: ["a2"],
            },
          },
        },
      }
    }
    if ("GetSessionHistoryOutline" in request) {
      const asked = request.GetSessionHistoryOutline as { agent_ids?: string[] }
      fetchedAgents.push(asked.agent_ids ?? [])
      return {
        SessionHistoryOutline: {
          agents: [{
            agent_id: "a2",
            turns: [{
              turn_id: "t-a2",
              started_at_ms: 20,
              lifecycle: "completed",
              user_prompt: makeEntry(20, "user_prompt", "p2"),
              summary: makeEntry(21, "provider_output", "a2"),
              entries: [],
              blobs: [],
            }],
            next_cursor: null,
          }],
        },
      }
    }
    return {}
  }

  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  t.after(() => room.close())
  await settle()
  await new Promise(resolve => setTimeout(resolve, 25))
  await settle()
  assert.deepEqual(fetchedAgents, [["a2"]])
  assert.deepEqual(room.state.get().transcripts.a2?.turns.map(turn => turn.turn_id), ["t-a2"])
  await room.close()
})

test("row3127: historyBlobReader splits a multi-blob batch on reply_too_large and resolves every blob", async () => {
  const sent: string[][] = []
  const link = {
    send: async <T,>(request: Record<string, unknown>): Promise<T> => {
      if ("GetSessionHistoryBlobContents" in request) {
        const ids = (request.GetSessionHistoryBlobContents as { blob_ids: string[] }).blob_ids
        sent.push(ids)
        if (ids.length > 1) throw replyTooLarge()
        return { SessionHistoryBlobContents: { blobs: ids.map(blob_id => ({ blob_id, entries: [] })) } } as T
      }
      if ("GetSessionHistoryBlobContent" in request) {
        const blobId = (request.GetSessionHistoryBlobContent as { blob_id: string }).blob_id
        sent.push([blobId])
        return { SessionHistoryBlobContent: { blob_id: blobId, entries: [] } } as T
      }
      throw new Error("unexpected request")
    },
  }
  const readBlob = historyBlobReader(link, "r1")
  const results = await Promise.all([
    readBlob("a1", makeBlob(1, 1)),
    readBlob("a1", makeBlob(2, 2)),
    readBlob("a1", makeBlob(3, 3)),
  ])
  assert.deepEqual(results.map(blob => blob.blob_id), ["history:1-1", "history:2-2", "history:3-3"])
  assert.ok(sent[0]!.length === 3, "starts with batched read")
  assert.ok(sent.some(ids => ids.length === 1), "splits down on reply_too_large")
})

test("row3127: historyBlobReader rejects every queued blob when outline-fit chunk load fails in catch", async () => {
  const sendError = new Error("transport disconnected")
  const link = {
    send: async <T,>(): Promise<T> => {
      throw sendError
    },
  }
  const failingLoader = createOutlineFitLoader({
    importChunk: async () => {
      throw new TypeError("Failed to fetch dynamically imported module")
    },
  })
  const readBlob = historyBlobReader(link, "r1", failingLoader)
  const settled = await Promise.allSettled([
    readBlob("a1", makeBlob(1, 1)),
    readBlob("a1", makeBlob(2, 2)),
  ])
  assert.equal(settled.length, 2)
  for (const outcome of settled) {
    assert.equal(outcome.status, "rejected")
    assert.equal(outcome.reason, sendError)
  }
})

test("row3127: live split turn advancing past a gap rebases cursor instead of silently dropping middle steps", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1124 }

  const initialTail = {
    turn_id: "turn-growing",
    started_at_ms: 100,
    lifecycle: "open",
    user_prompt: makeEntry(10, "user_prompt", "long task"),
    entries: [makeEntry(400, "provider_output", "step 400")],
    blobs: [makeBlob(350, 350), makeBlob(500, 500)],
  }
  const jumpedTail = {
    turn_id: "turn-growing",
    started_at_ms: 100,
    lifecycle: "open",
    user_prompt: makeEntry(10, "user_prompt", "long task"),
    entries: [makeEntry(1400, "provider_output", "step 1400")],
    blobs: [makeBlob(1350, 1350), makeBlob(1500, 1500)],
  }
  const middleSlice = {
    turn_id: "turn-growing",
    started_at_ms: 100,
    lifecycle: "open",
    user_prompt: makeEntry(10, "user_prompt", "long task"),
    entries: [makeEntry(900, "provider_output", "step 900")],
    blobs: [makeBlob(800, 800)],
  }

  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState(),
          history: { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [initialTail], next_cursor: { before_sequence: 350 } }] } },
        },
      }
    }
    if ("GetSessionHistoryOutline" in request) {
      const asked = request.GetSessionHistoryOutline as { cursor?: { before_sequence: number } | null }
      if (asked.cursor?.before_sequence === 1350) {
        return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [middleSlice], next_cursor: { before_sequence: 800 } }] } }
      }
      return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [jumpedTail], next_cursor: { before_sequence: 1350 } }] } }
    }
    return {}
  }

  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  t.after(() => room.close())
  await settle()
  assert.deepEqual(room.state.get().transcripts.a1!.cursor, { before_sequence: 350 })

  // Live turn grew from 500 to 1500 so the refreshed tail starts at 1350: must rebase to cursor 1350 instead of keeping stale 350..500 + cursor 350.
  link.emit({ event: "terminal_output", session_id: "r1", agent_id: "a1", records: [] } as never)
  await settle()
  const afterJump = room.state.get().transcripts.a1!
  assert.deepEqual(afterJump.cursor, { before_sequence: 1350 }, "cursor must advance to the jumped tail cutoff so middle steps remain reachable")
  assert.deepEqual((afterJump.turns[0]!.entries ?? []).map(entry => (entry as { entry_index: number }).entry_index), [1400], "stale pre-gap steps must not be stitched across a missing middle")

  await room.pageOlder("a1")
  await settle()
  const afterPage = room.state.get().transcripts.a1!
  assert.deepEqual(afterPage.cursor, { before_sequence: 800 })
  assert.deepEqual((afterPage.turns[0]!.entries ?? []).map(entry => (entry as { entry_index: number }).entry_index), [900, 1400])
})

test("row3127: next message after a very long turn keeps earlier turns on screen (including grouped sequence_end boundary)", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1124 }

  const early = {
    turn_id: "turn-early",
    started_at_ms: 50,
    lifecycle: "completed",
    user_prompt: makeEntry(1, "user_prompt", "early prompt"),
    entries: [makeEntry(5, "provider_output", "early answer")],
    blobs: [],
  }
  const longInitial = {
    turn_id: "turn-long",
    started_at_ms: 100,
    lifecycle: "completed",
    user_prompt: makeEntry(10, "user_prompt", "long prompt"),
    entries: [
      makeEntry(20, "provider_output", "early step"),
      // Grouped entry spanning 880..=900 so max sequence is sequence_end (900), not entry_index (880).
      { entry_index: 880, sequence_end: 900, entry: { kind: "provider_output", text: "grouped tail" } },
    ],
    blobs: [makeBlob(100, 200), makeBlob(500, 600)],
  }
  const longTailRefresh = {
    turn_id: "turn-long",
    started_at_ms: 100,
    lifecycle: "completed",
    user_prompt: makeEntry(10, "user_prompt", "long prompt"),
    entries: [makeEntry(901, "provider_output", "final line")],
    blobs: [],
  }
  const nextTurn = {
    turn_id: "turn-next",
    started_at_ms: 950,
    lifecycle: "open",
    user_prompt: makeEntry(1000, "user_prompt", "next message"),
    entries: [makeEntry(1001, "provider_output", "working")],
    blobs: [],
  }

  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState(),
          history: { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [early, longInitial], next_cursor: null }] } },
        },
      }
    }
    if ("GetSessionHistoryOutline" in request) {
      return {
        SessionHistoryOutline: {
          agents: [{ agent_id: "a1", turns: [longTailRefresh, nextTurn], next_cursor: { before_sequence: 901 } }],
        },
      }
    }
    return {}
  }

  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  t.after(() => room.close())
  await settle()
  assert.deepEqual(room.state.get().transcripts.a1!.turns.map(turn => turn.turn_id), ["turn-early", "turn-long"])

  link.emit({ event: "terminal_output", session_id: "r1", agent_id: "a1", records: [] } as never)
  await settle()
  const afterNext = room.state.get().transcripts.a1!
  assert.deepEqual(afterNext.turns.map(turn => turn.turn_id), ["turn-early", "turn-long", "turn-next"], "earlier turns must stay on screen after next message")
  assert.equal(afterNext.cursor, null, "cursor must stay at null rather than resetting to the joining tail cutoff")
  const mergedLong = afterNext.turns[1]!
  assert.deepEqual((mergedLong.entries ?? []).map(entry => (entry as { entry_index: number }).entry_index), [20, 880, 901])
  assert.deepEqual((mergedLong.blobs ?? []).map(blob => blob.blob_id), ["history:100-200", "history:500-600"])
  await room.close()
})

test("row3127: multi-agent live refresh with medium-long joining tails keeps earlier turns for every agent", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1124 }
  const agents = [
    { id: "a1", alias: "One" },
    { id: "a2", alias: "Two" },
    { id: "a3", alias: "Three" },
  ]
  const initialAgents = agents.map((agent, idx) => {
    const base = (idx + 1) * 1000
    return {
      agent_id: agent.id,
      turns: [
        {
          turn_id: `${agent.id}-early`,
          started_at_ms: 50,
          lifecycle: "completed",
          user_prompt: makeEntry(base + 1, "user_prompt", "early"),
          entries: [makeEntry(base + 2, "provider_output", "early out")],
          blobs: [],
        },
        {
          turn_id: `${agent.id}-medium`,
          started_at_ms: 100,
          lifecycle: "completed",
          user_prompt: makeEntry(base + 10, "user_prompt", "medium"),
          entries: [makeEntry(base + 20, "provider_output", "step 1")],
          blobs: [makeBlob(base + 30, base + 40), makeBlob(base + 50, base + 60)],
        },
      ],
      next_cursor: null,
    }
  })
  const refreshedAgents = agents.map((agent, idx) => {
    const base = (idx + 1) * 1000
    return {
      agent_id: agent.id,
      turns: [
        {
          turn_id: `${agent.id}-medium`,
          started_at_ms: 100,
          lifecycle: "completed",
          user_prompt: makeEntry(base + 10, "user_prompt", "medium"),
          entries: [],
          blobs: [makeBlob(base + 50, base + 60)],
        },
        {
          turn_id: `${agent.id}-next`,
          started_at_ms: 200,
          lifecycle: "open",
          user_prompt: makeEntry(base + 100, "user_prompt", "next"),
          entries: [makeEntry(base + 101, "provider_output", "next out")],
          blobs: [],
        },
      ],
      next_cursor: { before_sequence: base + 50 },
    }
  })

  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState(agents),
          history: { SessionHistoryOutline: { agents: initialAgents } },
        },
      }
    }
    if ("GetSessionHistoryOutline" in request) {
      return { SessionHistoryOutline: { agents: refreshedAgents } }
    }
    return {}
  }

  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  t.after(() => room.close())
  await settle()
  link.emit({ event: "terminal_output", session_id: "r1", records: [] } as never)
  await settle()
  for (const agent of agents) {
    const transcript = room.state.get().transcripts[agent.id]!
    assert.deepEqual(
      transcript.turns.map(turn => turn.turn_id),
      [`${agent.id}-early`, `${agent.id}-medium`, `${agent.id}-next`],
      `agent ${agent.id} must keep earlier turns across multi-agent live refresh`,
    )
    assert.equal(transcript.cursor, null)
    assert.deepEqual((transcript.turns[1]!.blobs ?? []).map(blob => blob.blob_id), [
      `history:${(agents.indexOf(agent) + 1) * 1000 + 30}-${(agents.indexOf(agent) + 1) * 1000 + 40}`,
      `history:${(agents.indexOf(agent) + 1) * 1000 + 50}-${(agents.indexOf(agent) + 1) * 1000 + 60}`,
    ])
  }
  await room.close()
})

test("row3127: multi-part outline follows remaining_agent_ids only, keeps looked-at pane first without jumping", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1146 }
  const agents = [
    { id: "a1", alias: "One" },
    { id: "a2", alias: "LookedAt" },
    { id: "a3", alias: "Three" },
    { id: "a4", alias: "Four" },
  ]
  const agentTurn = (id: string, seq: number) => ({
    agent_id: id,
    turns: [{
      turn_id: `t-${id}`,
      started_at_ms: seq * 10,
      lifecycle: "completed",
      user_prompt: makeEntry(seq, "user_prompt", `prompt ${id}`),
      summary: makeEntry(seq + 1, "provider_output", `answer ${id}`),
      entries: [],
      blobs: [],
    }],
    next_cursor: null,
  })
  const askedParts: string[][] = []
  let releasePart2 = () => {}
  const holdPart2 = new Promise<void>(resolve => { releasePart2 = resolve })

  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState(agents),
          history: {
            SessionHistoryOutline: {
              agents: [agentTurn("a2", 20)],
              remaining_agent_ids: ["a1", "a3", "a4"],
            },
          },
        },
      }
    }
    if ("GetSessionHistoryOutline" in request) {
      const ids = (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids
      askedParts.push([...ids])
      if (ids.length === 3) {
        return holdPart2.then(() => ({
          SessionHistoryOutline: {
            agents: [agentTurn("a1", 10)],
            remaining_agent_ids: ["a3", "a4"],
          },
        }))
      }
      if (ids.length === 2) {
        return {
          SessionHistoryOutline: {
            agents: [agentTurn("a3", 30)],
            remaining_agent_ids: ["a4"],
          },
        }
      }
      return {
        SessionHistoryOutline: {
          agents: [agentTurn("a4", 40)],
        },
      }
    }
    return {}
  }

  const room = startRoomSession({
    kernelId: link.kernelId,
    roomId: "r1",
    preferredAgentId: "a2",
    openKernelLink: () => link,
    acknowledge: async () => ({ acknowledged: true }),
    now: () => 0,
  })
  t.after(() => room.close())
  await settle()
  assert.equal(room.state.get().phase, "ready", "Room is ready as soon as looked-at pane arrives")
  const initialLookedAtRef = room.state.get().transcripts.a2
  assert.ok(initialLookedAtRef, "looked-at pane a2 is loaded in Part 1")
  assert.deepEqual(initialLookedAtRef.turns.map(turn => turn.turn_id), ["t-a2"])

  releasePart2()
  await new Promise(resolve => setTimeout(resolve, 20))
  await settle()

  assert.deepEqual(askedParts, [["a1", "a3", "a4"], ["a3", "a4"], ["a4"]], "each part asks only for previous remaining_agent_ids")
  assert.equal(room.state.get().transcripts.a2, initialLookedAtRef, "already-shown looked-at pane must keep object identity without jumping")
  for (const agent of agents) {
    assert.deepEqual(room.state.get().transcripts[agent.id]?.turns.map(turn => turn.turn_id), [`t-${agent.id}`])
  }
})

test("row3127: part 2 of 3 failing keeps part 1 shown, marks failed panes with error, and Try again recovers", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1146 }
  const agents = [
    { id: "a1", alias: "One" },
    { id: "a2", alias: "Two" },
    { id: "a3", alias: "Three" },
  ]
  const agentTurn = (id: string, seq: number) => ({
    agent_id: id,
    turns: [{
      turn_id: `t-${id}`,
      started_at_ms: seq * 10,
      lifecycle: "completed",
      user_prompt: makeEntry(seq, "user_prompt", `prompt ${id}`),
      summary: makeEntry(seq + 1, "provider_output", `answer ${id}`),
      entries: [],
      blobs: [],
    }],
    next_cursor: null,
  })
  const scheduled: (() => void)[] = []
  let failPart2 = true

  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState(agents),
          history: {
            SessionHistoryOutline: {
              agents: [agentTurn("a1", 10)],
              remaining_agent_ids: ["a2", "a3"],
            },
          },
        },
      }
    }
    if ("GetSessionHistoryOutline" in request) {
      const ids = (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids
      if (failPart2) throw new Error("storage temporarily busy")
      return { SessionHistoryOutline: { agents: ids.map((id, i) => agentTurn(id, 20 + i * 10)) } }
    }
    return {}
  }

  const room = startRoomSession({
    kernelId: link.kernelId,
    roomId: "r1",
    preferredAgentId: "a1",
    openKernelLink: () => link,
    acknowledge: async () => ({ acknowledged: true }),
    now: () => 0,
    schedule: run => {
      scheduled.push(run)
      return () => {}
    },
  })
  t.after(() => room.close())
  await settle()

  assert.equal(room.state.get().phase, "ready", "Room stays ready so Part 1 panes remain shown")
  assert.deepEqual(room.state.get().transcripts.a1?.turns.map(turn => turn.turn_id), ["t-a1"])
  assert.equal(room.state.get().transcripts.a1?.error, null)
  assert.ok(room.state.get().transcripts.a2?.error, "failed pane a2 shows an explicit error instead of staying silently empty")
  assert.ok(room.state.get().transcripts.a3?.error, "failed pane a3 shows an explicit error instead of staying silently empty")
  assert.equal(scheduled.length, 0, "partial failure must not arm a background retry loop")

  // Try again for a2 recovers a2 cleanly while keeping a1 untouched.
  failPart2 = false
  await (room.refreshHistory as (agentIds?: readonly string[]) => Promise<void>)(["a2"])
  await settle()
  assert.equal(room.state.get().transcripts.a2?.error, null)
  assert.deepEqual(room.state.get().transcripts.a2?.turns.map(turn => turn.turn_id), ["t-a2"])
})

test("row3127: no-progress remaining_agent_ids terminates immediately and marks stuck panes with error", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1146 }
  const agents = [
    { id: "a1", alias: "One" },
    { id: "a2", alias: "Stuck" },
  ]
  const agentTurn = (id: string, seq: number) => ({
    agent_id: id,
    turns: [{
      turn_id: `t-${id}`,
      started_at_ms: seq * 10,
      lifecycle: "completed",
      user_prompt: makeEntry(seq, "user_prompt", `prompt ${id}`),
      summary: makeEntry(seq + 1, "provider_output", `answer ${id}`),
      entries: [],
      blobs: [],
    }],
    next_cursor: null,
  })
  let outlineCalls = 0
  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState(agents),
          history: {
            SessionHistoryOutline: {
              agents: [agentTurn("a1", 10)],
              remaining_agent_ids: ["a2"],
            },
          },
        },
      }
    }
    if ("GetSessionHistoryOutline" in request) {
      outlineCalls += 1
      // Same agent comes back in remaining_agent_ids with no progress.
      return {
        SessionHistoryOutline: {
          agents: [],
          remaining_agent_ids: ["a2"],
        },
      }
    }
    return {}
  }

  const room = startRoomSession({
    kernelId: link.kernelId,
    roomId: "r1",
    preferredAgentId: "a1",
    openKernelLink: () => link,
    acknowledge: async () => ({ acknowledged: true }),
    now: () => 0,
  })
  t.after(() => room.close())
  await settle()

  assert.equal(outlineCalls, 1, "no-progress reply must stop the loop immediately")
  assert.equal(room.state.get().phase, "ready")
  assert.deepEqual(room.state.get().transcripts.a1?.turns.map(turn => turn.turn_id), ["t-a1"])
  assert.ok(room.state.get().transcripts.a2?.error, "stuck pane must show an error so the user can Try again")
})

test("row3127: agent ending and new agent added between part 1 and part 2 settle cleanly", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1146 }
  const agentTurn = (id: string, seq: number) => ({
    agent_id: id,
    turns: [{
      turn_id: `t-${id}`,
      started_at_ms: seq * 10,
      lifecycle: "completed",
      user_prompt: makeEntry(seq, "user_prompt", `prompt ${id}`),
      summary: makeEntry(seq + 1, "provider_output", `answer ${id}`),
      entries: [],
      blobs: [],
    }],
    next_cursor: null,
  })
  const asked: string[][] = []
  let releasePart2 = () => {}
  const holdPart2 = new Promise<void>(resolve => { releasePart2 = resolve })

  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: {
            SessionState: {
              session: {
                id: "r1",
                active_interactions: [],
                agents: [
                  { id: "a1", alias: "One", provider: "codex", model: "gpt-0-demo" },
                  { id: "a2", alias: "Ending", provider: "codex", model: "gpt-0-demo" },
                  { id: "a3", alias: "Three", provider: "codex", model: "gpt-0-demo" },
                ],
              },
              agent_activity: {},
              agent_activity_revision: 1,
            },
          },
          history: {
            SessionHistoryOutline: {
              agents: [agentTurn("a1", 10)],
              remaining_agent_ids: ["a2", "a3"],
            },
          },
        },
      }
    }
    if ("GetSessionHistoryOutline" in request) {
      const ids = (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids
      asked.push([...ids])
      if (asked.length === 1) {
        return holdPart2.then(() => ({
          SessionHistoryOutline: {
            agents: [agentTurn("a2", 20)],
            remaining_agent_ids: ["a3"],
          },
        }))
      }
      return { SessionHistoryOutline: { agents: ids.map((id, i) => agentTurn(id, 30 + i * 10)) } }
    }
    return {}
  }

  const room = startRoomSession({
    kernelId: link.kernelId,
    roomId: "r1",
    preferredAgentId: "a1",
    openKernelLink: () => link,
    acknowledge: async () => ({ acknowledged: true }),
    now: () => 0,
  })
  t.after(() => room.close())
  await settle()

  // While Part 2 is in flight, a2 leaves the Room and a4 is added.
  link.emit({
    event: "session_snapshot",
    session_id: "r1",
    session: {
      id: "r1",
      active_interactions: [],
      agents: [
        { id: "a1", alias: "One", provider: "codex", model: "gpt-0-demo" },
        { id: "a3", alias: "Three", provider: "codex", model: "gpt-0-demo" },
        { id: "a4", alias: "Added", provider: "codex", model: "gpt-0-demo" },
      ],
    },
    agent_activity: {},
    agent_activity_revision: 2,
  } as never, { attachmentId: "att-1" })
  releasePart2()
  await new Promise(resolve => setTimeout(resolve, 25))
  await settle()

  assert.equal(room.state.get().phase, "ready")
  assert.equal(room.state.get().transcripts.a2, undefined, "ended agent a2 is dropped cleanly")
  assert.deepEqual(room.state.get().transcripts.a1?.turns.map(turn => turn.turn_id), ["t-a1"])
  assert.deepEqual(room.state.get().transcripts.a3?.turns.map(turn => turn.turn_id), ["t-a3"])
  assert.deepEqual(room.state.get().transcripts.a4?.turns.map(turn => turn.turn_id), ["t-a4"], "newly added agent a4 loads cleanly")
})

test("row3127: live message arriving between part 1 and part 2 is neither lost nor doubled", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1146 }
  const agents = [
    { id: "a1", alias: "One" },
    { id: "a2", alias: "Two" },
    { id: "a3", alias: "Three" },
  ]
  const turnsByAgent: Record<string, Record<string, unknown>[]> = {
    a1: [{
      turn_id: "t-a1-1",
      started_at_ms: 10,
      lifecycle: "completed",
      user_prompt: makeEntry(10, "user_prompt", "p1"),
      summary: makeEntry(11, "provider_output", "ans1"),
      entries: [],
      blobs: [],
    }],
    a2: [{
      turn_id: "t-a2-1",
      started_at_ms: 20,
      lifecycle: "completed",
      user_prompt: makeEntry(20, "user_prompt", "p2"),
      summary: makeEntry(21, "provider_output", "ans2"),
      entries: [],
      blobs: [],
    }],
    a3: [{
      turn_id: "t-a3-1",
      started_at_ms: 30,
      lifecycle: "completed",
      user_prompt: makeEntry(30, "user_prompt", "p3"),
      summary: makeEntry(31, "provider_output", "ans3"),
      entries: [],
      blobs: [],
    }],
  }
  let releasePart2 = () => {}
  const holdPart2 = new Promise<void>(resolve => { releasePart2 = resolve })
  let outlineCount = 0

  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState(agents),
          history: {
            SessionHistoryOutline: {
              agents: [{ agent_id: "a1", turns: [...turnsByAgent.a1!], next_cursor: null }],
              remaining_agent_ids: ["a2", "a3"],
            },
          },
        },
      }
    }
    if ("GetSessionHistoryOutline" in request) {
      outlineCount += 1
      const ids = (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids
      if (outlineCount === 1) {
        return holdPart2.then(() => ({
          SessionHistoryOutline: {
            agents: [{ agent_id: "a2", turns: [...turnsByAgent.a2!], next_cursor: null }],
            remaining_agent_ids: ["a3"],
          },
        }))
      }
      return {
        SessionHistoryOutline: {
          agents: ids.map(id => ({ agent_id: id, turns: [...(turnsByAgent[id] ?? [])], next_cursor: null })),
        },
      }
    }
    return {}
  }

  const room = startRoomSession({
    kernelId: link.kernelId,
    roomId: "r1",
    preferredAgentId: "a1",
    openKernelLink: () => link,
    acknowledge: async () => ({ acknowledged: true }),
    now: () => 0,
  })
  t.after(() => room.close())
  await settle()

  // Live messages arrive on both already-loaded a1 and not-yet-loaded a3 while Part 2 is in flight.
  turnsByAgent.a1!.push({
    turn_id: "t-a1-live",
    started_at_ms: 100,
    lifecycle: "completed",
    user_prompt: makeEntry(100, "user_prompt", "live p1"),
    summary: makeEntry(101, "provider_output", "live ans1"),
    entries: [],
    blobs: [],
  })
  turnsByAgent.a3!.push({
    turn_id: "t-a3-live",
    started_at_ms: 110,
    lifecycle: "completed",
    user_prompt: makeEntry(110, "user_prompt", "live p3"),
    summary: makeEntry(111, "provider_output", "live ans3"),
    entries: [],
    blobs: [],
  })
  link.emit({ event: "assistant_message_completed", session_id: "r1", agent_id: "a1" } as never)
  link.emit({ event: "assistant_message_completed", session_id: "r1", agent_id: "a3" } as never)
  releasePart2()
  await new Promise(resolve => setTimeout(resolve, 25))
  await settle()

  assert.deepEqual(room.state.get().transcripts.a1?.turns.map(turn => turn.turn_id), ["t-a1-1", "t-a1-live"])
  assert.deepEqual(room.state.get().transcripts.a2?.turns.map(turn => turn.turn_id), ["t-a2-1"])
  assert.deepEqual(room.state.get().transcripts.a3?.turns.map(turn => turn.turn_id), ["t-a3-1", "t-a3-live"])
})

test("row3127: fresh non-older reply delivering a whole turn clears stale intra-turn split cursor", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1146 }
  const splitTail = {
    turn_id: "turn-giant",
    started_at_ms: 100,
    lifecycle: "completed",
    user_prompt: makeEntry(10, "user_prompt", "prompt"),
    summary: makeEntry(100, "provider_output", "final"),
    entries: [makeEntry(80, "provider_output", "tail")],
    blobs: [makeBlob(70, 70)],
  }
  const wholeTurn = {
    turn_id: "turn-giant",
    started_at_ms: 100,
    lifecycle: "completed",
    user_prompt: makeEntry(10, "user_prompt", "prompt"),
    summary: makeEntry(100, "provider_output", "final"),
    entries: [makeEntry(20, "provider_output", "early"), makeEntry(80, "provider_output", "tail")],
    blobs: [makeBlob(30, 30), makeBlob(70, 70)],
  }
  let refreshPhase = 0
  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState(),
          history: { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [splitTail], next_cursor: { before_sequence: 70 } }] } },
        },
      }
    }
    if ("GetSessionHistoryOutline" in request) {
      refreshPhase += 1
      if (refreshPhase === 1) {
        // Whole turn with an earlier turn before sequence 10 -> cursor advances from 70 to 10.
        return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [wholeTurn], next_cursor: { before_sequence: 10 } }] } }
      }
      // Whole turn with no older turns -> cursor clears to null.
      return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [wholeTurn], next_cursor: null }] } }
    }
    return {}
  }

  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), now: () => 0 })
  t.after(() => room.close())
  await settle()
  assert.deepEqual(room.state.get().transcripts.a1!.cursor, { before_sequence: 70 })

  link.emit({ event: "terminal_output", session_id: "r1", agent_id: "a1", records: [] } as never)
  await settle()
  assert.deepEqual(room.state.get().transcripts.a1!.cursor, { before_sequence: 10 }, "cursor must advance past stale intra-turn split")

  link.emit({ event: "terminal_output", session_id: "r1", agent_id: "a1", records: [] } as never)
  await settle()
  assert.equal(room.state.get().transcripts.a1!.cursor, null, "whole-turn non-older reply with next_cursor=null must clear stale split cursor")
})

test("row3127: small <=6-agent Room fetches idle omitted agent listed in remaining_agent_ids even with empty agent_activity", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1146 }
  const fetched: string[][] = []
  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState([{ id: "a1", alias: "One" }, { id: "a2", alias: "QuietIdle" }], {}),
          history: {
            SessionHistoryOutline: {
              agents: [{
                agent_id: "a1",
                turns: [{ turn_id: "t1", started_at_ms: 10, lifecycle: "completed", user_prompt: makeEntry(10, "user_prompt", "p1"), summary: makeEntry(11, "provider_output", "a1"), entries: [], blobs: [] }],
                next_cursor: null,
              }],
              remaining_agent_ids: ["a2"],
            },
          },
        },
      }
    }
    if ("GetSessionHistoryOutline" in request) {
      const ids = (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids
      fetched.push([...ids])
      return {
        SessionHistoryOutline: {
          agents: [{
            agent_id: "a2",
            turns: [{ turn_id: "t2", started_at_ms: 20, lifecycle: "completed", user_prompt: makeEntry(20, "user_prompt", "p2"), summary: makeEntry(21, "provider_output", "a2"), entries: [], blobs: [] }],
            next_cursor: null,
          }],
        },
      }
    }
    return {}
  }

  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), now: () => 0 })
  t.after(() => room.close())
  await settle()
  await new Promise(resolve => setTimeout(resolve, 25))
  await settle()
  assert.deepEqual(fetched, [["a2"]])
  assert.deepEqual(room.state.get().transcripts.a2?.turns.map(turn => turn.turn_id), ["t2"])
})

test("row3127: attachView sends AttachSessionView in parallel while history-outline-fit is loading", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1146 }
  let releaseFit!: () => void
  const fitGate = new Promise<void>(resolve => { releaseFit = resolve })
  let attachSentBeforeFit = false
  link.answer = request => {
    if ("AttachSessionView" in request) {
      attachSentBeforeFit = true
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState(),
          history: {
            SessionHistoryOutline: {
              agents: [{
                agent_id: "a1",
                turns: [{ turn_id: "t1", started_at_ms: 10, lifecycle: "completed", user_prompt: makeEntry(10, "user_prompt", "p1"), summary: makeEntry(11, "provider_output", "a1"), entries: [], blobs: [] }],
                next_cursor: null,
              }],
            },
          },
        },
      }
    }
    return {}
  }

  const loader = createOutlineFitLoader({
    importChunk: async () => {
      await fitGate
      return import("./history-outline-fit.js")
    },
  })
  const room = startRoomSession({
    kernelId: link.kernelId,
    roomId: "r1",
    openKernelLink: () => link,
    acknowledge: async () => ({ acknowledged: true }),
    now: () => 0,
    outlineFitLoader: loader,
  })
  t.after(() => room.close())
  await settle()

  assert.equal(attachSentBeforeFit, true, "AttachSessionView must be sent in parallel without waiting for history-outline-fit.js")
  releaseFit()
  await settle()
  assert.equal(room.state.get().phase, "ready")
  assert.deepEqual(room.state.get().transcripts.a1?.turns.map(turn => turn.turn_id), ["t1"])
})

test("row3127: failed history-outline-fit download retries with cache-busting load_retry URL so Chrome opens the Room", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1146 }
  const scheduled: (() => void)[] = []
  let attachCount = 0
  link.answer = request => {
    if ("AttachSessionView" in request) {
      attachCount += 1
      return {
        SessionViewAttached: {
          attachment: { id: `att-${attachCount}`, session_id: "r1" },
          state: sessionState(),
          history: {
            SessionHistoryOutline: {
              agents: [{
                agent_id: "a1",
                turns: [{ turn_id: "t1", started_at_ms: 10, lifecycle: "completed", user_prompt: makeEntry(10, "user_prompt", "p1"), summary: makeEntry(11, "provider_output", "a1"), entries: [], blobs: [] }],
                next_cursor: null,
              }],
            },
          },
        },
      }
    }
    return {}
  }

  let initialCalls = 0
  const retriedUrls: string[] = []
  const loader = createOutlineFitLoader({
    origin: "https://app.example",
    importChunk: async () => {
      initialCalls += 1
      throw new TypeError("Failed to fetch dynamically imported module: https://app.example/assets/part.OUTLINE.js")
    },
    importUrl: async url => {
      retriedUrls.push(url)
      if (retriedUrls.length === 1) {
        throw new TypeError(`Failed to fetch dynamically imported module: ${url}`)
      }
      return import("./history-outline-fit.js")
    },
  })

  const room = startRoomSession({
    kernelId: link.kernelId,
    roomId: "r1",
    openKernelLink: () => link,
    acknowledge: async () => ({ acknowledged: true }),
    schedule: run => { scheduled.push(run); return () => {} },
    now: () => 0,
    outlineFitLoader: loader,
  })
  t.after(() => room.close())
  await settle()

  assert.equal(initialCalls, 1)
  assert.equal(room.state.get().phase, "failed")
  assert.ok(scheduled.length > 0, "automatic retry timer must be scheduled after transient chunk failure")

  // Retry 1: must bypass Chrome's poisoned module map with ?load_retry=1 (not re-calling bare importChunk).
  scheduled.shift()!()
  await settle()
  assert.equal(initialCalls, 1)
  assert.deepEqual(retriedUrls, ["https://app.example/assets/part.OUTLINE.js?load_retry=1"])
  assert.equal(room.state.get().phase, "failed")

  // Retry 2: must increment to ?load_retry=2 and open the Room cleanly.
  scheduled.shift()!()
  await settle()
  assert.equal(initialCalls, 1)
  assert.deepEqual(retriedUrls, [
    "https://app.example/assets/part.OUTLINE.js?load_retry=1",
    "https://app.example/assets/part.OUTLINE.js?load_retry=2",
  ])
  assert.equal(room.state.get().phase, "ready", "Room must open once cache-busted history-outline-fit.js succeeds")
  assert.deepEqual(room.state.get().transcripts.a1?.turns.map(turn => turn.turn_id), ["t1"])
})
