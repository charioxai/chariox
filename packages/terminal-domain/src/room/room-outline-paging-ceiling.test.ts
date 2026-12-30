// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"

import { FakeLink, kernelId } from "../navigator/test-support.js"
import { historyBlobReader } from "./history-blob-reader.js"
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

test("row3127: older kernel returning reply_too_large on AttachSessionView retries once with 1 turn and opens", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1124 }
  const seenCounts: number[] = []

  link.answer = request => {
    if ("AttachSessionView" in request) {
      const count = (request.AttachSessionView as { latest_prompt_count: number }).latest_prompt_count
      seenCounts.push(count)
      if (count > 1) throw replyTooLarge()
      return {
        SessionViewAttached: {
          attachment: { id: "att-older", session_id: "r1" },
          state: sessionState(),
          history: {
            SessionHistoryOutline: {
              agents: [{
                agent_id: "a1",
                turns: [{
                  turn_id: "t-latest",
                  started_at_ms: 10,
                  lifecycle: "completed",
                  user_prompt: makeEntry(10, "user_prompt", "latest"),
                  summary: makeEntry(11, "provider_output", "ok"),
                  entries: [],
                  blobs: [],
                }],
                next_cursor: { before_sequence: 10 },
              }],
            },
          },
        },
      }
    }
    return {}
  }

  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  t.after(() => room.close())
  await settle()
  assert.deepEqual(seenCounts, [4, 1])
  assert.equal(room.state.get().phase, "ready")
  assert.deepEqual(room.state.get().transcripts.a1!.turns.map(turn => turn.turn_id), ["t-latest"])
  await room.close()
})

test("row3127: older kernel returning reply_too_large even at 1 turn stops after one smaller request and never loops", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1124 }
  const seenCounts: number[] = []
  const scheduled: (() => void)[] = []

  link.answer = request => {
    if ("AttachSessionView" in request) {
      seenCounts.push((request.AttachSessionView as { latest_prompt_count: number }).latest_prompt_count)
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
  assert.deepEqual(seenCounts, [4, 1], "must send exactly one smaller request, never more")
  assert.equal(room.state.get().phase, "failed")
  assert.equal(scheduled.length, 0, "reply_too_large must never arm a background retry loop")
  await room.close()
})

test("row3127: pageOlder and refresh against an older kernel retry once at 1 turn without prefetch and never loop", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1124 }
  const outlineRequests: Array<{ count: number; prefetch: boolean; cursor: number | null }> = []
  let failAllRefreshes = false
  const scheduled: (() => void)[] = []

  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState(),
          history: {
            SessionHistoryOutline: {
              agents: [{
                agent_id: "a1",
                turns: [{
                  turn_id: "t2",
                  started_at_ms: 20,
                  lifecycle: "completed",
                  user_prompt: makeEntry(20, "user_prompt", "p2"),
                  summary: makeEntry(21, "provider_output", "a2"),
                  entries: [],
                  blobs: [],
                }],
                next_cursor: { before_sequence: 20 },
              }],
            },
          },
        },
      }
    }
    if ("GetSessionHistoryOutline" in request) {
      const asked = request.GetSessionHistoryOutline as {
        latest_prompt_count: number
        include_prefetched_content?: boolean
        cursor?: { before_sequence: number } | null
      }
      outlineRequests.push({
        count: asked.latest_prompt_count,
        prefetch: Boolean(asked.include_prefetched_content),
        cursor: asked.cursor?.before_sequence ?? null,
      })
      if (failAllRefreshes || asked.latest_prompt_count > 1) throw replyTooLarge()
      return {
        SessionHistoryOutline: {
          agents: [{
            agent_id: "a1",
            turns: [{
              turn_id: "t1",
              started_at_ms: 10,
              lifecycle: "completed",
              user_prompt: makeEntry(10, "user_prompt", "p1"),
              summary: makeEntry(11, "provider_output", "a1"),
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

  await room.pageOlder("a1")
  await settle()
  assert.deepEqual(outlineRequests, [
    { count: 4, prefetch: true, cursor: 20 },
    { count: 1, prefetch: false, cursor: 20 },
  ])
  assert.deepEqual(room.state.get().transcripts.a1!.turns.map(turn => turn.turn_id), ["t1", "t2"])

  // Now simulate a refresh hitting reply_too_large even at 1 turn: must stop after 1 smaller request without looping.
  outlineRequests.length = 0
  scheduled.length = 0
  failAllRefreshes = true
  link.emit({ event: "terminal_output", session_id: "r1", agent_id: "a1", records: [] } as never)
  await settle()
  assert.deepEqual(outlineRequests, [
    { count: 2, prefetch: false, cursor: null },
    { count: 1, prefetch: false, cursor: null },
  ])
  assert.equal(scheduled.length, 0, "reply_too_large on refresh must never arm a background retry loop")
  await room.close()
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
