// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { kernelsResource, roomListResource } from "../data/resources.js"
import { createDataStore } from "../data/store.js"
import { recordedKernelReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import type { KernelEventRecord, KernelId } from "../platform/kernel-link.js"
import { personAgentTotals } from "../agents/person-agents.js"
import { agentsOfRoom } from "./agents-store.js"
import { inventoryReadGapMs } from "./kernel-inventory-store.js"
import { kernelPresenceValue } from "./kernels-store.js"
import { startNavigator } from "./navigator.js"
import { navigatorOutline } from "./outline.js"
import { entry, FakeDirectory, FakeLink, kernelId, kernelRefusal, manualTimers, reply, settle, snapshot, virtualClock } from "./test-support.js"

function setup(entries = [entry("k1")]) {
  const directory = new FakeDirectory()
  directory.entries = entries
  const links = new Map<string, FakeLink[]>()
  const timers = manualTimers()
  const clock = { at: 1_000_000 }
  const navigator = startNavigator({
    directory,
    openKernelLink: (id: KernelId) => {
      const link = new FakeLink(id)
      links.set(id, [...(links.get(id) ?? []), link])
      return link
    },
    schedule: timers.schedule,
    now: () => clock.at,
    retryDelaysMs: [10, 20, 30],
    jitter: delay => delay,
  })
  const latest = (id: string) => links.get(id)?.at(-1)
  const later = async (ms = inventoryReadGapMs) => {
    clock.at += ms
    timers.fire()
    await settle()
  }
  return { navigator, latest, later }
}

const rowsChanged = (sessions: ReturnType<typeof snapshot>["sessions"], version = "v2"): KernelEventRecord => ({
  event: "room_list_rows_changed",
  inventory_version: version,
  structural_version: "s2",
  activity_revision: version,
  schema_version: 14,
  sessions,
  removed_session_ids: [],
  projects: [],
  removed_project_ids: [],
} as unknown as KernelEventRecord)

const snapshotReads = (link: { requests: unknown[] }) => link.requests.filter(request => "GetRoomListSnapshot" in (request as object)).length

function recordedRoomState(roomId: string, agentId: string, working: boolean) {
  const state = recordedKernelReply("session-state")
  state.SessionState.session.id = roomId
  state.SessionState.session.alias = "Room 1"
  state.SessionState.session.agents[0].id = agentId
  state.SessionState.session.agents[0].session_id = roomId
  state.SessionState.room_workflows.session_id = roomId
  const activity = state.SessionState.agent_activity["<agent-id>"]
  delete state.SessionState.agent_activity["<agent-id>"]
  state.SessionState.agent_activity[agentId] = {
    ...activity,
    working,
    busy: working,
    active_prompt_count: working ? 1 : 0,
    status: working ? "working" : "idle",
    unread_idle_output: false,
  }
  state.SessionState.agent_activity_revision = 1
  return state
}

test("row 1293: room_list_rows_changed arriving right after transport_resumed updates sidebar status immediately without waiting for inventoryReadGapMs", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  try {
    await settle()
    const link = latest("k1")!
    let working = true
    link.answer = () => reply(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working }] }]))
    link.setStatus({ state: "ready", protocol: 1040 })
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "working")
    assert.equal(snapshotReads(link), 1)

    // Network blip recovers inside inventoryReadGapMs: transport_resumed clears the authoritative snapshot,
    // and the kernel's fresh room_list subscription immediately pushes room_list_rows_changed with idle status.
    working = false
    link.emit({ event: "transport_resumed" } as KernelEventRecord)
    await settle()
    link.emit(rowsChanged(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: false }] }]).sessions))
    await settle()

    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle", "fresh post-reconnect rows must regroup the sidebar immediately")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.working, false)
    assert.equal(snapshotReads(link), 1, "does not violate inventoryReadGapMs before the gap elapses")

    // Full snapshot reconciliation still completes once the read gap passes.
    await later()
    assert.equal(snapshotReads(link), 2)
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle")
  } finally {
    await navigator.close()
  }
})

test("row 1293: room_list_changed triggers inventory reconciliation so the sidebar updates", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  try {
    await settle()
    const link = latest("k1")!
    let working = true
    link.answer = () => reply(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working }] }]))
    link.setStatus({ state: "ready", protocol: 1040 })
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "working")

    working = false
    link.emit({ event: "room_list_changed" } as KernelEventRecord)
    await later()
    assert.equal(snapshotReads(link), 2)
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle")
  } finally {
    await navigator.close()
  }
})

test("row 1293: disjoint provisional row patches arriving during an in-flight read accumulate and survive when the delayed read resolves", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  let releaseRead: ((value: unknown) => void) | null = null
  let readInFlight = false
  try {
    await settle()
    const link = latest("k1")!
    let readCount = 0
    link.answer = request => {
      if (!("GetRoomListSnapshot" in request)) return {}
      readCount++
      if (readCount === 1) {
        return reply(snapshot([
          { id: "r1", alias: "Room 1", agents: [{ id: "a1", working: true }] },
          { id: "r2", alias: "Room 2", agents: [{ id: "a2", working: true }] },
        ]))
      }
      if (readCount === 2) {
        readInFlight = true
        return new Promise(resolve => { releaseRead = resolve })
      }
      return reply(snapshot([
        { id: "r1", alias: "Room 1", agents: [{ id: "a1", working: false }] },
        { id: "r2", alias: "Room 2", agents: [{ id: "a2", working: false }] },
        { id: "r3", alias: "Room 3", agents: [{ id: "a3", working: false }] },
      ]))
    }
    link.setStatus({ state: "ready", protocol: 1040 })
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "working")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r2")[0]?.status, "working")

    // Trigger read #2 while connection.snapshot is still non-null (ordinary refresh).
    link.emit({ event: "client_catalog_changed" } as KernelEventRecord)
    await later()
    assert.equal(readCount, 2)
    assert.equal(readInFlight, true, "second snapshot read is in flight")

    // Patch 1: Room 1 finishes working and Room 3 is added.
    link.emit(rowsChanged(snapshot([
      { id: "r1", alias: "Room 1", agents: [{ id: "a1", working: false }] },
      { id: "r3", alias: "Room 3", agents: [{ id: "a3", working: false }] },
    ]).sessions, "v2"))
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r3")[0]?.status, "idle")

    // Patch 2 (disjoint): Room 2 finishes working while read #2 is still in flight.
    link.emit(rowsChanged(snapshot([
      { id: "r2", alias: "Room 2", agents: [{ id: "a2", working: false }] },
    ]).sessions, "v3"))
    await settle()

    // Both disjoint patches must accumulate: r1 stays idle, r3 stays listed, and r2 becomes idle.
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle", "patch 2 must not revert r1 back to working")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r3")[0]?.status, "idle", "patch 2 must not drop r3 added by patch 1")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r2")[0]?.status, "idle", "patch 2 updates r2 to idle")

    // Releasing the delayed read #2 (captured while r1 and r2 were still working) must NOT revert the newer rows.
    const resolveRead = releaseRead as unknown as (value: unknown) => void
    releaseRead = null
    resolveRead(reply(snapshot([
      { id: "r1", alias: "Room 1", agents: [{ id: "a1", working: true }] },
      { id: "r2", alias: "Room 2", agents: [{ id: "a2", working: true }] },
    ])))
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle", "delayed working snapshot must not revert r1")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r2")[0]?.status, "idle", "delayed working snapshot must not revert r2")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r3")[0]?.status, "idle", "delayed snapshot must not drop r3")
  } finally {
    if (releaseRead) (releaseRead as (value: unknown) => void)(reply(snapshot([])))
    await settle()
    await navigator.close()
  }
})

test("row 1293: a delayed working snapshot never overwrites an idle room_list_rows_changed delivered while the read was in flight, even when initial status was idle", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  let releaseDelayedRead: ((value: unknown) => void) | null = null
  let readCount = 0
  try {
    await settle()
    const link = latest("k1")!
    link.answer = request => {
      if (!("GetRoomListSnapshot" in request)) return {}
      readCount++
      if (readCount === 1) {
        return reply(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: false }] }]))
      }
      if (readCount === 2) {
        return new Promise(resolve => { releaseDelayedRead = resolve })
      }
      return reply(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: false }] }]))
    }
    link.setStatus({ state: "ready", protocol: 1040 })
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle")

    // Start read #2; while it is in flight, a turn finishes and the kernel emits an idle row matching the pre-read idle state.
    link.emit({ event: "client_catalog_changed" } as KernelEventRecord)
    await later()
    assert.equal(readCount, 2)
    assert.ok(releaseDelayedRead, "second snapshot read is in flight")

    link.emit(rowsChanged(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: false }] }]).sessions, "v2"))
    await settle()

    // Release delayed read #2 with older working status: replaying the in-flight idle row keeps the sidebar idle.
    const resolveRead = releaseDelayedRead as unknown as (value: unknown) => void
    releaseDelayedRead = null
    resolveRead(reply(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: true }] }])))
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle", "delayed working snapshot must not overwrite an in-flight idle row")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.working, false)
  } finally {
    if (releaseDelayedRead) (releaseDelayedRead as (value: unknown) => void)(reply(snapshot([])))
    await settle()
    await navigator.close()
  }
})

test("row 1293: another kernel's snapshot read never alters k1's sidebar status", async () => {
  const { navigator, latest } = setup([entry("k1"), entry("k2")])
  try {
    await settle()
    const k1 = latest("k1")!
    const k2 = latest("k2")!
    k1.answer = request => "GetRoomListSnapshot" in request
      ? reply(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: true }] }]))
      : {}
    k2.answer = request => "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}

    k1.setStatus({ state: "ready", protocol: 1040 })
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "working")

    k1.emit(rowsChanged(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: false }] }]).sessions))
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle")

    // k2 connects and answers its first list read with zero Rooms.
    k2.setStatus({ state: "ready", protocol: 1040 })
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle", "k2 snapshot must never affect k1")
  } finally {
    await navigator.close()
  }
})

test("row 1293: open-Room activity updates never override inventory status, unread, or hidden visibility", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = request => {
    if ("GetRoomListSnapshot" in request) {
      return reply(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: true, hidden: false }] }]))
    }
    if ("AttachSessionView" in request) {
      return {
        SessionViewAttached: {
          attachment: { id: "att-1", session_id: "r1" },
          state: recordedRoomState("r1", "a1", true),
          history: { SessionHistoryOutline: { agents: [] } },
        },
      }
    }
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [] } }
    return {}
  }
  link.setStatus({ state: "ready", protocol: 1040 })
  await settle()

  const room = navigator.openRoom(kernelId("k1"), "r1")
  try {
    await settle()
    assert.equal(room.state.get().phase, "ready")

    // Inventory hides the agent.
    link.emit(rowsChanged(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: true, hidden: true }] }]).sessions, "v2"))
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.hidden, true)

    // Activity-only update from the open Room must not reverse hidden or alter inventory rows.
    link.emit({
      event: "agent_activity_changed",
      session_id: "r1",
      agent_activity: { a1: { working: false, active_prompt_count: 0, unread_idle_output: true } },
      agent_activity_revision: 2,
    } as unknown as KernelEventRecord, { attachmentId: "att-1" })
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.hidden, true, "activity update must not undo hidden")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.working, true, "sidebar follows inventory as single source of truth")

    // Inventory unhides and finishes the turn.
    link.emit(rowsChanged(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: false, hidden: false }] }]).sessions, "v3"))
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.hidden, false)
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle")
  } finally {
    await room.close()
    await navigator.close()
  }
})

test("row 1293: a second subscription transport_resumed during an in-flight working read never reverts a received idle row", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  let releaseSecondRead: ((value: unknown) => void) | null = null
  let readCount = 0
  let transitionsToIdle = 0
  let lastWorking = false
  const unsub = navigator.agents.subscribe(() => {
    const working = agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.working ?? false
    if (lastWorking && !working) transitionsToIdle++
    lastWorking = working
  })
  try {
    await settle()
    const link = latest("k1")!
    link.answer = request => {
      if (!("GetRoomListSnapshot" in request)) return {}
      readCount++
      if (readCount === 1) {
        return reply(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: true }] }]))
      }
      if (readCount === 2) {
        return new Promise(resolve => { releaseSecondRead = resolve })
      }
      return reply(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: false }] }]))
    }
    link.setStatus({ state: "ready", protocol: 1040 })
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "working")

    // Start read #2 (will eventually resolve with stale pre-resume Working).
    link.emit({ event: "client_catalog_changed" } as KernelEventRecord)
    await later()
    assert.equal(readCount, 2)
    assert.ok(releaseSecondRead, "second snapshot read is in flight")

    // First subscription resumes (__room_list__), then kernel delivers idle row.
    link.emit({ event: "transport_resumed" } as KernelEventRecord)
    await settle()
    link.emit(rowsChanged(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: false }] }]).sessions, "v2"))
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle")
    assert.equal(transitionsToIdle, 1)

    // Second subscription resumes (__kernel_resources__), then the held pre-resume read resolves with Working.
    link.emit({ event: "transport_resumed" } as KernelEventRecord)
    await settle()
    const resolveRead = releaseSecondRead as unknown as (value: unknown) => void
    releaseSecondRead = null
    resolveRead(reply(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: true }] }])))
    await settle()

    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle", "invalidated pre-resume read must not flip sidebar back to Working")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.working, false)

    // Follow-up post-resume read confirms idle without firing a second working -> idle transition.
    await later()
    assert.equal(readCount, 3)
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle")
    assert.equal(transitionsToIdle, 1, "working -> idle transition must fire only once")
  } finally {
    unsub()
    if (releaseSecondRead) (releaseSecondRead as (value: unknown) => void)(reply(snapshot([])))
    await settle()
    await navigator.close()
  }
})

test("row 1293: failed Room-list reads retain the remembered snapshot base so valid room_list_rows_changed still updates the sidebar immediately", async () => {
  const directory = new FakeDirectory()
  directory.entries = [entry("k1")]
  const links = new Map<string, FakeLink[]>()
  const clock = virtualClock()
  const navigator = startNavigator({
    directory,
    openKernelLink: (id: KernelId) => {
      const link = new FakeLink(id)
      links.set(id, [...(links.get(id) ?? []), link])
      return link
    },
    schedule: clock.schedule,
    now: clock.now,
    retryDelaysMs: [2_000, 4_000],
    jitter: delay => delay,
  })
  try {
    await settle()
    const link = links.get("k1")!.at(-1)!
    let readCount = 0
    link.answer = request => {
      if (!("GetRoomListSnapshot" in request)) return {}
      readCount++
      if (readCount === 1) return reply(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: true }] }]))
      if (readCount <= 3) return Promise.reject(new Error("temporary read timeout"))
      return reply(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: false }] }]))
    }
    link.setStatus({ state: "ready", protocol: 1040 })
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "working")

    // Trigger refresh #2 (fails) and its 2 s retry #3 (also fails), while event link remains ready.
    link.emit({ event: "client_catalog_changed" } as KernelEventRecord)
    await clock.advance(inventoryReadGapMs)
    assert.equal(readCount, 2)
    await clock.advance(2_000)
    assert.equal(readCount, 3)
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "working")

    // 500 ms later (well before the 4 s retry), the kernel pushes a valid idle room_list_rows_changed.
    await clock.advance(500)
    assert.equal(readCount, 3, "4 s retry has not fired yet")
    link.emit(rowsChanged(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: false }] }]).sessions, "v2"))
    await settle()

    assert.equal(readCount, 3, "update must happen from the row delta before retry #4 runs")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle", "valid idle row after failed reads must update sidebar immediately")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.working, false)
  } finally {
    await navigator.close()
  }
})

test("row 1293: valid idle rows still update the sidebar immediately after automatic link replacement even if replacement reads fail", async () => {
  const directory = new FakeDirectory()
  directory.entries = [entry("k1")]
  const links: FakeLink[] = []
  const clock = virtualClock()
  const navigator = startNavigator({
    directory,
    openKernelLink: (id: KernelId) => {
      const link = new FakeLink(id)
      links.push(link)
      return link
    },
    schedule: clock.schedule,
    now: clock.now,
    retryDelaysMs: [2_000, 4_000],
    jitter: delay => delay,
  })
  let transitionsToIdle = 0
  let lastWorking = false
  const unsub = navigator.agents.subscribe(() => {
    const working = agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.working ?? false
    if (lastWorking && !working) transitionsToIdle++
    lastWorking = working
  })
  try {
    await settle()
    const first = links[0]!
    first.answer = request => "GetRoomListSnapshot" in request
      ? reply(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: true }] }]))
      : {}
    first.setStatus({ state: "ready", protocol: 1040 })
    await settle()
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "working")

    // First link goes unreachable; automatic retry replaces it after 2 s.
    first.setStatus({ state: "unreachable", reason: "lost" })
    await clock.advance(2_000)
    assert.equal(links.length, 2, "automatic retry created replacement link")

    const second = links[1]!
    let secondReads = 0
    second.answer = request => {
      if (!("GetRoomListSnapshot" in request)) return {}
      secondReads++
      if (secondReads <= 2) return Promise.reject(new Error("replacement read failed"))
      return reply(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: false }] }]))
    }
    second.setStatus({ state: "ready", protocol: 1040 })
    await settle()
    assert.equal(secondReads, 1)

    // First retry 2 s later also fails.
    await clock.advance(2_000)
    assert.equal(secondReads, 2)
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "working")

    // +500 ms later (2,500 ms from ready, well before the 4 s retry), kernel pushes valid idle rows + room_list_changed.
    await clock.advance(500)
    assert.equal(secondReads, 2)
    second.emit(rowsChanged(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: false }] }]).sessions, "v2"))
    second.emit({ event: "room_list_changed" } as KernelEventRecord)
    await settle()

    assert.equal(secondReads, 2, "must apply before the 4 s retry runs")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle", "valid idle row on replacement link must update sidebar immediately")
    assert.equal(transitionsToIdle, 1)
  } finally {
    unsub()
    await navigator.close()
  }
})

test("row 1293: remembered caches at 59,999, 60,000 and 60,001 ms all accept valid idle rows while keeping freshness independent", async () => {
  for (const ageMs of [59_999, 60_000, 60_001]) {
    const clock = virtualClock()
    const baseAt = clock.now()
    const data = createDataStore({ principal: "p1", persistence: null, now: clock.now })
    data.put(kernelsResource, null, undefined, [{ kernelId: kernelId("k1"), displayName: "k1", issuer: "cloud", lastPresence: "online", presenceAt: baseAt }])
    data.put(roomListResource, kernelId("k1"), undefined, snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: true }] }]), { confirmedAt: baseAt })
    await clock.advance(ageMs)

    const directory = new FakeDirectory()
    directory.entries = [entry("k1")]
    const links: FakeLink[] = []
    const navigator = startNavigator({
      directory,
      data,
      openKernelLink: (id: KernelId) => {
        const link = new FakeLink(id)
        links.push(link)
        return link
      },
      schedule: clock.schedule,
      now: clock.now,
      retryDelaysMs: [2_000, 4_000],
      jitter: delay => delay,
    })
    try {
      await settle()
      const link = links[0]!
      let reads = 0
      link.answer = request => {
        if (!("GetRoomListSnapshot" in request)) return {}
        reads++
        return Promise.reject(new Error("initial read failed"))
      }
      link.setStatus({ state: "ready", protocol: 1040 })
      await settle()

      // Freshness stays independent of the provisional base: < 60,000 ms is fresh (0 reads), >= 60,000 ms reads immediately.
      assert.equal(reads, ageMs < 60_000 ? 0 : 1, `age ${ageMs} ms initial read count`)
      assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "working")

      link.emit({ event: "transport_resumed" } as KernelEventRecord)
      await settle()
      link.emit(rowsChanged(snapshot([{ id: "r1", alias: "Room 1", agents: [{ id: "a1", working: false }] }]).sessions, "v2"))
      await settle()

      assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle", `age ${ageMs} ms must apply valid idle row immediately`)
    } finally {
      await navigator.close()
    }
  }
})

test("row 1293: removing an offline kernel before its first link opens invalidates the remembered seed so re-adding the same ID never resurrects old Working rows", async () => {
  for (const mode of ["directory", "forget"] as const) {
    const clock = virtualClock()
    const baseAt = clock.now()
    const data = createDataStore({ principal: "p1", persistence: null, now: clock.now })
    data.put(kernelsResource, null, undefined, [{ kernelId: kernelId("k1"), displayName: "k1", issuer: "cloud", lastPresence: "offline", presenceAt: baseAt }])
    data.put(roomListResource, kernelId("k1"), undefined, snapshot([{ id: "r-old", alias: "Old Room", agents: [{ id: "a-old", working: true }] }]), { confirmedAt: baseAt })
    await clock.advance(60_001)

    const directory = new FakeDirectory()
    directory.entries = [entry("k1", { presence: "offline", lastSeenAt: baseAt })]
    if (mode === "forget") {
      Object.assign(directory, {
        forget: async () => {
          directory.failure = new Error("directory refresh failed")
        },
      })
    }
    const links: FakeLink[] = []
    const navigator = startNavigator({
      directory,
      data,
      openKernelLink: (id: KernelId) => {
        const link = new FakeLink(id)
        links.push(link)
        return link
      },
      schedule: clock.schedule,
      now: clock.now,
      retryDelaysMs: [2_000, 4_000],
      jitter: delay => delay,
    })
    try {
      await settle()
      assert.equal(links.length, 0, `${mode}: offline kernel must not open a link`)

      if (mode === "directory") {
        directory.entries = []
        directory.changed()
        await settle()
      } else {
        const result = await navigator.forgetKernel(kernelId("k1"))
        assert.equal(result.changed, true)
        await settle()
        directory.failure = null
      }
      assert.deepEqual(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r-old"), [])

      // Re-add k1 online, reject its first snapshot read, and deliver an unrelated Room delta.
      directory.entries = [entry("k1", { presence: "online" })]
      directory.changed()
      await settle()
      assert.equal(links.length, 1)
      const link = links[0]!
      link.answer = request => "GetRoomListSnapshot" in request ? Promise.reject(new Error("first read failed")) : {}
      link.setStatus({ state: "ready", protocol: 1040 })
      await settle()

      link.emit(rowsChanged(snapshot([{ id: "r-new", alias: "New Room", agents: [{ id: "a-new", working: false }] }]).sessions, "v2"))
      link.emit({ event: "room_list_changed" } as KernelEventRecord)
      await settle()

      assert.deepEqual(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r-old"), [], `${mode}: old removed Working agent must never be resurrected`)
    } finally {
      await navigator.close()
    }
  }
})

test("row 2448: room_list_rows_changed arriving during an in-flight snapshot read updates navigator.assistants immediately", async () => {
  const directory = new FakeDirectory()
  directory.entries = [entry("k1")]
  const links = new Map<string, FakeLink[]>()
  const clock = virtualClock()
  const navigator = startNavigator({
    directory,
    openKernelLink: (id: KernelId) => {
      const link = new FakeLink(id)
      links.set(id, [...(links.get(id) ?? []), link])
      return link
    },
    schedule: clock.schedule,
    now: clock.now,
    retryDelaysMs: [2_000],
    jitter: delay => delay,
  })
  const idleAssistant = {
    assistant_id: "asst-1",
    name: "Assistant",
    provider: "claude",
    model: null,
    account_profile: "default",
    effort: null,
    is_default: true,
    default_since_ms: 1,
    thread: { session_id: "hidden-room-1", agent_id: "asst-agent-1" },
    machine_alias: "k1",
    activity: "idle" as const,
    created_at_ms: 1,
  }
  let releaseSecondRead: ((value: unknown) => void) | null = null
  try {
    await settle()
    const link = links.get("k1")!.at(-1)!
    let readCount = 0
    link.answer = request => {
      if (!("GetRoomListSnapshot" in request)) return {}
      readCount++
      if (readCount === 1) return reply({ ...snapshot([]), assistants: [idleAssistant] })
      return new Promise(resolve => { releaseSecondRead = resolve })
    }
    link.setStatus({ state: "ready", protocol: 1040 })
    await settle()
    assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "idle")

    // Start an in-flight inventory read, then push a room_list_rows_changed showing the Assistant working.
    link.emit({ event: "room_list_changed" } as KernelEventRecord)
    await clock.advance(inventoryReadGapMs)
    assert.equal(readCount, 2, "second read must be in flight")
    link.emit({
      ...rowsChanged([], "v2"),
      assistants: [{ ...idleAssistant, activity: "working" }],
      removed_assistant_ids: [],
    } as unknown as KernelEventRecord)
    await settle()

    assert.equal(
      navigator.assistants.get()[kernelId("k1")]?.[0]?.activity,
      "working",
      "provisional row delta during in-flight read must update navigator.assistants immediately",
    )
  } finally {
    if (releaseSecondRead) (releaseSecondRead as (value: unknown) => void)(reply({ ...snapshot([]), assistants: [idleAssistant] }))
    await settle()
    await navigator.close()
  }
})

test("batch 9: remembered empty assistants wait for this connection's live snapshot before claiming zero assistants, while remembered non-empty assistants paint immediately", async () => {
  const ada = {
    assistant_id: "asst-ada",
    name: "Ada",
    provider: "claude",
    model: null,
    account_profile: "default",
    effort: null,
    is_default: true,
    default_since_ms: 1,
    thread: { session_id: "hidden-ada", agent_id: "ada-agent" },
    machine_alias: "k1",
    activity: "idle" as const,
    created_at_ms: 1,
  }

  // Case 1: Reload remembers assistants: [] (persisted snapshot, not fresh in this connection); one assistant was created while closed and the machine answers late.
  const runReload = async (rememberedAssistants: readonly (typeof ada)[], liveAssistants: readonly (typeof ada)[]) => {
    const clock = virtualClock()
    const baseAt = clock.now()
    const data = createDataStore({ principal: "user-1", persistence: null, now: clock.now })
    const k1 = kernelId("k1")
    data.put(kernelsResource, null, undefined, [{ kernelId: k1, displayName: "k1", issuer: "cloud", lastPresence: "online", presenceAt: baseAt }])
    data.put(roomListResource, k1, undefined, { ...snapshot([]), assistants: [...rememberedAssistants] }, { confirmedAt: baseAt })
    await clock.advance(60_000)
    const directory = new FakeDirectory()
    directory.entries = [entry("k1")]
    const links = new Map<string, FakeLink[]>()
    let releaseRead: ((value: unknown) => void) | null = null
    const navigator = startNavigator({
      directory,
      data,
      openKernelLink: (id: KernelId) => {
        const link = new FakeLink(id)
        link.answer = request => {
          if (!("GetRoomListSnapshot" in request)) return {}
          return new Promise(resolve => { releaseRead = resolve })
        }
        links.set(id, [...(links.get(id) ?? []), link])
        return link
      },
      schedule: clock.schedule,
      now: clock.now,
      retryDelaysMs: [2_000],
      jitter: delay => delay,
    })
    try {
      const beforeConnect = { ...navigator.assistants.get() }
      await settle()
      links.get("k1")!.at(-1)!.setStatus({ state: "ready", protocol: 1040 })
      await settle()
      const whileWaiting = { ...navigator.assistants.get() }
      assert.ok(releaseRead, "live connection requested GetRoomListSnapshot")
      ;(releaseRead as (value: unknown) => void)(reply({ ...snapshot([]), assistants: [...liveAssistants] }))
      await settle()
      const afterAnswer = { ...navigator.assistants.get() }
      return { beforeConnect, whileWaiting, afterAnswer }
    } finally {
      await navigator.close()
      data.close()
    }
  }

  const k1 = kernelId("k1")
  const lateCreated = await runReload([], [ada])
  assert.equal(k1 in lateCreated.beforeConnect, false, "remembered empty assistants must not mark kernel answered before connecting")
  assert.equal(k1 in lateCreated.whileWaiting, false, "remembered empty assistants must stay unanswered while live read is in flight")
  assert.deepEqual(lateCreated.afterAnswer[k1]?.map(a => a.name), ["Ada"], "live answer populates newly created assistant")

  const stillEmpty = await runReload([], [])
  assert.equal(k1 in stillEmpty.whileWaiting, false, "empty remembered list waits for live answer")
  assert.equal(k1 in stillEmpty.afterAnswer, true, "live empty answer settles kernel as answered")
  assert.deepEqual(stillEmpty.afterAnswer[k1], [])

  const warmKnown = await runReload([ada], [ada])
  assert.deepEqual(warmKnown.beforeConnect[k1]?.map(a => a.name), ["Ada"], "remembered non-empty assistants still paint immediately on reload")

  // Fast reload (< 60s fresh cache, like late.mjs): while connecting/paused before watchRoomList resolves,
  // k1 stays unanswered (no false "No assistants yet."); once watchRoomList settles with no change it settles to [].
  const clock = virtualClock()
  const baseAt = clock.now()
  const data = createDataStore({ principal: "user-1", persistence: null, now: clock.now })
  data.put(kernelsResource, null, undefined, [{ kernelId: k1, displayName: "k1", issuer: "cloud", lastPresence: "online", presenceAt: baseAt }])
  data.put(roomListResource, k1, undefined, { ...snapshot([]), assistants: [] }, { confirmedAt: baseAt })
  await clock.advance(500)
  const directory = new FakeDirectory()
  directory.entries = [entry("k1")]
  let releaseWatch: (() => void) | null = null
  const links: FakeLink[] = []
  const navigator = startNavigator({
    directory,
    data,
    openKernelLink: (id: KernelId) => {
      const link = new FakeLink(id)
      link.watchRoomList = () => new Promise<void>(resolve => { releaseWatch = resolve })
      links.push(link)
      return link
    },
    schedule: clock.schedule,
    now: clock.now,
    retryDelaysMs: [2_000],
    jitter: delay => delay,
  })
  try {
    await settle()
    assert.equal(k1 in navigator.assistants.get(), false, "fast reload with empty remembered assistants stays unanswered before link connects")
    links[0]!.setStatus({ state: "ready", protocol: 1040 })
    await settle()
    assert.ok(releaseWatch, "watchRoomList started on live link")
    assert.equal(k1 in navigator.assistants.get(), false, "fast reload stays unanswered while watchRoomList is still in flight")
    ;(releaseWatch as () => void)()
    await settle()
    assert.equal(k1 in navigator.assistants.get(), true, "fast reload settles empty assistants once watchRoomList confirms this connection")
    assert.deepEqual(navigator.assistants.get()[k1], [])
  } finally {
    await navigator.close()
    data.close()
  }
})

test("row 2448: cold-starting an Assistant prompt marks navigator.assistants working and counts 1 working immediately before SubmitPrompt settles", async () => {
  const directory = new FakeDirectory()
  directory.entries = [entry("k1")]
  const links = new Map<string, FakeLink[]>()
  const clock = virtualClock()
  const navigator = startNavigator({
    directory,
    openKernelLink: (id: KernelId) => {
      const link = new FakeLink(id)
      links.set(id, [...(links.get(id) ?? []), link])
      return link
    },
    schedule: clock.schedule,
    now: clock.now,
    retryDelaysMs: [2_000],
    jitter: delay => delay,
  })
  const idleAssistant = {
    assistant_id: "asst-1",
    name: "Assistant",
    provider: "claude",
    model: null,
    account_profile: "default",
    effort: null,
    is_default: true,
    default_since_ms: 1,
    thread: { session_id: "hidden-room-1", agent_id: "asst-agent-1" },
    machine_alias: "k1",
    activity: "idle" as const,
    created_at_ms: 1,
  }
  let releaseSubmit: ((value: unknown) => void) | null = null
  try {
    await settle()
    const link = links.get("k1")!.at(-1)!
    link.answer = request => {
      if ("GetRoomListSnapshot" in request) return reply({ ...snapshot([]), assistants: [idleAssistant] })
      if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "att-1", session_id: "hidden-room-1" } } }
      if ("SubmitPrompt" in request) return new Promise(resolve => { releaseSubmit = resolve })
      return {}
    }
    link.setStatus({ state: "ready", protocol: 1040 })
    await settle()

    const totals = () => personAgentTotals({
      outline: navigatorOutline(navigator.kernels.get(), navigator.rooms.get(), navigator.agents.get()),
      kernels: navigator.kernels.get(),
      inboxes: new Map(),
      assistants: navigator.assistants.get(),
    })
    assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "idle")
    assert.equal(totals().working, 0)

    // Send a prompt to the Assistant whose provider is still starting (SubmitPrompt held by kernel).
    const submitPromise = navigator.prompts.submit(
      { kind: "agent", source: "explicit", agent: { kernelId: kernelId("k1"), sessionId: "hidden-room-1", agentId: "asst-agent-1" } },
      "Check my calendar",
      [],
    )
    await settle()
    assert.equal(
      navigator.assistants.get()[kernelId("k1")]?.[0]?.activity,
      "working",
      "Assistant starting a prompt must show activity=working immediately before the kernel answers",
    )
    assert.equal(totals().working, 1, "Start totals must count a starting Assistant as 1 working within one second")

    releaseSubmit!({ PromptSubmitted: { session_id: "hidden-room-1", outcome: { Started: { prompt: { id: "p-1" } } } } })
    await submitPromise
    await settle()
    assert.equal(
      navigator.assistants.get()[kernelId("k1")]?.[0]?.activity,
      "working",
      "accepted Assistant prompt must stay working until a newer list from the machine arrives",
    )
    assert.equal(totals().working, 1)

    navigator.applyAssistantResult(kernelId("k1"), { kind: "default_cleared", default_cleared_at_ms: 10 })
    assert.equal(totals().working, 1, "clearing a default without an Assistant reports no turn activity")

    // Once a newer list confirms the turn ended, the Assistant returns to idle immediately without any timer.
    link.emit({
      ...rowsChanged([], "v2"),
      assistants: [{ ...idleAssistant, activity: "idle" }],
      removed_assistant_ids: [],
    } as unknown as KernelEventRecord)
    await settle()
    assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "idle")
    assert.equal(totals().working, 0)
  } finally {
    if (releaseSubmit) (releaseSubmit as (value: unknown) => void)({ PromptSubmitted: { session_id: "hidden-room-1", outcome: { Started: { prompt: { id: "p-1" } } } } })
    await settle()
    await navigator.close()
  }
})

test("row 2448: accepted prompt stays working across stale lists until a newer list settles it for both Assistant and Room agent", async () => {
  const directory = new FakeDirectory()
  directory.entries = [entry("k1")]
  const links = new Map<string, FakeLink[]>()
  const clock = virtualClock()
  const navigator = startNavigator({
    directory,
    openKernelLink: (id: KernelId) => {
      const link = new FakeLink(id)
      links.set(id, [...(links.get(id) ?? []), link])
      return link
    },
    schedule: clock.schedule,
    now: clock.now,
    retryDelaysMs: [2_000],
    jitter: delay => delay,
  })
  const idleAssistant = {
    assistant_id: "asst-1",
    name: "Assistant",
    provider: "claude",
    model: null,
    account_profile: "default",
    effort: null,
    is_default: true,
    default_since_ms: 1,
    thread: { session_id: "hidden-room-1", agent_id: "asst-agent-1" },
    machine_alias: "k1",
    activity: "idle" as const,
    created_at_ms: 1,
  }
  const idleRoomSnap = (version: string, generatedAtMs: number, working = false) => ({
    ...snapshot([
      { id: "r1", agents: [{ id: "a1", alias: "alpha", working }] },
      { id: "r2", agents: [{ id: "a2", alias: "beta", working: false }] },
    ]),
    inventory_version: version,
    activity_revision: `act-${version}`,
    generated_at_ms: generatedAtMs,
    assistants: [{ ...idleAssistant, activity: working ? ("working" as const) : ("idle" as const) }],
  })
  let releaseOldRead: ((value: unknown) => void) | null = null
  let readCount = 0
  try {
    await settle()
    const link = links.get("k1")!.at(-1)!
    link.answer = request => {
      if ("GetRoomListSnapshot" in request) {
        readCount++
        if (readCount === 1) return reply(idleRoomSnap("v1", 1_000, false))
        return new Promise(resolve => { releaseOldRead = resolve })
      }
      if ("AttachSessionView" in request) {
        const sessionId = (request.AttachSessionView as { session_id: string }).session_id
        return { SessionViewAttached: { attachment: { id: `att-${sessionId}`, session_id: sessionId } } }
      }
      if ("SubmitPrompt" in request) {
        const sessionId = (request.SubmitPrompt as { session_id: string }).session_id
        return { PromptSubmitted: { session_id: sessionId, outcome: { Started: { prompt: { id: `p-${sessionId}` } } } } }
      }
      return {}
    }
    link.setStatus({ state: "ready", protocol: 1040 })
    await settle()

    // Start an in-flight snapshot read BEFORE submitting prompts (old read that will land after acceptance).
    link.emit({ event: "room_list_changed" } as KernelEventRecord)
    await clock.advance(inventoryReadGapMs)
    assert.equal(readCount, 2, "stale read must be in flight before prompt acceptance")

    const assistantSamples: string[] = []
    const agentSamples: string[] = []
    const stopAssistants = navigator.assistants.subscribe(() => {
      const activity = navigator.assistants.get()[kernelId("k1")]?.[0]?.activity
      if (activity) assistantSamples.push(activity)
    })

    // Warm SubmitPrompt returns immediately (Accepted) for both the Assistant and the Room agent.
    await navigator.prompts.submit(
      { kind: "agent", source: "explicit", agent: { kernelId: kernelId("k1"), sessionId: "hidden-room-1", agentId: "asst-agent-1" } },
      "Warm assistant prompt",
      [],
    )
    const stopAgents = navigator.agents.subscribe(() => {
      const agent = agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1").find(item => item.id === "a1")
      if (agent) agentSamples.push(agent.status)
    })
    await navigator.prompts.submit(
      { kind: "agent", source: "explicit", agent: { kernelId: kernelId("k1"), sessionId: "r1", agentId: "a1" } },
      "Warm room agent prompt",
      [],
    )
    await settle()

    assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "working")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "working")

    // Old in-flight snapshot (started before acceptance, reporting idle) lands now: neither may blink to idle.
    releaseOldRead!(reply(idleRoomSnap("v1", 1_000, false)))
    releaseOldRead = null
    await settle()
    assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "working")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "working")

    // Unrelated room delta (v2 touches only r2) and stale delta (same v1 / older timestamp) must not drop the hold.
    link.emit({
      ...rowsChanged(snapshot([{ id: "r2", agents: [{ id: "a2", alias: "beta", working: true }] }]).sessions, "v2"),
      activity_revision: "act-v2",
      generated_at_ms: 1_200,
    } as unknown as KernelEventRecord)
    link.emit({
      ...rowsChanged(idleRoomSnap("v1", 900, false).sessions.slice(0, 1), "v1"),
      activity_revision: "act-v1",
      generated_at_ms: 900,
      assistants: [idleAssistant],
      removed_assistant_ids: [],
    } as unknown as KernelEventRecord)
    await settle()
    assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "working")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "working")

    // Newer list arrives confirming both are working: seamless handoff to the machine's own state.
    link.emit({
      ...rowsChanged(idleRoomSnap("v3", 1_500, true).sessions.slice(0, 1), "v3"),
      activity_revision: "act-v3",
      generated_at_ms: 1_500,
      assistants: [{ ...idleAssistant, activity: "working" }],
      removed_assistant_ids: [],
    } as unknown as KernelEventRecord)
    await settle()

    assert.equal(assistantSamples.includes("idle"), false, `Assistant blinked to idle: ${JSON.stringify(assistantSamples)}`)
    assert.equal(agentSamples.includes("idle"), false, `Room agent blinked to idle: ${JSON.stringify(agentSamples)}`)
    assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "working")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "working")

    // Newer list confirming both turns ended transitions cleanly back to idle with no timer.
    link.emit({
      ...rowsChanged(idleRoomSnap("v4", 2_000, false).sessions.slice(0, 1), "v4"),
      activity_revision: "act-v4",
      generated_at_ms: 2_000,
      assistants: [{ ...idleAssistant, activity: "idle" }],
      removed_assistant_ids: [],
    } as unknown as KernelEventRecord)
    await settle()
    stopAssistants()
    stopAgents()
    assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "idle")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle")
  } finally {
    if (releaseOldRead) (releaseOldRead as (value: unknown) => void)(reply(idleRoomSnap("v1", 1_000, false)))
    await settle()
    await navigator.close()
  }
})

test("row 2448: accepted working hold clears on prompt refusal, offline machine, and a newer post-accept snapshot where the turn already ended", async () => {
  const directory = new FakeDirectory()
  directory.entries = [entry("k1")]
  const links = new Map<string, FakeLink[]>()
  const clock = virtualClock()
  const navigator = startNavigator({
    directory,
    openKernelLink: (id: KernelId) => {
      const link = new FakeLink(id)
      links.set(id, [...(links.get(id) ?? []), link])
      return link
    },
    schedule: clock.schedule,
    now: clock.now,
    retryDelaysMs: [2_000],
    jitter: delay => delay,
  })
  const idleAssistant = {
    assistant_id: "asst-1",
    name: "Assistant",
    provider: "claude",
    model: null,
    account_profile: "default",
    effort: null,
    is_default: true,
    default_since_ms: 1,
    thread: { session_id: "hidden-room-1", agent_id: "asst-agent-1" },
    machine_alias: "k1",
    activity: "idle" as const,
    created_at_ms: 1,
  }
  let refuseSubmit = false
  let generatedAtMs = 1_000
  try {
    await settle()
    const link = links.get("k1")!.at(-1)!
    link.answer = request => {
      if ("GetRoomListSnapshot" in request) {
        return reply({
          ...snapshot([{ id: "r1", agents: [{ id: "a1", alias: "alpha", working: false }] }]),
          generated_at_ms: generatedAtMs,
          assistants: [idleAssistant],
        })
      }
      if ("AttachSessionView" in request) {
        const sessionId = (request.AttachSessionView as { session_id: string }).session_id
        return { SessionViewAttached: { attachment: { id: `att-${sessionId}`, session_id: sessionId } } }
      }
      if ("SubmitPrompt" in request) {
        if (refuseSubmit) return kernelRefusal("Refused")
        const sessionId = (request.SubmitPrompt as { session_id: string }).session_id
        return { PromptSubmitted: { session_id: sessionId, outcome: { Started: { prompt: { id: `p-${sessionId}` } } } } }
      }
      return {}
    }
    link.setStatus({ state: "ready", protocol: 1040 })
    await settle()

    // 1. Refused prompt clears immediately without creating an accepted hold.
    refuseSubmit = true
    await assert.rejects(
      navigator.prompts.submit(
        { kind: "agent", source: "explicit", agent: { kernelId: kernelId("k1"), sessionId: "hidden-room-1", agentId: "asst-agent-1" } },
        "Refused prompt",
        [],
      ),
    )
    await settle()
    assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "idle")

    // 2. Fast turn already ended before a newer full GetRoomListSnapshot (started AFTER acceptance) returns idle.
    refuseSubmit = false
    await navigator.prompts.submit(
      { kind: "agent", source: "explicit", agent: { kernelId: kernelId("k1"), sessionId: "hidden-room-1", agentId: "asst-agent-1" } },
      "Fast assistant turn",
      [],
    )
    await navigator.prompts.submit(
      { kind: "agent", source: "explicit", agent: { kernelId: kernelId("k1"), sessionId: "r1", agentId: "a1" } },
      "Fast room agent turn",
      [],
    )
    await settle()
    assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "working")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "working")

    generatedAtMs = 2_000
    link.emit({ event: "room_list_changed" } as KernelEventRecord)
    await clock.advance(inventoryReadGapMs)
    await settle()
    assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "idle")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle")

    // 3. Machine going offline clears accepted holds and does not revive them when it returns online.
    await navigator.prompts.submit(
      { kind: "agent", source: "explicit", agent: { kernelId: kernelId("k1"), sessionId: "hidden-room-1", agentId: "asst-agent-1" } },
      "Before offline assistant",
      [],
    )
    await navigator.prompts.submit(
      { kind: "agent", source: "explicit", agent: { kernelId: kernelId("k1"), sessionId: "r1", agentId: "a1" } },
      "Before offline agent",
      [],
    )
    await settle()
    assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "working")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "working")

    directory.entries = [entry("k1", { presence: "offline" })]
    directory.changed()
    link.setStatus({ state: "unreachable", reason: "offline" })
    // Advance past the reconnect grace window with retry attempts also unreachable so the machine settles to offline.
    for (let second = 0; second < 90; second++) {
      await clock.advance(1_000)
      const current = links.get("k1")!.at(-1)!
      if (current.status().state !== "unreachable") current.setStatus({ state: "unreachable", reason: "offline" })
    }
    await settle()
    assert.equal(kernelPresenceValue(navigator.kernels.get().byId[kernelId("k1")]!).state, "offline")
    assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "idle")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "unreachable")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.working, false)

    // Bringing the machine back online with the previous idle state must not resurrect the old pre-offline hold.
    directory.entries = [entry("k1", { presence: "online" })]
    directory.changed()
    await settle()
    const nextLink = links.get("k1")!.at(-1)!
    nextLink.answer = link.answer
    nextLink.setStatus({ state: "ready", protocol: 1040 })
    await settle()
    assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "idle")
    assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]?.status, "idle")
  } finally {
    await settle()
    await navigator.close()
  }
})
