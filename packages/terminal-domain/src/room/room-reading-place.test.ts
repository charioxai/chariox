// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2821: a person has scrolled up and reads; the connection drops for a moment while the agent goes on. The turns they read stay.
import assert from "node:assert/strict"
import test from "node:test"

import { roomViewResource } from "../data/resources.js"
import { FakeLink, kernelId } from "../navigator/test-support.js"
import type { KernelEventRecord } from "../platform/kernel-link.js"
import { startRoomSession, type RoomSession } from "./room-session.js"

const sessionState = () => ({ SessionState: { session: { id: "r1", active_interactions: [], agents: [{ id: "a1", alias: "Agent", provider: "codex", model: "gpt-0-demo" }] }, agent_activity: {} } })
const turn = (index: number) => ({
  turn_id: `t${index}`, started_at_ms: index + 1, lifecycle: "completed", user_prompt: { entry_index: 10 * (index + 1), entry: { kind: "user_prompt", text: `prompt ${index}` } },
  summary: { entry_index: 10 * (index + 1) + 1, entry: { kind: "provider_output", text: `answer ${index}` } },
})
const upTo = (count: number, first = 0) => Array.from({ length: count - first }, (_, index) => `t${first + index}`)

/** A kernel whose history grows while the page is away; it pages like the real outline. `failPages` makes the next earlier pages fail. */
function growingKernel(count: number) {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 572 }
  const kernel = { link, count, failPages: [] as Error[], earlierPages: 0, beforePage: async () => {} }
  const page = (take: number, cursor: { before_sequence: number } | null) => {
    const before = cursor?.before_sequence ?? Infinity
    const older = Array.from({ length: kernel.count }, (_, index) => index).filter(index => 10 * (index + 1) < before)
    const chosen = older.slice(-take)
    return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: chosen.map(turn), next_cursor: chosen.length < older.length ? { before_sequence: 10 * (chosen[0]! + 1) } : null }] } }
  }
  link.answer = async request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: sessionState(), history: page((request.AttachSessionView as { latest_prompt_count: number }).latest_prompt_count, null) } }
    if ("GetSessionState" in request) return sessionState()
    if ("GetSessionHistoryOutline" in request) {
      const asked = request.GetSessionHistoryOutline as { latest_prompt_count: number; cursor: { before_sequence: number } | null }
      if (asked.cursor) {
        kernel.earlierPages += 1
        await kernel.beforePage()
        const failure = kernel.failPages.shift()
        if (failure) throw failure
      }
      return page(asked.latest_prompt_count, asked.cursor)
    }
    return {}
  }
  return kernel
}

const settle = async () => { for (let i = 0; i < 400; i++) await Promise.resolve() }
const ids = (room: RoomSession) => room.state.get().transcripts.a1!.turns.map(item => item.turn_id)
/** The pane says that its reader has left the end. */
const readsBack = (room: RoomSession) => room.holdPlace("a1")

/** A Room with ten of twenty turns loaded, as a person who scrolled up has it. Pauses between tries run at once. */
async function openScrolledUp(kernel: ReturnType<typeof growingKernel>) {
  const room = startRoomSession({
    kernelId: kernel.link.kernelId, roomId: "r1", openKernelLink: () => kernel.link, acknowledge: async () => ({ acknowledged: true }),
    schedule: run => { let cancelled = false; queueMicrotask(() => { if (!cancelled) run() }); return () => { cancelled = true } },
  })
  await settle()
  while (room.state.get().transcripts.a1!.turns.length < 10) { await room.pageOlder("a1"); await settle() }
  kernel.earlierPages = 0
  return room
}
const drop = (kernel: ReturnType<typeof growingKernel>) => { kernel.link.setStatus({ state: "reconnecting", reason: "lost" }) }
const back = async (kernel: ReturnType<typeof growingKernel>) => { kernel.link.setStatus({ state: "ready", protocol: 572 }); await settle() }

for (const begun of [1, 2, 3, 9]) {
  test(`row 2821: ${begun} new turns during a short drop leave the turns a person reads where they are`, async () => {
    const kernel = growingKernel(20), room = await openScrolledUp(kernel)
    const read = ids(room)
    readsBack(room)
    drop(kernel); kernel.count += begun; await back(kernel)
    await room.refresh(); await settle()
    assert.deepEqual(ids(room), [...read, ...upTo(20 + begun, 20)], "the turns read before are still there and every new one follows, with none missing between")
    await room.pageOlder("a1"); await settle()
    assert.equal(ids(room)[0], `t${Number(read[0]!.slice(1)) - 4}`, "reading further back goes on from the oldest turn shown")
    await room.close()
  })
}

test("row 2821: five new turns before the page had to attach again leave the turns a person reads where they are", async () => {
  const kernel = growingKernel(20), room = await openScrolledUp(kernel)
  const read = ids(room)
  readsBack(room)
  kernel.count += 5
  kernel.link.emit({ event: "transport_closed", session_id: "r1", message: "attachment `attachment` was not found", recoverable: false } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  await settle()
  assert.deepEqual(ids(room), [...read, ...upTo(25, 20)])
  await room.close()
})

test("row 2821: a second drop while the missing turns are read leaves no turn out", async () => {
  const kernel = growingKernel(20), room = await openScrolledUp(kernel)
  const read = ids(room)
  readsBack(room)
  let hang = true
  kernel.beforePage = () => hang ? new Promise<void>(() => {}) : Promise.resolve()
  drop(kernel); kernel.count += 8; await back(kernel)
  await room.refresh(); await settle()
  assert.deepEqual(ids(room).slice(0, read.length), read, "the turns read are held while the missing ones are on their way")
  drop(kernel); kernel.count += 6; hang = false; await back(kernel)
  await room.refresh(); await settle()
  assert.deepEqual(ids(room), [...read, ...upTo(34, 20)])
  await room.close()
})

test("row 2821: one failed read of the missing turns is tried again", async () => {
  const kernel = growingKernel(20), room = await openScrolledUp(kernel)
  const read = ids(room)
  readsBack(room)
  kernel.failPages = [new Error("The request timed out.")]
  drop(kernel); kernel.count += 7; await back(kernel)
  await room.refresh(); await settle()
  assert.deepEqual(ids(room), [...read, ...upTo(27, 20)])
  await room.close()
})

test("row 2821: missing turns that cannot be read never stay hidden behind the older ones", async () => {
  const kernel = growingKernel(20), room = await openScrolledUp(kernel)
  readsBack(room)
  kernel.failPages = Array.from({ length: 50 }, () => new Error("The request timed out."))
  drop(kernel); kernel.count += 7; await back(kernel)
  await room.refresh(); await settle()
  const shown = ids(room)
  assert.deepEqual(shown, upTo(27, 27 - shown.length), "what is shown has no hole")
  kernel.failPages = []
  while (room.state.get().transcripts.a1!.cursor) { await room.pageOlder("a1"); await settle() }
  assert.deepEqual(ids(room), upTo(27), "every turn can still be reached")
  await room.close()
})

test("row 2821: a reader at the end asks for no further turns", async () => {
  const kernel = growingKernel(20), room = await openScrolledUp(kernel)
  const release = readsBack(room)
  release()
  drop(kernel); kernel.count += 9; await back(kernel)
  await room.refresh(); await settle()
  assert.equal(kernel.earlierPages, 0)
  const shown = ids(room)
  assert.deepEqual(shown, upTo(29, 29 - shown.length), "what is shown has no hole")
  await room.close()
})

test("row 2821: a view remembered while turns are missing keeps only the newest unbroken ones", async () => {
  const kernel = growingKernel(20), room = await openScrolledUp(kernel)
  readsBack(room)
  kernel.beforePage = () => new Promise<void>(() => {})
  drop(kernel); kernel.count += 9; await back(kernel)
  await room.refresh(); await settle()
  const kept = roomViewResource.sanitize(room.state.get())!.transcripts.a1!
  const shown = kept.turns.map(item => item.turn_id)
  assert.deepEqual(shown, upTo(29, 29 - shown.length), "the remembered view has no hole")
  assert.deepEqual(kept.cursor, { before_sequence: 10 * (29 - shown.length + 1) }, "the turns before it stay reachable")
  await room.close()
})

test("reading ahead adds one contiguous batch without replacing the visible turns", async () => {
  const kernel = growingKernel(200)
  const room = await openScrolledUp(kernel)
  try {
    const initial = ids(room)
    const changes: number[] = []
    const stop = room.state.subscribe(() => {
      const length = ids(room).length
      if (length !== initial.length && changes.at(-1) !== length) changes.push(length)
    })
    await Promise.all([room.pageOlder("a1", "ahead"), room.pageOlder("a1", "ahead")])
    stop()
    assert.equal(kernel.earlierPages, 4)
    assert.deepEqual(changes, [initial.length + 80])
    assert.deepEqual(ids(room), upTo(200, 200 - initial.length - 80))
    await room.pageOlder("a1", "ahead")
    await room.pageOlder("a1", "ahead")
    assert.deepEqual(ids(room), upTo(200))
    assert.equal(room.state.get().transcripts.a1!.cursor, null)
  } finally { await room.close() }
})

test("continued upward input queues one refill while the previous batch is still in flight", async () => {
  const kernel = growingKernel(300)
  const room = await openScrolledUp(kernel)
  try {
    const initial = ids(room)
    const first = room.pageOlder("a1", "ahead")
    for (let i = 0; i < 10; i++) void room.pageOlder("a1", "refill")
    await first
    await settle()
    assert.equal(kernel.earlierPages, 8)
    assert.deepEqual(ids(room), upTo(300, 300 - initial.length - 160))
    assert.equal(room.state.get().transcripts.a1!.paging, false)
  } finally { await room.close() }
})
