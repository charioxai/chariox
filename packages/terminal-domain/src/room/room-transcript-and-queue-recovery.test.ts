// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelEventRecord, KernelId, KernelLink, KernelRequest } from "../platform/kernel-link.js"
import { entry, FakeDirectory, FakeLink, kernelId, manualTimers, settle } from "../navigator/test-support.js"
import { startNavigator } from "../navigator/navigator.js"
import { startRoomSession } from "./room-session.js"
import { readRoomSnapshot } from "./room-state.js"
import { startPromptService } from "../prompt/prompt-service.js"
import { nextRoomStateReadOrder } from "./room-state-read-order.js"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"

const turn = (id: string, sequence: number, text: string) => ({
  turn_id: id,
  started_at_ms: sequence,
  lifecycle: "completed",
  user_prompt: { entry_index: sequence, entry: { kind: "user_prompt", text: `prompt ${id}` } },
  summary: { entry_index: sequence + 1, entry: { kind: "provider_output", text } },
})

const sessionState = (opts?: { queued?: { id: string; prompt: string }[]; activity?: Record<string, unknown>; revision?: number }) => recordedSessionStateReply({
  session: {
    id: "r1",
    agents: [{ id: "a1", alias: "Agent", provider: "codex", model: "gpt-6-luna" }],
    prompt_states: { a1: { queued_prompts: opts?.queued ?? [] } },
    agent_work: [],
    agent_prompt_schedules: [],
  },
  agent_activity: opts?.activity ?? { a1: { status: "idle", prompt_status: "none", active_prompt_count: 0, queued_prompt_count: (opts?.queued ?? []).length, unread_idle_output: false } },
  ...(opts?.revision !== undefined ? { agent_activity_revision: opts.revision } : {}),
})

test("row 1477 blocker #2: unfetched member agent stays undefined until its history arrives and is fetched even in <=6-agent rooms", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1041 }
  let releaseFollowUp!: () => void
  const followUpHeld = new Promise<void>(resolve => { releaseFollowUp = resolve })
  const outlineRequests: string[][] = []
  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState({ activity: { a1: { status: "working", working: true, prompt_status: "running", active_prompt_count: 1, queued_prompt_count: 0, unread_idle_output: false } } }),
          // Kernel initial view omits a1 even though room has only 1 working agent
          history: { SessionHistoryOutline: { agents: [], remaining_agent_ids: ["a1"] } },
        },
      }
    }
    if ("GetSessionHistoryOutline" in request) {
      const ids = (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids
      outlineRequests.push(ids)
      return followUpHeld.then(() => ({
        SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [turn("t1", 10, "real output")], next_cursor: null }] },
      }))
    }
    if ("GetSessionState" in request) return sessionState()
    if ("ListKernelAccessGrants" in request) return link.accessReply
    return {}
  }

  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), now: () => 0 })
  await settle()

  assert.equal(room.state.get().transcripts.a1, undefined, "unfetched member agent must not fabricate an empty { turns: [] } transcript before history arrives")
  assert.ok(outlineRequests.some(ids => ids.includes("a1")), `missing member agent must be fetched immediately even when room has <= 6 agents: ${JSON.stringify(outlineRequests)}`)

  releaseFollowUp()
  await settle()
  assert.equal(room.state.get().transcripts.a1?.turns.length, 1, "fetched turn populates transcript")
  await room.close()
})

test("row 1477 blocker #2: full outline failing with prefetched blobs falls back to outline without prefetched content", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1041 }
  const prefetchFlags: boolean[] = []
  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState(),
          history: { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [turn("t0", 1, "initial")], next_cursor: null }] } },
        },
      }
    }
    if ("GetSessionState" in request) return sessionState()
    if ("GetSessionHistoryOutline" in request) {
      const body = request.GetSessionHistoryOutline as { include_prefetched_content?: boolean }
      const prefetched = body.include_prefetched_content === true
      prefetchFlags.push(prefetched)
      if (prefetched) throw new Error("relay frame too large for prefetched blobs")
      return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [turn("t0", 1, "initial"), turn("t1", 20, "hours of output")], next_cursor: null }] } }
    }
    if ("ListKernelAccessGrants" in request) return link.accessReply
    return {}
  }

  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), now: () => 0 })
  await settle()
  await room.refresh()
  await settle()

  assert.deepEqual(prefetchFlags, [true, false], "failed prefetched outline must fall back to non-prefetched outline")
  assert.equal(room.state.get().phase, "ready")
  assert.equal(room.state.get().transcripts.a1?.turns.length, 2, "fallback outline loads the turns")
  await room.close()
})

test("row 1477 blocker #2: refreshState success must not overwrite a failing history read as ready", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1041 }
  let failHistory = false
  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState({ revision: 1 }),
          history: { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [turn("t0", 1, "initial")], next_cursor: null }] } },
        },
      }
    }
    if ("GetSessionState" in request) return sessionState({ revision: 2 })
    if ("GetSessionHistoryOutline" in request) {
      if (failHistory) throw new Error("history read timed out")
      return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [turn("t0", 1, "initial")], next_cursor: null }] } }
    }
    if ("ListKernelAccessGrants" in request) return link.accessReply
    return {}
  }

  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), now: () => 0 })
  await settle()
  failHistory = true
  await room.refreshHistory()
  await settle()
  assert.equal(room.state.get().phase, "failed")

  // Trigger a state-only refresh while history is still failing (e.g., via agent_activity_changed with queued prompts)
  link.emit({
    event: "agent_activity_changed",
    session_id: "r1",
    agent_activity: { a1: { status: "idle", prompt_status: "none", active_prompt_count: 0, queued_prompt_count: 1, queued_prompt_controls: { q1: { can_steer: false, can_cancel: true } } } },
    agent_activity_revision: 2,
  } as unknown as KernelEventRecord, { attachmentId: "att-1" })
  await settle()

  assert.equal(room.state.get().phase, "failed", "state refresh must not mask a still-failing history read as ready")
  await room.close()
})

test("row 1477 blocker #2: reopening a lingering room via navigator.openRoom restores showing(true) and flushes unseen turns", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1041 }
  let currentTurns = [turn("t1", 10, "before close")]
  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState({ revision: 1 }),
          history: { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: currentTurns, next_cursor: null }] } },
        },
      }
    }
    if ("GetSessionState" in request) return sessionState({ revision: 2 })
    if ("GetSessionHistoryOutline" in request) {
      return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: currentTurns, next_cursor: null }] } }
    }
    if ("ListKernelAccessGrants" in request) return link.accessReply
    return {}
  }

  const directory = new FakeDirectory()
  directory.entries = [entry("k1")]
  const timers = manualTimers()
  const nav = startNavigator({
    directory,
    openKernelLink: () => link,
    schedule: timers.schedule,
    retryDelaysMs: [10, 20, 30],
    jitter: delay => delay,
  })
  const room1 = nav.openRoom(link.kernelId, "r1")
  await settle()
  assert.equal(room1.state.get().transcripts.a1?.turns.length, 1)

  // Close into linger window (sets showing(false))
  await room1.close()
  currentTurns = [turn("t1", 10, "before close"), turn("t2", 20, "arrived while lingering")]
  link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "a1" }] } as unknown as KernelEventRecord, { attachmentId: "att-1" })
  await settle()

  // Reopen within linger window
  const room2 = nav.openRoom(link.kernelId, "r1")
  assert.equal(room2, room1, "reopened room reuses lingering session")
  await settle()
  assert.equal(room2.state.get().transcripts.a1?.turns.length, 2, "reopening lingering room must call showing(true) and flush unseen history")
  await nav.close()
})

test("row 1477 blocker #3: queue banner clears immediately when activity reports 0 or omits agent", async () => {
  const snapshot = readRoomSnapshot(sessionState({
    queued: [{ id: "q-stale", prompt: "old queued text" }],
    activity: { a1: { status: "idle", prompt_status: "none", active_prompt_count: 0, queued_prompt_count: 0, queued_prompt_controls: {}, unread_idle_output: false } },
  }), "r1")
  assert.deepEqual(snapshot.agents[0]?.banners.filter(b => b.queuedPromptId), [], "queued_prompt_count === 0 suppresses stale prompt_states.queued_prompts")

  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1041 }
  link.answer = request => {
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: sessionState({
            queued: [{ id: "q1", prompt: "queued prompt" }],
            activity: { a1: { status: "working", prompt_status: "running", active_prompt_count: 1, queued_prompt_count: 1, queued_prompt_controls: { q1: { can_steer: true, can_cancel: true } } } },
            revision: 1,
          }),
          history: { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [], next_cursor: null }] } },
        },
      }
    }
    if ("GetSessionState" in request) return sessionState({ queued: [], activity: {}, revision: 2 })
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [], next_cursor: null }] } }
    if ("ListKernelAccessGrants" in request) return link.accessReply
    return {}
  }

  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), now: () => 0 })
  await settle()
  assert.deepEqual(room.state.get().agents[0]?.banners.map(b => b.queuedPromptId).filter(Boolean), ["q1"])

  // Activity delta arrives omitting a1 (agent became idle with no queued prompts)
  link.emit({
    event: "agent_activity_changed",
    session_id: "r1",
    agent_activity: {},
    agent_activity_revision: 2,
  } as unknown as KernelEventRecord, { attachmentId: "att-1" })
  await settle()
  assert.deepEqual(room.state.get().agents[0]?.banners.map(b => b.queuedPromptId).filter(Boolean), [], "omitting agent from agent_activity clears its queued banner immediately")
  await room.close()
})

test("row 1477 blocker #3: prompt service fences in-flight pre-ack reads and prunes queued row on post-ack state or sendQueued", async () => {
  const roomListeners = new Set<(kernelId: KernelId, roomId: string) => void>()
  let heldState: { state: Record<string, unknown>; attachmentId: string; stateReadOrder: number } | null = {
    state: sessionState({ revision: 1 }),
    attachmentId: "att-1",
    stateReadOrder: nextRoomStateReadOrder(),
  }
  const link: KernelLink = {
    kernelId: "k1" as KernelId,
    status: () => ({ state: "ready", protocol: 1041 }),
    onStatus: () => () => {},
    onEvent: () => () => {},
    watchRoomList: async () => {},
    watchResources: async () => [],
    watchSession: async () => {},
    unwatchSession: async () => {},
    close: async () => {},
    async send<T>(request: KernelRequest) {
      if ("SubmitPrompt" in request) {
        return { PromptSubmitted: { session_id: "r1", outcome: { Queued: { prompt: { id: "q-live" } } } } } as T
      }
      if ("SteerQueuedPrompt" in request) return { QueuedPromptSteered: { session_id: "r1", prompt: { id: "q-live" } } } as T
      return {} as T
    },
  }
  const service = startPromptService(() => link, {
    held: () => heldState,
    onChange: listener => { roomListeners.add(listener); return () => { roomListeners.delete(listener) } },
  })
  const agent = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }

  // Allocate a Room state read BEFORE SubmitPrompt completes (models an in-flight refresh started pre-ack).
  const preAckInFlightOrder = nextRoomStateReadOrder()
  await service.submit({ kind: "agent", source: "explicit", agent }, "queued msg", [])
  assert.equal(service.pending.get().length, 1)
  assert.equal(service.pending.get()[0]?.state, "queued")

  // Delayed pre-submission read finishes after ack with empty queue -> MUST NOT prematurely prune q-live!
  heldState = {
    state: sessionState({ queued: [], revision: 2 }),
    attachmentId: "att-1",
    stateReadOrder: preAckInFlightOrder,
  }
  for (const listener of roomListeners) listener("k1" as KernelId, "r1")
  assert.equal(service.pending.get().length, 1, "in-flight pre-ack SessionState must not prematurely prune queued pending row")

  // Post-acknowledgement SessionState arrives showing zero queued prompts -> must prune immediately without waiting 15s
  heldState = {
    state: sessionState({ queued: [], revision: 3 }),
    attachmentId: "att-1",
    stateReadOrder: nextRoomStateReadOrder(),
  }
  for (const listener of roomListeners) listener("k1" as KernelId, "r1")
  assert.equal(service.pending.get().length, 0, "post-ack SessionState without q-live prunes queued pending row immediately")

  // Now test sendQueued pruning immediately
  await service.submit({ kind: "agent", source: "explicit", agent }, "steer me", [])
  assert.equal(service.pending.get().length, 1)
  await service.sendQueued(agent, "q-live")
  assert.equal(service.pending.get().length, 0, "sendQueued prunes matching pending row immediately")
  await service.close()
})
