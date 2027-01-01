// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelEventRecord, KernelId, KernelLink } from "../platform/kernel-link.js"
import { FilesRegistry } from "../files/registry.js"
import { agentsOfRoom } from "./agents-store.js"
import { connectivityLabel, kernelConnectivity, listedKernelIds } from "./kernels-store.js"
import { inventoryReadGapMs } from "./kernel-inventory-store.js"
import { desktopAppsResource, launchCatalogResource } from "../data/resources.js"
import { clearProviderRegistry, providerRegistryVersion, registeredProviders, setProviderRegistry, type ProviderRegistryEntry } from "../launch/provider-catalog.js"
import { rememberedStore } from "../data/test-support.js"
import type { DataStore } from "../data/store.js"
import { launchOf } from "./launch-store.js"
import { launchFreshMs, startNavigator, type Navigator } from "./navigator.js"
import { roomsOf } from "./rooms-store.js"
import { turnOnlyStop } from "../prompt/prompt-service.js"
import { entry, FakeDirectory, FakeLink, kernelId, kernelRefusal, manualTimers, reply, settle, snapshot } from "./test-support.js"
import { recordedKernelReply, recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"

function setup(entries = [entry("k1"), entry("k2")], extra: { now?: () => number; data?: DataStore } = {}) {
  const directory = new FakeDirectory()
  directory.entries = entries
  const links = new Map<string, FakeLink[]>()
  const timers = manualTimers()
  const open = (id: KernelId) => {
    const link = new FakeLink(id)
    links.set(id, [...(links.get(id) ?? []), link])
    return link
  }
  const clock = { at: 1_000_000 }
  const navigator = startNavigator({ directory, openKernelLink: open, schedule: timers.schedule, now: () => clock.at, retryDelaysMs: [10, 20, 30], jitter: delay => delay, ...extra })
  const latest = (id: string) => links.get(id)?.at(-1)
  /** Lets the shortest gap between two Room list reads pass, and runs the timers that were waiting for it. */
  const later = async (ms = inventoryReadGapMs) => { clock.at += ms; timers.fire(); await settle() }
  return { directory, links, timers, navigator, latest, later }
}

const label = (navigator: Navigator, id: string) => connectivityLabel(kernelConnectivity(navigator.kernels.get().byId[id]!))
const ready = (link: FakeLink | undefined) => link!.setStatus({ state: "ready", protocol: 572 })

test("a kernel whose every read is followed by a change that cannot be applied is read once per gap, not at once", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let finish!: (value: unknown) => void
  const gate = new Promise(resolve => { finish = resolve })
  let reads = 0
  link.answer = request => {
    if (!("GetRoomListSnapshot" in request)) return {}
    const reading = ++reads
    if (reading > 4) return gate
    queueMicrotask(() => link.emit({ event: "room_list_rows_changed" } as never))
    return reply(snapshot([{ id: `room-${reading}` }]))
  }
  ready(link)
  await settle()
  try {
    assert.equal(reads, 1, "the changes that follow wait for the gap between reads")
    assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms[0]?.id, "room-1")
    await later()
    assert.equal(reads, 2)
    assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).phase.state, "ready")
    assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms[0]?.id, "room-2")
  } finally {
    finish(reply(snapshot([{ id: "room-final" }])))
    await settle()
    await navigator.close()
  }
})

test("refreshing the directory resolves after the read that lists a kernel added while another read was running", async () => {
  const { directory, navigator } = setup([entry("k1")])
  await settle()
  let finish!: () => void
  const gate = new Promise<void>(resolve => { finish = resolve })
  const list = directory.list.bind(directory)
  directory.list = async () => { await gate; return list() }
  directory.entries = [entry("k1"), entry("k3")]
  directory.changed()
  let refreshed = false
  const refreshing = navigator.refreshDirectory().then(() => { refreshed = true })
  await settle()
  assert.ok(!refreshed && !navigator.kernels.get().byId.k3, "the read is still running")
  finish()
  await refreshing
  assert.ok(navigator.kernels.get().byId.k3, "the added kernel is listed when the refresh resolves")
})

test("every kernel that may be reachable gets its own link, and an offline one gets none", async () => {
  const { navigator, links } = setup([entry("k1"), entry("k2", { presence: "offline" }), entry("k3", { presence: "unknown" })])
  await settle()
  assert.deepEqual([...links.keys()].sort(), ["k1", "k3"])
  assert.equal(label(navigator, "k2"), "Offline")
  assert.equal(label(navigator, "k1"), "Connecting…")
  assert.equal(navigator.directoryPhase.get().state, "ready")
  await navigator.close()
})

test("when a link is ready the Rooms are read from the kernel's snapshot and the Room list is watched", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = () => reply(snapshot([{ id: "r1", alias: "Release", agents: [{ id: "a1", unread: true }] }]))
  ready(link)
  await settle()
  assert.deepEqual(link.requests, [{ ListRemoteMachines: null }, { GetRoomListSnapshot: null }])
  assert.equal(link.watched, 1)
  assert.equal(label(navigator, "k1"), "Connected")
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms[0]!.title, "Release")
  assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]!.unread, true)
  await navigator.close()
})

test("a kernel's announcement that its stream has a gap reads the snapshot again", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let rooms = [{ id: "r1" }]
  link.answer = () => reply(snapshot(rooms))
  ready(link)
  await settle()
  rooms = [{ id: "r1" }, { id: "r2" }]
  link.emit({ event: "something_else" })
  await settle()
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.length, 1)
  link.emit({ event: "room_list_changed" })
  await settle()
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.length, 1, "relay, machine and account changes are not in the Room list")
  link.emit({ event: "replay_gap" })
  await settle()
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.length, 1, "the list was read a moment ago: the next read waits for the gap")
  await later()
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.length, 2)
  await navigator.close()
})

const rowsChanged = (sessions: ReturnType<typeof snapshot>["sessions"], extra: Record<string, unknown> = {}): KernelEventRecord => ({ event: "room_list_rows_changed", inventory_version: "v2", structural_version: "s2", activity_revision: "a2", schema_version: 14, sessions, removed_session_ids: [], projects: [], removed_project_ids: [], ...extra } as unknown as KernelEventRecord)
const snapshotReads = (link: { requests: unknown[] }) => link.requests.filter(request => "GetRoomListSnapshot" in (request as object)).length
const titles = (navigator: Navigator) => roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.map(room => room.title).sort()

test("UX-REQUEST-STORM a Room created, renamed and removed arrives as rows and the Room list follows without a read", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = () => reply(snapshot([{ id: "r1", alias: "One" }]))
  ready(link)
  await settle()
  link.emit(rowsChanged(snapshot([{ id: "r2", alias: "Two" }]).sessions)); await settle()
  assert.deepEqual(titles(navigator), ["One", "Two"])
  link.emit(rowsChanged(snapshot([{ id: "r1", alias: "Uno" }]).sessions)); await settle()
  assert.deepEqual(titles(navigator), ["Two", "Uno"])
  link.emit(rowsChanged([], { removed_session_ids: ["r2"] })); await settle()
  assert.deepEqual(titles(navigator), ["Uno"])
  assert.equal(snapshotReads(link), 1)
  await navigator.close()
})

test("UX-REQUEST-STORM a rows event that cannot be applied reads the list", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let rooms = [{ id: "r1", alias: "One" }]
  link.answer = () => reply(snapshot(rooms))
  ready(link)
  await settle()
  rooms = [{ id: "r1", alias: "One" }, { id: "r2", alias: "Two" }]
  link.emit({ event: "room_list_rows_changed" } as KernelEventRecord); await later()
  assert.deepEqual(titles(navigator), ["One", "Two"])
  assert.equal(snapshotReads(link), 2)
  await navigator.close()
})

test("UX-REQUEST-STORM a rows event that arrives while the list is being read reads it again once, after the gap", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let release = () => {}
  let rooms = [{ id: "r1", alias: "One" }]
  link.answer = () => new Promise(resolve => { const answer = reply(snapshot(rooms)); release = () => resolve(answer) })
  ready(link)
  await settle()
  rooms = [{ id: "r1", alias: "One" }, { id: "r2", alias: "Two" }]
  link.emit(rowsChanged(snapshot(rooms).sessions)); link.emit(rowsChanged(snapshot(rooms).sessions)); await settle()
  release(); await settle()
  assert.equal(snapshotReads(link), 1, "the second read waits for the gap")
  await later(); release(); await settle()
  assert.deepEqual(titles(navigator), ["One", "Two"])
  assert.equal(snapshotReads(link), 2)
  await navigator.close()
})

test("UX-REQUEST-STORM a rename, end, delete or pin the kernel confirms changes the list from its reply without a read", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = request => {
    if ("AliasSession" in request) return { SessionAliased: { session: { id: "r1", alias: "Uno", status: "Active" } } }
    if ("EndSession" in request) return { SessionEnded: { session: { id: "r2", alias: "Two", status: "Ended" } } }
    if ("DeleteSession" in request) return { SessionDeleted: { session: { id: "r3", alias: "Three", status: "Active" } } }
    if ("SetProjectPinned" in request) return { ProjectPinned: { project: { id: "p1", name: "Main", status: "active", pinned: true } } }
    return reply(snapshot([{ id: "r1", alias: "One" }, { id: "r2", alias: "Two" }, { id: "r3", alias: "Three" }]))
  }
  ready(link)
  await settle()
  assert.deepEqual(await navigator.changeRoom(kernelId("k1"), "r1", { kind: "rename", alias: "Uno" }), { changed: true })
  assert.deepEqual(titles(navigator), ["Three", "Two", "Uno"])
  await navigator.changeRoom(kernelId("k1"), "r2", { kind: "archive" })
  await navigator.changeRoom(kernelId("k1"), "r3", { kind: "delete" })
  assert.deepEqual(titles(navigator), ["Uno"])
  await navigator.pinProject(kernelId("k1"), "p1", true)
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).projects[0]!.pinned, true)
  assert.equal(snapshotReads(link), 1)
  await navigator.close()
})

test("unread clears only when the kernel's own snapshot says so", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let unread = true
  link.answer = request => "AcknowledgeAgentOutputSeen" in request ? (unread = false, {}) : reply(snapshot([{ id: "r1", agents: [{ id: "a1", unread }] }]))
  ready(link)
  await settle()
  assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]!.unread, true)
  const result = await navigator.acknowledgeAgentOutputSeen(kernelId("k1"), "r1", "a1")
  assert.deepEqual(result, { acknowledged: true })
  assert.deepEqual(link.requests.filter(request => "AcknowledgeAgentOutputSeen" in request), [{ AcknowledgeAgentOutputSeen: { session_id: "r1", agent_id: "a1" } }])
  assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]!.unread, true, "a watched list changes when the kernel announces the row, not by a read")
  assert.equal(snapshotReads(link), 1)
  link.emit(rowsChanged(snapshot([{ id: "r1", agents: [{ id: "a1", unread }] }]).sessions)); await settle()
  assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]!.unread, false)
  await navigator.close()
})

test("a refused acknowledgement leaves the unread mark where the kernel has it", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = request => "AcknowledgeAgentOutputSeen" in request ? new Error("agent not found") : reply(snapshot([{ id: "r1", agents: [{ id: "a1", unread: true }] }]))
  ready(link)
  await settle()
  const result = await navigator.acknowledgeAgentOutputSeen(kernelId("k1"), "r1", "a1")
  assert.deepEqual(result, { acknowledged: false, reason: "agent not found" })
  assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]!.unread, true)
  assert.deepEqual(await navigator.acknowledgeAgentOutputSeen(kernelId("nobody"), "r1", "a1"), { acknowledged: false, reason: "The machine is not connected." })
  await navigator.close()
})

test("pinning a Project is confirmed by the kernel and the Project list is read again", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let pinned = false
  let confirm = true
  link.answer = request => {
    if ("SetProjectPinned" in request) { if (confirm) pinned = (request.SetProjectPinned as { pinned: boolean }).pinned; return confirm ? { ProjectPinned: {} } : { Unexpected: {} } }
    return reply(snapshot([{ id: "r1" }], [{ id: "p1", name: "Main", pinned }]))
  }
  ready(link)
  await settle()
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).projects[0]!.pinned, false)
  assert.deepEqual(await navigator.pinProject(kernelId("k1"), "p1", true), { changed: true })
  assert.deepEqual(link.requests.filter(request => "SetProjectPinned" in request), [{ SetProjectPinned: { project_id: "p1", pinned: true } }])
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).projects[0]!.pinned, true)
  confirm = false
  assert.deepEqual(await navigator.pinProject(kernelId("k1"), "p1", false), { changed: false, reason: "The machine did not confirm the change. Try again." })
  assert.deepEqual(await navigator.pinProject(kernelId("nobody"), "p1", false), { changed: false, reason: "The machine is not connected." })
  await navigator.close()
})

test("renaming, archiving and deleting a Room are confirmed by the kernel and the list is read again", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let title: string | null = "old"
  let listed = true
  link.answer = request => {
    if ("AliasSession" in request) { title = (request.AliasSession as { alias: string }).alias; return { SessionAliased: {} } }
    if ("EndSession" in request) { listed = false; return { SessionEnded: {} } }
    if ("DeleteSession" in request) return { Unexpected: {} }
    return reply(snapshot(listed ? [{ id: "r1", alias: title ?? undefined }] : []))
  }
  ready(link)
  await settle()
  assert.deepEqual(await navigator.changeRoom(kernelId("k1"), "r1", { kind: "rename", alias: "new" }), { changed: true })
  assert.deepEqual(link.requests.filter(request => "AliasSession" in request), [{ AliasSession: { session_id: "r1", alias: "new" } }])
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms[0]!.title, "new")
  assert.deepEqual(await navigator.changeRoom(kernelId("k1"), "r1", { kind: "delete" }), { changed: false, reason: "The machine did not confirm the change. Try again." })
  assert.deepEqual(await navigator.changeRoom(kernelId("k1"), "r1", { kind: "archive" }), { changed: true })
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.length, 0)
  assert.deepEqual(await navigator.changeRoom(kernelId("nobody"), "r1", { kind: "archive" }), { changed: false, reason: "The machine is not connected." })
  await navigator.close()
})

test("an unreachable kernel is opened again after a growing pause and the pause resets once it connects", async () => {
  const { navigator, links, timers, latest } = setup([entry("k1")])
  await settle()
  latest("k1")!.answer = () => reply(snapshot([]))
  latest("k1")!.setStatus({ state: "unreachable", reason: "refused" })
  assert.equal(label(navigator, "k1"), "Connecting…")
  assert.deepEqual(timers.delays().filter(delay => delay !== 1_000), [10])
  timers.fire()
  assert.equal(links.get("k1")!.length, 2)
  assert.equal(links.get("k1")![0]!.closed, true, "the failed link is closed")
  latest("k1")!.setStatus({ state: "unreachable", reason: "refused" })
  assert.deepEqual(timers.delays().filter(delay => delay !== 1_000), [20])
  timers.fire()
  latest("k1")!.answer = () => reply(snapshot([]))
  ready(latest("k1"))
  await settle()
  assert.equal(label(navigator, "k1"), "Connected")
  latest("k1")!.setStatus({ state: "unreachable", reason: "gone" })
  assert.deepEqual(timers.delays().filter(delay => delay !== 1_000), [10], "a kernel that connected starts the pauses again")
  await navigator.close()
})

test("a kernel that was stalled while its Prompt bar was waiting is opened again and reads the launch data without being asked again", async () => {
  const { navigator, links, timers, latest } = setup([entry("k1")])
  await settle()
  const answer = (request: Parameters<FakeLink["answer"]>[0]) => "GetUserConfig" in request ? { UserConfig: { config: { providers: { default: "codex", model: "gpt-0-demo", effort: "low" } } } } : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  latest("k1")!.answer = answer
  navigator.warmLaunch(kernelId("k1"))
  latest("k1")!.setStatus({ state: "unreachable", reason: "kernel request timed out" })
  timers.fire()
  assert.equal(links.get("k1")!.length, 2, "the stalled link is replaced")
  latest("k1")!.answer = answer
  ready(latest("k1"))
  await settle()
  assert.equal(latest("k1")!.requests.some(request => "GetUserConfig" in request), true, "the new link reads the defaults without another warmLaunch")
  assert.equal(launchOf(navigator.launch.get(), kernelId("k1")).defaults?.model, "gpt-0-demo")
  await navigator.close()
})

test("a Room list read the stalled kernel never answers is given up after a bound and read again, so the list and the launch place arrive", async () => {
  const { navigator, timers, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let silent = true
  link.answer = request => "GetRoomListSnapshot" in request ? (silent ? new Promise<never>(() => {}) : reply({ ...snapshot([{ id: "r1", alias: "One" }]), launch_target: { workspace_id: "w1", worktree_id: "t1" } })) : {}
  ready(link)
  await settle()
  assert.equal(launchOf(navigator.launch.get(), kernelId("k1")).target, null)
  silent = false
  for (let step = 0; step < 4 && launchOf(navigator.launch.get(), kernelId("k1")).target === null; step++) { timers.fire(); await settle() }
  assert.equal(launchOf(navigator.launch.get(), kernelId("k1")).target?.workspace_id, "w1", "the read nobody answered does not hold the list for good")
  assert.deepEqual(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.map(room => room.title), ["One"])
  await navigator.close()
})

test("a kernel that went offline in a stall is listed and opened again within seconds of its return, not at the next slow directory poll", async () => {
  const { virtualClock } = await import("./test-support.js")
  const clock = virtualClock()
  const directory = new FakeDirectory(); directory.entries = [entry("a")]
  const links: FakeLink[] = []
  const navigator = startNavigator({ directory, openKernelLink: id => { const link = new FakeLink(id); link.answer = () => reply(snapshot([])); links.push(link); return link }, now: clock.now, schedule: clock.schedule, jitter: delay => delay })
  try {
    await clock.advance(100)
    ready(links.at(-1))
    await clock.advance(100)
    links.at(-1)!.setStatus({ state: "unreachable", reason: "target daemon is not connected to relay" })
    directory.entries = [entry("a", { presence: "offline" })]
    directory.changed()
    for (let second = 0; second < 90; second++) {
      await clock.advance(1_000)
      if (links.at(-1)!.status().state !== "unreachable") links.at(-1)!.setStatus({ state: "unreachable", reason: "target daemon is not connected to relay" })
    }
    assert.equal(label(navigator, "a"), "Offline")
    const opened = links.length
    directory.entries = [entry("a")]
    await clock.advance(12_000)
    assert.ok(links.length > opened, "the directory is read soon enough to see the kernel back and open its link")
    ready(links.at(-1))
    await clock.advance(100)
    assert.equal(label(navigator, "a"), "Connected")
  } finally { await navigator.close() }
})

test("a kernel the directory keeps calling online is reached again within seconds of its return from a 45 s stall, without a new heartbeat", async () => {
  const { virtualClock } = await import("./test-support.js")
  const clock = virtualClock()
  const directory = new FakeDirectory(); directory.entries = [entry("a", { lastSeenAt: 1 })]
  const links: FakeLink[] = []
  const navigator = startNavigator({ directory, openKernelLink: id => { const link = new FakeLink(id); link.answer = () => reply(snapshot([])); links.push(link); return link }, now: clock.now, schedule: clock.schedule, jitter: delay => delay })
  const stallEndsAt = clock.now() + 45_000
  try {
    await clock.advance(100)
    ready(links.at(-1))
    await clock.advance(100)
    let seen = links.length
    const stalled = () => clock.now() < stallEndsAt
    links.at(-1)!.setStatus({ state: "unreachable", reason: "kernel request timed out" })
    for (let second = 0; second < 55; second++) {
      await clock.advance(1_000)
      while (seen < links.length) { const link = links[seen++]!; if (stalled()) link.setStatus({ state: "unreachable", reason: "kernel request timed out" }); else ready(link) }
    }
    await clock.advance(100)
    assert.equal(label(navigator, "a"), "Connected", "the kernel answers again and the directory never said otherwise, so it is reached again without a new heartbeat")
  } finally { await navigator.close() }
})

test("a kernel Cloud calls offline in a stall stays chosen with its last values for a minute, then leaves the choosers", async () => {
  const { virtualClock } = await import("./test-support.js")
  const clock = virtualClock()
  const directory = new FakeDirectory(); directory.entries = [entry("a")]
  const links: FakeLink[] = []
  const navigator = startNavigator({ directory, openKernelLink: id => { const link = new FakeLink(id); link.answer = () => reply(snapshot([])); links.push(link); return link }, now: clock.now, schedule: clock.schedule, jitter: delay => delay })
  try {
    await clock.advance(100)
    ready(links.at(-1))
    await clock.advance(100)
    let seen = links.length
    links.at(-1)!.setStatus({ state: "unreachable", reason: "kernel request timed out" })
    directory.entries = [entry("a", { presence: "offline" })]
    directory.changed()
    const listed = () => listedKernelIds(navigator.kernels.get()).length
    for (let second = 1; second <= 80; second++) {
      await clock.advance(1_000)
      while (seen < links.length) links[seen++]!.setStatus({ state: "unreachable", reason: "kernel request timed out" })
      if (second === 40) assert.equal(listed(), 1, `still chosen 40 s after the link dropped (${label(navigator, "a")})`)
      if (second === 55) assert.equal(listed(), 1, `still chosen 55 s after the link dropped (${label(navigator, "a")})`)
    }
    assert.equal(label(navigator, "a"), "Offline", "a kernel that stays away leaves the choosers after the bound")
    assert.equal(listed(), 0)
  } finally { await navigator.close() }
})

test("a kernel back 40 s after its link dropped is reached again within seconds, while it was still chosen", async () => {
  const { virtualClock } = await import("./test-support.js")
  const clock = virtualClock()
  const directory = new FakeDirectory(); directory.entries = [entry("a")]
  const links: FakeLink[] = []
  const navigator = startNavigator({ directory, openKernelLink: id => { const link = new FakeLink(id); link.answer = () => reply(snapshot([])); links.push(link); return link }, now: clock.now, schedule: clock.schedule, jitter: delay => delay })
  try {
    await clock.advance(100)
    ready(links.at(-1))
    await clock.advance(100)
    const backAt = clock.now() + 40_000
    let seen = links.length
    links.at(-1)!.setStatus({ state: "unreachable", reason: "kernel request timed out" })
    directory.entries = [entry("a", { presence: "offline" })]
    directory.changed()
    for (let second = 1; second <= 50; second++) {
      await clock.advance(1_000)
      while (seen < links.length) { const link = links[seen++]!; if (clock.now() < backAt) link.setStatus({ state: "unreachable", reason: "kernel request timed out" }); else ready(link) }
      if (second === 25) directory.entries = [entry("a")]
    }
    assert.equal(label(navigator, "a"), "Connected")
  } finally { await navigator.close() }
})

test("a connection lost and regained reads the Rooms again and keeps the old list while it is lost", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let rooms = [{ id: "r1" }]
  link.answer = () => reply(snapshot(rooms))
  ready(link)
  await settle()
  link.setStatus({ state: "reconnecting", reason: "lost" })
  assert.equal(label(navigator, "k1"), "Reconnecting…")
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.length, 1)
  rooms = [{ id: "r1" }, { id: "r2" }]
  ready(link)
  await later()
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.length, 2)
  assert.equal(link.watched, 1, "the transport renews the watch; the Navigator asks once per link")
  await navigator.close()
})

test("the control plane taking a kernel offline closes its link, and bringing it back opens a new one", async () => {
  const { navigator, directory, links, latest } = setup([entry("k1")])
  await settle()
  latest("k1")!.answer = () => reply(snapshot([{ id: "r1" }]))
  ready(latest("k1"))
  await settle()
  directory.entries = [entry("k1", { presence: "offline" })]
  directory.changed()
  await settle()
  assert.equal(label(navigator, "k1"), "Connected")
  assert.equal(links.get("k1")![0]!.closed, false)
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.length, 1, "the last Rooms stay listed while the kernel is offline")
  directory.entries = [entry("k1")]
  directory.changed()
  await settle()
  assert.equal(links.get("k1")!.length, 1)
  assert.equal(label(navigator, "k1"), "Connected")
  await navigator.close()
})

test("a kernel the control plane no longer lists is closed and forgotten", async () => {
  const { navigator, directory, links, latest } = setup([entry("k1"), entry("k2")])
  await settle()
  latest("k2")!.answer = () => reply(snapshot([{ id: "r1" }]))
  ready(latest("k2"))
  await settle()
  directory.entries = [entry("k1")]
  directory.changed()
  await settle()
  assert.equal(links.get("k2")![0]!.closed, true)
  assert.deepEqual(navigator.kernels.get().order, ["k1"])
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k2")).rooms.length, 0)
  await navigator.close()
})

test("a kernel list that cannot be read is retried and says why", async () => {
  const directory = new FakeDirectory()
  directory.failure = new Error("sign in again")
  const timers = manualTimers()
  const navigator = startNavigator({ directory, openKernelLink: id => new FakeLink(id), schedule: timers.schedule, retryDelaysMs: [10], jitter: delay => delay })
  await settle()
  assert.deepEqual(navigator.directoryPhase.get(), { state: "failed", reason: "sign in again" })
  directory.failure = null
  directory.entries = [entry("k1")]
  timers.fire()
  await settle()
  assert.equal(navigator.directoryPhase.get().state, "ready")
  assert.deepEqual(navigator.kernels.get().order, ["k1"])
  await navigator.close()
})

test("a snapshot the terminal cannot read marks the Room list failed and keeps the last one", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = () => reply(snapshot([{ id: "r1" }]))
  ready(link)
  await settle()
  link.answer = () => ({ RoomListSnapshot: { snapshot: { schema_version: 99, sessions: [] } } })
  link.emit({ event: "replay_gap" })
  await later()
  const listed = roomsOf(navigator.rooms.get(), kernelId("k1"))
  assert.equal(listed.phase.state, "failed")
  assert.match(listed.phase.state === "failed" ? listed.phase.reason : "", /protocol 780/)
  assert.equal(listed.rooms.length, 1)
  await navigator.close()
})

for (const [protocol, schema, withTotal] of [[636, 13, true], [520, 12, false]] as const) test(`a kernel at protocol ${protocol} lists its Projects and Rooms from its schema ${schema} snapshot`, async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  const old = snapshot([{ id: "r1", alias: "Release", project: "p1" }, { id: "r2", project: "p1" }])
  link.answer = () => reply({ ...old, schema_version: schema, ...(withTotal ? {} : { sessions_total: undefined }) })
  ready(link)
  await settle()
  const listed = roomsOf(navigator.rooms.get(), kernelId("k1"))
  assert.ok(listed.phase.state === "ready", `the Room list is ready, not ${JSON.stringify(listed.phase)}`)
  assert.deepEqual(listed.projects.map(project => project.id), ["p1"])
  assert.deepEqual(listed.rooms.map(room => room.id).sort(), ["r1", "r2"])
  await navigator.close()
})

test("a schema 13 kernel with more Rooms than one snapshot page is paged with the request it accepts", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  const first = snapshot([{ id: "r1", project: "p1" }])
  link.answer = request => {
    if ("GetRoomListSnapshot" in request) return reply({ ...first, schema_version: 13, sessions_total: 3, sessions_next_cursor: "after-r1" })
    const page = request.ListRoomListSessions as Record<string, unknown>
    const unknown = Object.keys(page).find(field => field !== "cursor" && field !== "limit")
    if (unknown) return new Error(`invalid_request: invalid relay request payload: unknown field \`${unknown}\`, expected \`cursor\` or \`limit\``)
    return { RoomListSessionsListed: { page: { sessions: snapshot([{ id: "r2", project: "p1" }, { id: "r3", project: "p1" }]).sessions, total: 3, next_cursor: null } } }
  }
  ready(link)
  await settle()
  const listed = roomsOf(navigator.rooms.get(), kernelId("k1"))
  assert.ok(listed.phase.state === "ready", `the Room list is ready, not ${JSON.stringify(listed.phase)}`)
  assert.deepEqual(listed.rooms.map(room => room.id).sort(), ["r1", "r2", "r3"])
  await navigator.close()
})

test("row 2994: over 100 Rooms page completely and survive chunked deltas without losing older Rooms or their agents", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  const allRooms = Array.from({ length: 120 }, (_, i) => ({
    id: `r-${String(i).padStart(3, "0")}`,
    alias: `Room ${i}`,
    agents: [{ id: `a-${i}`, alias: `agent-${i}` }],
  }))
  const full = snapshot(allRooms)
  link.answer = request => {
    if ("GetRoomListSnapshot" in request) {
      return reply({
        ...full,
        inventory_version: "v1",
        sessions: full.sessions.slice(0, 100),
        sessions_total: 120,
        sessions_next_cursor: "p2",
      })
    }
    if ("ListRoomListSessions" in request) {
      return {
        RoomListSessionsListed: {
          page: { sessions: full.sessions.slice(100), total: 120, next_cursor: null },
        },
      }
    }
    return {}
  }
  ready(link)
  await settle()
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.length, 120)
  assert.equal(navigator.agents.get()[kernelId("k1")]?.["r-115"]?.[0]?.id, "a-115")

  // Two chunked room_list_rows_changed events sharing one inventory_version:
  // chunk 1 adds r-120 and removes only truly deleted r-119; chunk 2 renames older Room r-115.
  link.emit(rowsChanged(
    snapshot([{ id: "r-120", alias: "Room 120", agents: [{ id: "a-120", alias: "agent-120" }] }]).sessions,
    { sessions_total: 120, sessions_next_cursor: null, removed_session_ids: ["r-119"] },
  ))
  link.emit(rowsChanged(
    snapshot([{ id: "r-115", alias: "Room 115 renamed", agents: [{ id: "a-115", alias: "agent-115" }] }]).sessions,
    { sessions_total: 120, sessions_next_cursor: null },
  ))
  await settle()
  const after = roomsOf(navigator.rooms.get(), kernelId("k1")).rooms
  assert.equal(after.length, 120, "all 120 live Rooms stay present")
  assert.equal(after.some(room => room.id === "r-119"), false, "truly deleted Room is removed")
  assert.equal(after.find(room => room.id === "r-115")?.title, "Room 115 renamed", "chunk 2 updates older Room")
  assert.equal(after.some(room => room.id === "r-120"), true, "new Room is added")
  assert.equal(navigator.agents.get()[kernelId("k1")]?.["r-115"]?.[0]?.id, "a-115")
  await navigator.close()
})

test("row 2994: omitting >16 KiB baseline rows still loads all Rooms on fresh connect, reconnect, and mid-paging mutations without older pages reverting newer rows", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!

  const makeRooms = (count: number, overrides: Readonly<Record<string, string>> = {}, omit = new Set<string>()) =>
    Array.from({ length: count }, (_, i) => {
      const id = `r-${String(i).padStart(3, "0")}`
      return omit.has(id) ? null : { id, alias: overrides[id] ?? `Room ${i}` }
    }).filter((row): row is { id: string; alias: string } => row !== null)

  let serverVersion = "v1"
  let serverRooms = snapshot(makeRooms(120))
  const gate: { release: (() => void) | null } = { release: null }
  const releaseGate = () => { const fn = gate.release; gate.release = null; assert.ok(fn, "page 2 should be in flight"); fn() }
  let blockNextPage2 = false
  let failPage2Once = false

  link.answer = async request => {
    if ("GetRoomListSnapshot" in request) {
      const snap = serverRooms
      const ver = serverVersion
      return reply({
        ...snap,
        inventory_version: ver,
        sessions: snap.sessions.slice(0, 100),
        sessions_total: snap.sessions.length,
        sessions_next_cursor: "p2",
      })
    }
    if ("ListRoomListSessions" in request) {
      const req = request.ListRoomListSessions as { inventory_version?: string }
      const snapAtStart = serverRooms
      const verAtStart = serverVersion
      if (blockNextPage2) {
        blockNextPage2 = false
        await new Promise<void>(resolve => { gate.release = resolve })
      }
      if (failPage2Once) {
        failPage2Once = false
        throw new Error("Session activity changed during listing. Read the session list again.")
      }
      if (req.inventory_version && req.inventory_version !== verAtStart) {
        throw new Error("Session activity changed during listing. Read the session list again.")
      }
      return {
        RoomListSessionsListed: {
          page: { sessions: snapAtStart.sessions.slice(100), total: snapAtStart.sessions.length, next_cursor: null },
        },
      }
    }
    return {}
  }

  // 1. Fresh connect: subscription omits >16 KiB baseline RoomListRowsChanged and emits only room_list_changed.
  ready(link)
  link.emit({ event: "room_list_changed", inventory_version: "v1" } as unknown as KernelEventRecord)
  await settle()
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.length, 120, "fresh connect loads all 120 Rooms")

  // 2. Lost line & reconnect: while offline r-118 is deleted, r-115 is renamed, r-120 is added;
  // reconnect emits transport_resumed + room_list_changed (no baseline rows event).
  serverVersion = "v2"
  serverRooms = snapshot([...makeRooms(120, { "r-115": "After Reconnect" }, new Set(["r-118"])), { id: "r-120", alias: "Room 120" }])
  link.emit({ event: "transport_resumed" } as KernelEventRecord)
  link.emit({ event: "room_list_changed", inventory_version: "v2" } as unknown as KernelEventRecord)
  await later()
  const afterReconnect = roomsOf(navigator.rooms.get(), kernelId("k1")).rooms
  assert.equal(afterReconnect.length, 120, "reconnect loads all 120 current Rooms")
  assert.equal(afterReconnect.some(r => r.id === "r-118"), false, "deleted Room stays gone after reconnect")
  assert.equal(afterReconnect.find(r => r.id === "r-115")?.title, "After Reconnect")
  assert.equal(afterReconnect.some(r => r.id === "r-120"), true)

  // 3. Ordering race A: page 1 + page 2 answer with v2, while a newer v3 rows event (deleting r-117 and
  // renaming r-115 -> "Newer v3") arrives before page 2's response lands. The earlier v2 page read must
  // NOT bring r-117 back or overwrite "Newer v3".
  blockNextPage2 = true
  link.emit({ event: "room_list_changed", inventory_version: "v2" } as unknown as KernelEventRecord)
  await later()
  assert.ok(gate.release, "page 2 should be in flight")
  serverVersion = "v3"
  serverRooms = snapshot([...makeRooms(120, { "r-115": "Newer v3" }, new Set(["r-118", "r-117"])), { id: "r-120", alias: "Room 120" }])
  link.emit(rowsChanged(
    snapshot([{ id: "r-115", alias: "Newer v3" }]).sessions,
    { inventory_version: "v3", sessions_total: 119, removed_session_ids: ["r-117"] },
  ))
  releaseGate()
  await settle()
  const afterRaceA = roomsOf(navigator.rooms.get(), kernelId("k1")).rooms
  assert.equal(afterRaceA.length, 119)
  assert.equal(afterRaceA.some(r => r.id === "r-117"), false, "earlier page read must not resurrect removed r-117")
  assert.equal(afterRaceA.find(r => r.id === "r-115")?.title, "Newer v3", "earlier page read must not overwrite newer row")

  // 4. Ordering race B: between page 1 (v3) and page 2, v4 arrives (r-115 -> "Mid v4") and then v5 happens
  // on the kernel (r-115 -> "Latest v5", r-116 deleted). Page 2 rejects with room_list_changed and retries at v5.
  // The stale v4 event queued during attempt 1 must NOT overwrite attempt 2's newer v5 snapshot.
  blockNextPage2 = true
  failPage2Once = true
  link.emit({ event: "room_list_changed", inventory_version: "v3" } as unknown as KernelEventRecord)
  await later()
  assert.ok(gate.release, "attempt 1 page 2 should be in flight")
  link.emit(rowsChanged(
    snapshot([{ id: "r-115", alias: "Mid v4" }]).sessions,
    { inventory_version: "v4", sessions_total: 119, removed_session_ids: [] },
  ))
  serverVersion = "v5"
  serverRooms = snapshot([...makeRooms(120, { "r-115": "Latest v5" }, new Set(["r-118", "r-117", "r-116"])), { id: "r-120", alias: "Room 120" }])
  releaseGate()
  await settle()
  const afterRaceB = roomsOf(navigator.rooms.get(), kernelId("k1")).rooms
  assert.equal(afterRaceB.length, 118)
  assert.equal(afterRaceB.some(r => r.id === "r-116"), false, "deleted Room r-116 stays removed after retry")
  assert.equal(afterRaceB.find(r => r.id === "r-115")?.title, "Latest v5", "stale v4 delta from attempt 1 must not overwrite attempt 2's newer v5 row")

  await navigator.close()
})

test("row 2994: one inventory_version split into three parts applies all three, replays idempotently, and survives a snapshot read between part one and two", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!

  const makeRooms = (overrides: Readonly<Record<string, string>> = {}, omit = new Set<string>(), extra: readonly { id: string; alias: string }[] = []) => [
    ...Array.from({ length: 120 }, (_, i) => {
      const id = `r-${String(i).padStart(3, "0")}`
      return omit.has(id) ? null : { id, alias: overrides[id] ?? `Room ${i}` }
    }).filter((row): row is { id: string; alias: string } => row !== null),
    ...extra,
  ]

  let serverVersion = "v1"
  let serverGeneratedAt = 100
  let serverRooms = snapshot(makeRooms())
  const readGate: { release: (() => void) | null } = { release: null }
  const releaseReadGate = () => { const fn = readGate.release; readGate.release = null; assert.ok(fn, "snapshot read should be in flight"); fn() }
  let holdSnapshotRead = false

  link.answer = async request => {
    if ("GetRoomListSnapshot" in request) {
      const snap = serverRooms
      const ver = serverVersion
      const gen = serverGeneratedAt
      if (holdSnapshotRead) {
        holdSnapshotRead = false
        await new Promise<void>(resolve => { readGate.release = resolve })
      }
      return reply({
        ...snap,
        inventory_version: ver,
        generated_at_ms: gen,
        sessions: snap.sessions.slice(0, 100),
        sessions_total: snap.sessions.length,
        sessions_next_cursor: "p2",
      })
    }
    if ("ListRoomListSessions" in request) {
      return {
        RoomListSessionsListed: {
          page: { sessions: serverRooms.sessions.slice(100), total: serverRooms.sessions.length, next_cursor: null },
        },
      }
    }
    return {}
  }

  ready(link)
  await settle()
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.length, 120)

  // 1. One inventory_version ("v2") arrives in three parts:
  //    part 1 adds r-120; part 2 removes r-119; part 3 renames r-115.
  const part1 = rowsChanged(
    snapshot([{ id: "r-120", alias: "Room 120" }]).sessions,
    { inventory_version: "v2", generated_at_ms: 200, sessions_total: 120, sessions_next_cursor: null },
  )
  const part2 = rowsChanged(
    [],
    { inventory_version: "v2", generated_at_ms: 200, sessions_total: 120, sessions_next_cursor: null, removed_session_ids: ["r-119"] },
  )
  const part3 = rowsChanged(
    snapshot([{ id: "r-115", alias: "Room 115 v2" }]).sessions,
    { inventory_version: "v2", generated_at_ms: 200, sessions_total: 120, sessions_next_cursor: null },
  )
  link.emit(part1)
  link.emit(part2)
  link.emit(part3)
  await settle()
  const afterThree = roomsOf(navigator.rooms.get(), kernelId("k1")).rooms
  assert.equal(afterThree.length, 120, "all three parts of v2 apply without dropping parts 2 or 3")
  assert.equal(afterThree.some(r => r.id === "r-120"), true, "part 1 applied")
  assert.equal(afterThree.some(r => r.id === "r-119"), false, "part 2 removal applied")
  assert.equal(afterThree.find(r => r.id === "r-115")?.title, "Room 115 v2", "part 3 rename applied")

  // 2. Replaying the exact same three parts once more changes nothing.
  const beforeReplay = afterThree.map(r => `${r.id}:${r.title}`).sort()
  link.emit(part1)
  link.emit(part2)
  link.emit(part3)
  await settle()
  const afterReplay = roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.map(r => `${r.id}:${r.title}`).sort()
  assert.deepEqual(afterReplay, beforeReplay, "replaying the same three parts changes nothing")

  // 3. A page that reads the list between part 1 and part 2 of "v3" still ends with every Room:
  //    server is at v3 (r-121 added, r-118 removed, r-114 renamed).
  serverVersion = "v3"
  serverGeneratedAt = 300
  serverRooms = snapshot(makeRooms(
    { "r-115": "Room 115 v2", "r-114": "Room 114 v3" },
    new Set(["r-119", "r-118"]),
    [{ id: "r-120", alias: "Room 120" }, { id: "r-121", alias: "Room 121" }],
  ))
  const v3Part1 = rowsChanged(
    snapshot([{ id: "r-121", alias: "Room 121" }]).sessions,
    { inventory_version: "v3", generated_at_ms: 300, sessions_total: 120, sessions_next_cursor: null },
  )
  const v3Part2 = rowsChanged(
    [],
    { inventory_version: "v3", generated_at_ms: 300, sessions_total: 120, sessions_next_cursor: null, removed_session_ids: ["r-118"] },
  )
  const v3Part3 = rowsChanged(
    snapshot([{ id: "r-114", alias: "Room 114 v3" }]).sessions,
    { inventory_version: "v3", generated_at_ms: 300, sessions_total: 120, sessions_next_cursor: null },
  )
  // Part 1 arrives; then a full snapshot read starts before part 2 & part 3 arrive.
  link.emit(v3Part1)
  holdSnapshotRead = true
  link.emit({ event: "room_list_changed", inventory_version: "v3" } as unknown as KernelEventRecord)
  await later()
  assert.ok(readGate.release, "snapshot read between part 1 and part 2 should be in flight")
  link.emit(v3Part2)
  link.emit(v3Part3)
  releaseReadGate()
  await settle()
  const afterMidRead = roomsOf(navigator.rooms.get(), kernelId("k1")).rooms
  assert.equal(afterMidRead.length, 120, "reading between part 1 and part 2 ends with all 120 Rooms")
  assert.equal(afterMidRead.some(r => r.id === "r-121"), true, "part 1 Room present")
  assert.equal(afterMidRead.some(r => r.id === "r-118"), false, "part 2 removed Room stays gone")
  assert.equal(afterMidRead.find(r => r.id === "r-114")?.title, "Room 114 v3", "part 3 renamed Room present")

  // Also cover the case where the read returns an EARLIER snapshot (v3) while v4 arrives in 3 parts during the read.
  const v4Part1 = rowsChanged(
    snapshot([{ id: "r-122", alias: "Room 122" }]).sessions,
    { inventory_version: "v4", generated_at_ms: 400, sessions_total: 120, sessions_next_cursor: null },
  )
  const v4Part2 = rowsChanged(
    [],
    { inventory_version: "v4", generated_at_ms: 400, sessions_total: 120, sessions_next_cursor: null, removed_session_ids: ["r-117"] },
  )
  const v4Part3 = rowsChanged(
    snapshot([{ id: "r-113", alias: "Room 113 v4" }]).sessions,
    { inventory_version: "v4", generated_at_ms: 400, sessions_total: 120, sessions_next_cursor: null },
  )
  holdSnapshotRead = true
  link.emit({ event: "room_list_changed", inventory_version: "v3" } as unknown as KernelEventRecord)
  await later()
  assert.ok(readGate.release, "v3 read should be in flight")
  link.emit(v4Part1)
  link.emit(v4Part2)
  link.emit(v4Part3)
  releaseReadGate()
  await settle()
  const afterV4 = roomsOf(navigator.rooms.get(), kernelId("k1")).rooms
  assert.equal(afterV4.length, 120, "all 3 parts of newer v4 replay cleanly onto earlier v3 read")
  assert.equal(afterV4.some(r => r.id === "r-122"), true, "v4 part 1 replayed")
  assert.equal(afterV4.some(r => r.id === "r-117"), false, "v4 part 2 removal replayed")
  assert.equal(afterV4.find(r => r.id === "r-113")?.title, "Room 113 v4", "v4 part 3 rename replayed")

  await navigator.close()
})

test("closing the Navigator closes every link and stops watching the directory", async () => {
  const { navigator, directory, links } = setup([entry("k1"), entry("k2")])
  await settle()
  await navigator.close()
  assert.ok([...links.values()].flat().every(link => link.closed))
  directory.entries = [entry("k1"), entry("k2"), entry("k3")]
  directory.changed()
  await settle()
  assert.equal(links.has("k3"), false)
})

for (const message of ["target daemon is not connected to relay", "Selected relay kernel target is not online; next: start or reconnect this kernel target, or choose another online target"]) {
  test(`a Room list keeps its snapshot and retries when the kernel goes away during subscription: ${message}`, async () => {
    const { navigator, latest, timers } = setup([entry("k1")])
    await settle()
    const link = latest("k1")!
    link.answer = () => reply(snapshot([{ id: "r1" }]))
    let failing = true, attempts = 0
    link.watchRoomList = async () => { attempts++; if (failing) throw new Error(message) }
    ready(link)
    await settle()
    const listed = () => roomsOf(navigator.rooms.get(), kernelId("k1"))
    assert.equal(listed().phase.state, "ready", "a restart is not a failed Room list")
    assert.deepEqual(listed().rooms.map(room => room.id), ["r1"])
    failing = false
    timers.fire()
    await settle()
    assert.equal(attempts, 2)
    assert.equal(listed().phase.state, "ready")
    await navigator.close()
  })
}

test("a Room-list subscription that fails is asked for again, and its failure stays visible until it works", async () => {
  const { navigator, latest, timers } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = () => reply(snapshot([{ id: "r1" }]))
  link.watchFails = true
  ready(link)
  await settle()
  const phase = () => roomsOf(navigator.rooms.get(), kernelId("k1")).phase
  const reason = () => { const current = phase(); return current.state === "failed" ? current.reason : "" }
  assert.equal(link.watched, 1)
  assert.equal(phase().state, "failed", "a good snapshot does not hide that changes are not announced")
  assert.match(reason(), /Room changes are not announced: subscription refused/)
  assert.deepEqual(timers.delays().filter(delay => delay !== 1_000), [10])
  link.watchFails = false
  timers.fire()
  await settle()
  assert.equal(link.watched, 2)
  assert.equal(phase().state, "ready")
  link.setStatus({ state: "ready", protocol: 572 })
  await settle()
  assert.equal(link.watched, 2, "once it works the Navigator asks only once per link")
  await navigator.close()
})

test("row 2368: a locked device pauses Room-list snapshot and watch retries until unlock", async () => {
  const { navigator, latest, timers } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let locked = true
  const lockError = () => Object.assign(new Error("This device is locked."), { code: "device_locked", kernelRefused: true })
  link.answer = request => {
    if ("GetRoomListSnapshot" in request && locked) return lockError()
    return reply(snapshot([{ id: "r1" }]))
  }
  link.watchRoomList = async () => { link.watched++; if (locked) throw lockError() }
  ready(link)
  await settle()
  const snapshotCalls = () => link.requests.filter(r => "GetRoomListSnapshot" in r).length
  assert.equal(snapshotCalls(), 1)
  assert.equal(link.watched, 1)
  timers.fire(); await settle()
  timers.fire(); await settle()
  assert.equal(snapshotCalls(), 1, "no GetRoomListSnapshot retries while locked")
  assert.equal(link.watched, 1, "no watchRoomList retries while locked")
  locked = false
  link.emit({ event: "transport_resumed", session_id: "__kernel_resources__", resumed_from_event_id: null, source: "device_unlocked" } as never)
  await settle()
  timers.fire(); await settle()
  assert.equal(link.watched, 2, "unlock resumes watchRoomList")
  assert.equal(snapshotCalls(), 2, "unlock reads a fresh Room list snapshot")
  assert.deepEqual(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.map(room => room.id), ["r1"])
  await navigator.close()
})

test("row 2368: unlock arriving while watchRoomList is in flight retries watchRoomList once the stale device_locked refusal settles", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let rejectWatch!: (error: Error) => void
  link.answer = () => reply(snapshot([{ id: "r1" }]))
  link.watchRoomList = () => {
    link.watched++
    if (link.watched === 1) return new Promise<void>((_, reject) => { rejectWatch = reject })
    return Promise.resolve()
  }
  ready(link)
  await settle()
  assert.equal(link.watched, 1)
  // Unlock arrives before the in-flight watchRoomList rejects with device_locked.
  link.emit({ event: "transport_resumed", session_id: "__kernel_resources__", resumed_from_event_id: null, source: "device_unlocked" } as never)
  rejectWatch(Object.assign(new Error("This device is locked."), { code: "device_locked", kernelRefused: true }))
  await settle()
  assert.equal(link.watched, 2, "in-flight unlock retries watchRoomList after the stale refusal settles")
  await navigator.close()
})

test("a Room-row activity change refreshes unread output even when structural inventory stays the same", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let unread = false
  link.answer = () => reply(snapshot([{ id: "r1", agents: [{ id: "a1", unread }] }]))
  ready(link)
  await settle()
  assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]!.unread, false)
  unread = true
  link.emit({ event: "room_list_rows_changed" })
  await later()
  assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]!.unread, true)
  assert.ok(!link.requests.some(request => "AcknowledgeAgentOutputSeen" in request))
  await navigator.close()
})

test("UX-RELAY-PER-VIEW the Navigator, Prompt bar, Room views and workflow views share one link per kernel", async () => {
  const { navigator, links } = setup([entry("k1")])
  await settle()
  const [shared] = links.get("k1")!
  const views = [navigator.openViewLink(kernelId("k1")), navigator.openViewLink(kernelId("k1"))]
  const rooms = [navigator.openRoom(kernelId("k1"), "r1"), navigator.openRoom(kernelId("k1"), "r2")]
  await navigator.prompts.queue({ kernelId: kernelId("k1"), sessionId: "r1", agentId: "a1" }).catch(() => [])
  assert.equal(links.get("k1")!.length, 1, "one link, so one relay token and one pair of sockets, for every view of the kernel")
  for (const view of views) await view.close()
  for (const room of rooms) await room.close()
  assert.equal(shared!.closed, false, "closing a view leaves the shared link open")
  await navigator.close()
  assert.equal(shared!.closed, true, "the link closes with its last holder")
})

test("UX-RELAY-PER-VIEW a Room opened on a connected kernel attaches at once on the existing link", async () => {
  const { navigator, links, latest } = setup([entry("k1")])
  await settle()
  latest("k1")!.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "att-1", session_id: "r1" }, state: { session: { id: "r1", agents: [] } } } } : reply(snapshot([]))
  ready(latest("k1"))
  await settle()
  const before = latest("k1")!.requests.length
  const room = navigator.openRoom(kernelId("k1"), "r1")
  await settle()
  assert.equal(links.get("k1")!.length, 1)
  assert.ok("AttachSessionView" in latest("k1")!.requests[before]!, "the Room's first request goes out on the link that is already connected")
  await room.close()
  await navigator.close()
})

test("UX-REQUEST-STORM the Prompt bar reads an agent's configuration from the open Room's state, and asks only when no Room is open", async () => {
  const { navigator, latest, timers } = setup([entry("k1")])
  await settle()
  const agent = { id: "a", provider: "codex", model: "gpt-0-demo", effort: "low", execution_mode_override: "plan", permission_level_override: "yolo" }
  latest("k1")!.answer = request => "AttachSessionView" in request
    ? { SessionViewAttached: { attachment: { id: "att-1", session_id: "r1" }, state: recordedSessionStateReply({ session: { id: "r1", agents: [agent] }, agent_activity: {} }), history: { SessionHistoryOutline: { agents: [] } } } }
    : "GetSessionState" in request ? recordedSessionStateReply({ session: { id: "r1", agents: [{ ...agent, model: "asked" }] } })
    : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  ready(latest("k1"))
  await settle()
  const asked = () => latest("k1")!.requests.filter(request => "GetSessionState" in request).length
  const target = { kernelId: kernelId("k1"), sessionId: "r1", agentId: "a" }
  assert.equal((await navigator.prompts.configuration(target)).model, "asked", "no Room is open")
  const room = navigator.openRoom(kernelId("k1"), "r1")
  await settle()
  const before = asked()
  assert.equal((await navigator.prompts.configuration(target)).model, "gpt-0-demo")
  assert.equal(asked(), before, "the open Room's state answers without a request")
  await room.close()
  assert.equal((await navigator.prompts.configuration(target, true)).model, "gpt-0-demo", "a closed Room kept for its grace time (W-R1) still answers: it is attached and hears the kernel's events")
  assert.equal(asked(), before)
  timers.fire()
  await settle()
  assert.equal((await navigator.prompts.configuration(target, true)).model, "asked", "once the grace time has passed, a closed Room's agent is asked again")
  await navigator.close()
})

test("LOAF-ONE-ATTACH a Room view and its Prompt bar share the Room's one attachment, and only a changed agent is announced", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const agent = { id: "a", provider: "codex", model: "gpt-0-demo", effort: "low", execution_mode_override: "plan", permission_level_override: "yolo" }
  const state = (model: string, revision: number) => ({ session: { id: "r1", agents: [{ ...agent, model }] }, agent_activity: { a: { status: "idle" } }, agent_activity_revision: revision })
  let attachments = 0
  latest("k1")!.answer = request => "AttachSessionView" in request
    ? { SessionViewAttached: { attachment: { id: `att-${++attachments}`, session_id: "r1" }, state: { SessionState: state("gpt-0-demo", 1) }, history: { SessionHistoryOutline: { agents: [] } } } }
    : "GetSessionState" in request ? { SessionState: state("asked", 1) }
    : "SubmitPrompt" in request ? { PromptSubmitted: { session_id: "r1", outcome: { Started: { prompt: { id: "p1" } } } } }
    : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  latest("k1")!.setStatus({ state: "ready", protocol: 1030 })
  await settle()
  const target = { kernelId: kernelId("k1"), sessionId: "r1", agentId: "a" }
  const room = navigator.openRoom(kernelId("k1"), "r1")
  // The Prompt bar asks while the Room view is still on its way to its attachment, as it does when a restored Room opens.
  const early = navigator.prompts.configuration(target)
  await settle()
  assert.equal(room.state.get().phase, "ready")
  assert.equal((await early).model, "gpt-0-demo")
  const changes: unknown[] = []
  navigator.prompts.configurationChanges.subscribe(() => changes.push(navigator.prompts.configurationChanges.get()))
  assert.equal((await navigator.prompts.configuration(target, true)).model, "gpt-0-demo", "the kernel's events keep the open Room's state current")
  await navigator.prompts.submit({ kind: "agent", source: "explicit", agent: target }, "hello", [])
  latest("k1")!.emit({ event: "session_snapshot", ...state("gpt-0-demo", 2) } as unknown as KernelEventRecord, { attachmentId: "att-1" })
  await settle()
  const sent = latest("k1")!.requests
  assert.equal(sent.filter(request => "AttachSessionView" in request).length, 1, "one attachment per Room")
  assert.equal(sent.filter(request => "GetSessionState" in request).length, 0, "the Room's state answers the Prompt bar")
  assert.equal((sent.find(request => "SubmitPrompt" in request)!.SubmitPrompt as { attachment_id: string }).attachment_id, "att-1")
  assert.deepEqual(changes, [], "a snapshot that leaves the agent as it was is no configuration change")
  latest("k1")!.emit({ event: "session_snapshot", ...state("gpt-0-demo-high", 3) } as unknown as KernelEventRecord, { attachmentId: "att-1" })
  await settle()
  assert.deepEqual(changes, [{ ...target }], "the changed agent is announced once")
  assert.equal(navigator.prompts.configurationSnapshot(target)?.model, "gpt-0-demo-high")
  await room.close()
  await navigator.close()
})

test("UX-RELAY-PER-VIEW a closed view's handlers leave the shared link, and a failed link is replaced for the next holder", async () => {
  const { navigator, links, latest } = setup([entry("k1")])
  await settle()
  const view = navigator.openViewLink(kernelId("k1"))
  let seen = 0
  view.onEvent(() => { seen++ })
  view.onStatus(() => { seen++ })
  await view.close()
  latest("k1")!.emit({ event: "terminal_output" })
  ready(latest("k1"))
  assert.equal(seen, 0, "a closed view hears nothing")
  await assert.rejects(view.send({ GetSessionState: { session_id: "r1" } }), /closed/)
  const holder = navigator.openViewLink(kernelId("k1"))
  latest("k1")!.setStatus({ state: "unreachable", reason: "refused" })
  const next = navigator.openViewLink(kernelId("k1"))
  assert.equal(links.get("k1")!.length, 2, "a link that cannot connect is not handed to a new holder")
  assert.equal(holder.status().state, "unreachable", "its holders still see why")
  await holder.close()
  await next.close()
  await navigator.close()
})

test("UX-RELAY-PER-VIEW an event a view's subscription carries reaches only that view on the shared link", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  let attachments = 0
  latest("k1")!.answer = request => "AttachSessionView" in request
    ? { SessionViewAttached: { attachment: { id: `att-${++attachments}`, session_id: "r1" }, state: recordedSessionStateReply({ session: { id: "r1", agents: [] }, agent_activity: {} }), history: { SessionHistoryOutline: { agents: [] } } } }
    : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  ready(latest("k1"))
  await settle()
  const [first, second] = [navigator.openRoom(kernelId("k1"), "r1"), navigator.openRoom(kernelId("k1"), "r1")]
  await settle()
  assert.deepEqual([first!.state.get().phase, second!.state.get().phase], ["ready", "ready"])
  latest("k1")!.emit({ event: "transport_closed", session_id: "r1", message: "subscription dropped" } as unknown as KernelEventRecord, { attachmentId: "att-1" })
  await settle()
  assert.deepEqual([first!.state.get().phase, second!.state.get().phase], ["offline", "ready"], "another view's lost subscription leaves this view alone")
  await first!.close()
  await second!.close()
  await navigator.close()
})

const chosen = { alias: "New", provider: "claude-p", model: "claude-haiku-5-5", effort: "high", accountProfile: "work", mode: "plan", permission: "required", project: { kind: "existing", project_id: "p2" }, workspaceId: "w1", worktree: { kind: "existing", path: "t1" } } as const

test("UX-NEW-ROOM-FIELDS Create sends exactly the choices it is given, in one request", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = request => "CreateSession" in request ? { SessionCreated: { session: { id: "r9", alias: "New" }, agent: { id: "a9", provider: "claude-p", model: "claude-haiku-5-5" } } } : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  ready(link)
  await settle()
  const before = link.requests.length
  const room = await navigator.prompts.createRoom(kernelId("k1"), chosen)
  assert.equal(room.sessionId, "r9")
  assert.deepEqual(room.listing.agents.map(agent => [agent.provider, agent.model, agent.effort, agent.mode, agent.permission]), [["claude-p", "claude-haiku-5-5", "high", "plan", "required"]], "the new Room shows what was chosen from its first frame")
  assert.deepEqual(link.requests.slice(before), [{ CreateSession: { workspace_id: "w1", worktree_id: "t1", alias: "New", agent_defaults: { provider: "claude-p", model: "claude-haiku-5-5", effort: "high", account_profile: "work", execution_mode: "plan", permission_level: "required" }, project_selection: { kind: "existing", project_id: "p2" } } }])
  await navigator.close()
})

test("UX-NEW-ROOM-FIELDS the default Project sends no selection, and a new worktree is made first", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = request => "CreateWorkspaceWorktree" in request ? { WorkspaceWorktreeCreated: { workspace_id: "w1", worktree: { path: "t-new" } } }
    : "CreateSession" in request ? { SessionCreated: { session: { id: "r9" }, agent: { id: "a9" } } } : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  ready(link)
  await settle()
  const before = link.requests.length
  await navigator.prompts.createRoom(kernelId("k1"), { ...chosen, project: { kind: "default" }, worktree: { kind: "create", from: "t1" } })
  const sent = link.requests.slice(before)
  assert.deepEqual(sent.map(request => Object.keys(request)[0]), ["CreateSession"], "the kernel creates the worktree as the Room's first setup step")
  const create = (sent[0] as { CreateSession: Record<string, unknown> }).CreateSession
  assert.equal(create.worktree_id, "t1", "the Room starts in the current checkout")
  assert.deepEqual(create.setup, { git_init: false, new_worktree: true, publish: false })
  assert.equal("project_selection" in create, false)
  await navigator.close()
})

test("the kernel says which name a new Room will get in a workspace", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = request => "SuggestSessionAlias" in request ? { SessionAliasSuggested: { workspace_id: (request.SuggestSessionAlias as { workspace_id: string }).workspace_id, alias: "w1-3" } } : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  ready(link); await settle()
  assert.equal(await navigator.prompts.roomName(kernelId("k1"), "/work/w1"), "w1-3")
  assert.deepEqual(link.requests.at(-1), { SuggestSessionAlias: { workspace_id: "/work/w1" } })
  link.answer = () => ({})
  await assert.rejects(navigator.prompts.roomName(kernelId("k1"), "/work/w1"), /did not suggest/)
  await navigator.close()
})

test("Create asks the kernel to initialize Git and publish as setup steps of the Room, and sends no setup when nothing is asked", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = request => "CreateSession" in request ? { SessionCreated: { session: { id: "r9" }, agent: { id: "a9" } } } : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  ready(link); await settle()
  const setupOf = async (options: Parameters<typeof navigator.prompts.createRoom>[1]) => {
    const before = link.requests.length
    await navigator.prompts.createRoom(kernelId("k1"), options)
    return (link.requests.slice(before).find(request => "CreateSession" in request) as { CreateSession: Record<string, unknown> }).CreateSession.setup
  }
  assert.deepEqual(await setupOf({ ...chosen, project: { kind: "default" }, initGit: true, publish: true }), { git_init: true, new_worktree: false, publish: true })
  assert.equal(await setupOf({ ...chosen, project: { kind: "default" } }), undefined)
  await navigator.close()
})

test("UX-ROOM-OPEN a Room opened from the Navigator starts from its listed summary while the kernel attaches it", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  latest("k1")!.answer = request => "GetRoomListSnapshot" in request ? reply(snapshot([{ id: "r1", alias: "Release", agents: [{ id: "a1", alias: "reviewer", working: true }] }])) : new Promise(() => {})
  ready(latest("k1"))
  await settle()
  const room = navigator.openRoom(kernelId("k1"), "r1")
  const state = room.state.get()
  assert.equal(state.phase, "loading")
  assert.equal(state.title, "Release")
  assert.deepEqual(state.agents.map(agent => [agent.id, agent.name, agent.provider, agent.status]), [["a1", "reviewer", "codex", "working"]])
  await room.close()
  await navigator.close()
})

test("a Room opened from its listed summary does not show a hidden agent until the machine answers", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const list = snapshot([{ id: "r1", alias: "Release", agents: [{ id: "a1", alias: "reviewer" }, { id: "a2", alias: "helper" }] }])
  const hide = (value: unknown): unknown => Array.isArray(value) ? value.map(hide) : value && typeof value === "object" ? { ...Object.fromEntries(Object.entries(value).map(([key, part]) => [key, hide(part)])), ...("id" in value && value.id === "a1" ? { hidden: true } : {}) } : value
  latest("k1")!.answer = request => "GetRoomListSnapshot" in request ? reply(hide(list) as typeof list) : new Promise(() => {})
  ready(latest("k1"))
  await settle()
  const room = navigator.openRoom(kernelId("k1"), "r1")
  assert.equal(room.state.get().phase, "loading")
  assert.deepEqual(room.state.get().agents.map(agent => [agent.name, agent.hidden]), [["reviewer", true], ["helper", false]])
  await room.close()
  await navigator.close()
})

test("UX-COLD-OPEN a Room restored before the Room list arrives shows the list's agents when it does, and the kernel's state wins after", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  let attach = (_value: unknown) => {}
  latest("k1")!.answer = request => "GetRoomListSnapshot" in request ? reply(snapshot([{ id: "r1", alias: "Release", agents: [{ id: "a1", alias: "reviewer" }] }])) : "AttachSessionView" in request ? new Promise(resolve => { attach = resolve }) : {}
  const room = navigator.openRoom(kernelId("k1"), "r1")
  assert.deepEqual(room.state.get().agents, [], "nothing is known yet")
  ready(latest("k1"))
  await settle()
  assert.equal(room.state.get().title, "Release")
  assert.deepEqual(room.state.get().agents.map(agent => agent.name), ["reviewer"])
  attach({ SessionViewAttached: { attachment: { id: "att-1", session_id: "r1" }, state: recordedSessionStateReply({ session: { id: "r1", alias: "Release", agents: [{ id: "a1", alias: "reviewer", provider: "codex", model: "gpt-0-demo" }, { id: "a2", alias: "helper", provider: "claude", model: "claude-haiku-5-5" }] }, agent_activity: {} }) } })
  await settle()
  latest("k1")!.emit({ event: "room_list_changed" })
  await settle()
  assert.deepEqual(room.state.get().agents.map(agent => agent.name), ["reviewer", "helper"], "a later Room list does not replace the kernel's state")
  await room.close()
  await navigator.close()
})

test("UX-NEW-ROOM-POPUP the kernel's launch defaults are read once its link is ready, and not again while fresh", async () => {
  let time = 1_000
  const { navigator, latest } = setup([entry("k1")], { now: () => time })
  await settle()
  const link = latest("k1")!
  link.answer = request => "GetUserConfig" in request ? { UserConfig: { config: { providers: { default: "claude", model: "claude-haiku-5-5", effort: "high" } } } } : "GetRoomListSnapshot" in request ? reply({ ...snapshot([]), launch_target: { workspace_id: "w1", worktree_id: "t1" } }) : {}
  navigator.warmLaunch(kernelId("k1"))
  assert.equal(link.requests.some(request => "GetUserConfig" in request), false, "nothing is asked before the link is ready")
  ready(link)
  await settle()
  navigator.warmLaunch(kernelId("k1"))
  navigator.warmLaunch(kernelId("k1"))
  await settle()
  assert.equal(link.requests.filter(request => "GetUserConfig" in request).length, 1)
  const launched = launchOf(navigator.launch.get(), kernelId("k1"))
  assert.deepEqual([launched.target, launched.defaults], [{ workspace_id: "w1", worktree_id: "t1" }, { provider: "claude", model: "claude-haiku-5-5", effort: "high" }])
  time += launchFreshMs + 1
  navigator.warmLaunch(kernelId("k1"))
  await settle()
  assert.equal(link.requests.filter(request => "GetUserConfig" in request).length, 2, "a stale read is repeated")
  await navigator.close()
})

test("UX-NEW-ROOM-POPUP remembered defaults show until the kernel answers, and the kernel's answer replaces them", async () => {
  const data = rememberedStore([{ kernel: entry("k1"), launch: { defaults: { provider: "codex", model: "gpt-0-demo", effort: "low" } } }])
  const { navigator, latest } = setup([entry("k1")], { data })
  assert.equal(launchOf(navigator.launch.get(), kernelId("k1")).defaults?.model, "gpt-0-demo", "the first state already has what the last page remembered")
  await settle()
  const link = latest("k1")!
  link.answer = request => "GetUserConfig" in request ? { UserConfig: { config: { providers: { default: "claude", model: "claude-haiku-5-5" } } } } : {}
  ready(link)
  navigator.warmLaunch(kernelId("k1"))
  await settle()
  assert.deepEqual(launchOf(navigator.launch.get(), kernelId("k1")).defaults, { provider: "claude", model: "claude-haiku-5-5", effort: null })
  const held = data.view(launchCatalogResource, kernelId("k1"), undefined)
  assert.ok(held.state === "data" && held.data.defaults?.provider === "claude", "what the kernel answered is remembered for the next page")
  await navigator.close()
})

test("WT-12 a view's request travels on the kernel's shared connection and an unconnected kernel says so", async () => {
  const { navigator, latest, links } = setup([entry("k1"), entry("k2", { presence: "offline" })])
  await settle()
  const link = latest("k1")!
  link.answer = request => "ListProviderAccountProfiles" in request ? { ProviderAccountProfilesListed: { profiles: [] } } : reply(snapshot([]))
  ready(link)
  await settle()
  assert.deepEqual(await navigator.requestKernel(kernelId("k1"), { ListProviderAccountProfiles: { provider: null } }), { ProviderAccountProfilesListed: { profiles: [] } })
  assert.equal(links.get("k1")!.length, 1, "no connection of its own")
  await assert.rejects(navigator.requestKernel(kernelId("k2"), { ListProviderAccountProfiles: { provider: null } }), /not connected/)
  await navigator.close()
})

const pinnedRoom = (navigator: Navigator, kernel: string) => roomsOf(navigator.rooms.get(), kernelId(kernel)).rooms[0]!.pinned
const pinnedProject = (navigator: Navigator, kernel: string) => roomsOf(navigator.rooms.get(), kernelId(kernel)).projects[0]!.pinned

/** The kernel holds its answer until the test lets it go, so the wait is visible. */
test("a Room star shows at the click, the kernel's reply settles it and nothing is read again", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let stored = false
  let release!: () => void
  const held = new Promise<void>(resolve => { release = resolve })
  const send = link.send.bind(link)
  link.send = (async (request: Record<string, unknown>) => { if ("SetRoomPinned" in request) await held; return send(request) }) as typeof link.send
  link.answer = request => {
    if ("SetRoomPinned" in request) { stored = (request.SetRoomPinned as { pinned: boolean }).pinned; return { RoomPinned: { session: { id: "r1", pinned: stored } } } }
    const snap = snapshot([{ id: "r1" }])
    return reply({ ...snap, sessions: snap.sessions.map(session => ({ ...session, pinned: stored })) })
  }
  ready(link)
  await settle()
  const reads = () => link.requests.filter(request => "GetRoomListSnapshot" in request).length
  const before = reads()
  const seen: unknown[] = []
  navigator.rooms.subscribe(() => seen.push(pinnedRoom(navigator, "k1")))
  const done = navigator.pinRoom(kernelId("k1"), "r1", true)
  assert.equal(pinnedRoom(navigator, "k1"), true, "starred before the kernel has answered")
  release()
  assert.deepEqual(await done, { changed: true })
  assert.equal(pinnedRoom(navigator, "k1"), true)
  assert.equal(reads(), before, "the reply is applied; the snapshot is not read again")
  assert.equal(seen.includes(false), false, "no star → unstar → star on the way")
  await navigator.close()
})

test("a refused Room star goes back with the kernel's reason", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = request => "SetRoomPinned" in request ? kernelRefusal("room is archived") : reply(snapshot([{ id: "r1" }]))
  ready(link)
  await settle()
  const pending = navigator.pinRoom(kernelId("k1"), "r1", true)
  assert.equal(pinnedRoom(navigator, "k1"), true)
  assert.deepEqual(await pending, { changed: false, reason: "room is archived" })
  assert.equal(pinnedRoom(navigator, "k1"), false)
  await navigator.close()
})

test("a Room list read while a star is in flight keeps the star", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let release!: () => void
  const held = new Promise<void>(resolve => { release = resolve })
  const send = link.send.bind(link)
  link.send = (async (request: Record<string, unknown>) => { if ("SetRoomPinned" in request) await held; return send(request) }) as typeof link.send
  link.answer = request => "SetRoomPinned" in request ? { RoomPinned: { session: { id: "r1", pinned: true } } } : reply(snapshot([{ id: "r1" }]))
  ready(link)
  await settle()
  const pending = navigator.pinRoom(kernelId("k1"), "r1", true)
  link.emit({ event: "room_list_changed" })
  await settle()
  assert.equal(pinnedRoom(navigator, "k1"), true, "the older listing does not take the star away")
  release()
  await pending
  assert.equal(pinnedRoom(navigator, "k1"), true)
  await navigator.close()
})

test("a Project star shows at the click and a refusal puts it back", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let refuse = false
  link.answer = request => "SetProjectPinned" in request ? (refuse ? kernelRefusal("project is archived") : { ProjectPinned: { project: { id: "p1", pinned: true } } }) : reply(snapshot([{ id: "r1" }]))
  ready(link)
  await settle()
  const reads = () => link.requests.filter(request => "GetRoomListSnapshot" in request).length
  const before = reads()
  const done = navigator.pinProject(kernelId("k1"), "p1", true)
  assert.equal(pinnedProject(navigator, "k1"), true)
  assert.deepEqual(await done, { changed: true })
  assert.equal(reads(), before)
  refuse = true
  const refused = navigator.pinProject(kernelId("k1"), "p1", false)
  assert.equal(pinnedProject(navigator, "k1"), false)
  assert.deepEqual(await refused, { changed: false, reason: "project is archived" })
  assert.equal(pinnedProject(navigator, "k1"), true)
  await navigator.close()
})

test("the rows event the kernel sends after a star is not read again, and one with news still is", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let stored = false
  let working = false
  const rows = () => {
    const snap = snapshot([{ id: "r1", agents: [{ id: "a1", working }] }], [{ id: "p1", name: "Main" }])
    return { ...snap, sessions: snap.sessions.map(session => ({ ...session, pinned: stored })) }
  }
  link.answer = request => "SetRoomPinned" in request ? (stored = (request.SetRoomPinned as { pinned: boolean }).pinned, { RoomPinned: { session: { id: "r1", pinned: stored } } }) : reply(rows())
  ready(link)
  await settle()
  const reads = () => link.requests.filter(request => "GetRoomListSnapshot" in request).length
  const before = reads()
  assert.deepEqual(await navigator.pinRoom(kernelId("k1"), "r1", true), { changed: true })
  link.emit({ event: "room_list_rows_changed", sessions: rows().sessions, projects: rows().projects, removed_session_ids: [], removed_project_ids: [] } as never)
  await settle()
  assert.equal(reads(), before, "the event only restates the starred Room")
  working = true
  link.emit({ event: "room_list_rows_changed", sessions: rows().sessions, projects: rows().projects, removed_session_ids: [], removed_project_ids: [] } as never)
  await later()
  assert.equal(reads(), before + 1, "an agent that started working is news")
  assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]!.status, "working")
  await navigator.close()
})

/** The kernel answers at once, but the reply travels until the test lets it arrive; replies may arrive in any order. */
function delayed(link: FakeLink, delays: (request: Record<string, unknown>) => boolean) {
  const arrivals: { readonly request: Record<string, unknown>; readonly arrive: () => void }[] = []
  const send = link.send.bind(link)
  link.send = (async (request: Record<string, unknown>) => {
    const answer = send(request).then(value => value, error => { throw error })
    if (!delays(request)) return answer
    await new Promise<void>(resolve => arrivals.push({ request, arrive: resolve }))
    return answer
  }) as typeof link.send
  return arrivals
}

test("a Room list read already in flight does not take back a star the kernel confirmed", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let stored = false
  const rows = () => {
    const snap = snapshot([{ id: "r1" }])
    return { ...snap, sessions: snap.sessions.map(session => ({ ...session, pinned: stored })) }
  }
  link.answer = request => "SetRoomPinned" in request ? (stored = (request.SetRoomPinned as { pinned: boolean }).pinned, { RoomPinned: { session: { id: "r1", pinned: stored } } }) : reply(rows())
  ready(link)
  await settle()
  const reads = delayed(link, request => "GetRoomListSnapshot" in request)
  link.emit({ event: "replay_gap" })
  await later()
  assert.equal(reads.length, 1, "a read that saw the Room unstarred is on its way")
  assert.deepEqual(await navigator.pinRoom(kernelId("k1"), "r1", true), { changed: true })
  link.emit({ event: "room_list_rows_changed", sessions: rows().sessions, projects: rows().projects, removed_session_ids: [], removed_project_ids: [] } as never)
  await settle()
  reads[0]!.arrive()
  await settle()
  assert.equal(pinnedRoom(navigator, "k1"), true, "the older read does not undo the confirmed star")
  await navigator.close()
})

/** The kernel applies a star when its request arrives, as a real one does; requests travel until the test delivers them, in any order. */
function wire(link: FakeLink, name: string) {
  const travelling: { readonly request: Record<string, unknown>; readonly deliver: () => void }[] = []
  const send = link.send.bind(link)
  link.send = (async (request: Record<string, unknown>) => {
    if (!(name in request)) return send(request)
    await new Promise<void>(resolve => travelling.push({ request, deliver: resolve }))
    return send(request)
  }) as typeof link.send
  return travelling
}

const starKinds = [
  { kind: "room", name: "SetRoomPinned", answer: "RoomPinned", field: "session", id: "r1" },
  { kind: "project", name: "SetProjectPinned", answer: "ProjectPinned", field: "project", id: "p1" },
] as const

async function starring(kind: (typeof starKinds)[number]) {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  const kernel = { pinned: false, applied: [] as boolean[], lose: [] as ("applied" | "dropped")[] }
  link.answer = request => {
    if (!(kind.name in request)) {
      const snap = snapshot([{ id: "r1" }], [{ id: "p1", name: "Main", pinned: kind.kind === "project" && kernel.pinned }])
      return reply({ ...snap, sessions: snap.sessions.map(session => ({ ...session, pinned: kind.kind === "room" && kernel.pinned })) })
    }
    const pinned = (request[kind.name] as { pinned: boolean }).pinned
    if (kernel.lose.length > 0) {
      // A timeout or dropped link: the request may or may not have reached the kernel.
      if (kernel.lose.shift() === "applied") { kernel.pinned = pinned; kernel.applied.push(pinned) }
      return new Error("kernel request timed out")
    }
    kernel.pinned = pinned
    kernel.applied.push(pinned)
    return { [kind.answer]: { [kind.field]: { id: kind.id, pinned } } }
  }
  ready(link)
  await settle()
  const shown = () => kind.kind === "room" ? pinnedRoom(navigator, "k1") : pinnedProject(navigator, "k1")
  const click = (pinned: boolean) => kind.kind === "room" ? navigator.pinRoom(kernelId("k1"), kind.id, pinned) : navigator.pinProject(kernelId("k1"), kind.id, pinned)
  return { navigator, link, kernel, shown, click, travelling: wire(link, kind.name) }
}

/** Delivers whatever is travelling, newest first or oldest first, until nothing is left. */
async function drain(travelling: ReturnType<typeof wire>, order: "oldest first" | "newest first") {
  for (let rounds = 0; rounds < 10; rounds++) {
    await settle()
    const next = order === "oldest first" ? travelling.find(item => !delivered.has(item)) : [...travelling].reverse().find(item => !delivered.has(item))
    if (!next) return
    delivered.add(next)
    next.deliver()
  }
}
const delivered = new WeakSet<object>()

test("star, unstar, star, unstar on a Room or a Project leaves the kernel and the screen on the last click, whatever order the replies come in", async () => {
  for (const kind of starKinds) for (const order of ["oldest first", "newest first"] as const) {
    const { navigator, kernel, shown, click, travelling } = await starring(kind)
    const clicks = [click(true), click(false), click(true)]
    assert.equal(shown(), true, `${kind.kind}: the screen follows the click in its own frame`)
    clicks.push(click(false))
    assert.equal(shown(), false, `${kind.kind}: and the next one`)
    await drain(travelling, order)
    const results = await Promise.all(clicks)
    assert.deepEqual(results, clicks.map(() => ({ changed: true })), `${kind.kind} ${order}`)
    assert.equal(kernel.pinned, false, `${kind.kind} ${order}: the kernel holds the last click`)
    assert.equal(shown(), false, `${kind.kind} ${order}: so does the screen`)
    assert.deepEqual(kernel.applied, [true, false], `${kind.kind} ${order}: one request at a time, in click order, and only the newest wish after the first`)
    await navigator.close()
  }
})

test("a second request for the same star is not sent until the first has been answered, and not at all when the kernel already holds the last click", async () => {
  for (const kind of starKinds) {
    const { navigator, kernel, shown, click, travelling } = await starring(kind)
    const clicks = [click(true), click(false), click(true)]
    await settle()
    assert.equal(travelling.length, 1, `${kind.kind}: one request in flight`)
    travelling[0]!.deliver()
    assert.deepEqual(await Promise.all(clicks), clicks.map(() => ({ changed: true })))
    await settle()
    assert.equal(travelling.length, 1, `${kind.kind}: the last wish equals what the kernel confirmed, so nothing more is sent`)
    assert.deepEqual(kernel.applied, [true])
    assert.equal(shown(), true)
    await navigator.close()
  }
})

test("slow clicks on a star still send one request each", async () => {
  for (const kind of starKinds) {
    const { navigator, kernel, shown, click, travelling } = await starring(kind)
    for (const pinned of [true, false, true]) {
      const done = click(pinned)
      assert.equal(shown(), pinned)
      await drain(travelling, "oldest first")
      assert.deepEqual(await done, { changed: true })
    }
    assert.deepEqual(kernel.applied, [true, false, true], kind.kind)
    await navigator.close()
  }
})

test("a refused newest wish goes back to what the kernel last confirmed", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = request => "SetRoomPinned" in request ? ((request.SetRoomPinned as { pinned: boolean }).pinned ? { RoomPinned: { session: { id: "r1", pinned: true } } } : kernelRefusal("room is busy")) : reply(snapshot([{ id: "r1" }]))
  ready(link)
  await settle()
  const travelling = wire(link, "SetRoomPinned")
  const star = navigator.pinRoom(kernelId("k1"), "r1", true)
  const unstar = navigator.pinRoom(kernelId("k1"), "r1", false)
  assert.equal(pinnedRoom(navigator, "k1"), false)
  await drain(travelling, "oldest first")
  assert.deepEqual(await star, { changed: true })
  assert.deepEqual(await unstar, { changed: false, reason: "room is busy" })
  assert.equal(pinnedRoom(navigator, "k1"), true, "the star the kernel confirmed")
  await navigator.close()
})

const reads = (link: FakeLink) => link.requests.filter(request => !("SetRoomPinned" in request) && !("SetProjectPinned" in request) && !("WatchRoomList" in request)).length

const uncertain = [
  { outcome: "applied", next: false, sent: [true, false], note: "the kernel applied the star, then an unstar click" },
  { outcome: "dropped", next: false, sent: [], note: "the kernel never saw the star, then an unstar click" },
  { outcome: "applied", next: true, sent: [true], note: "the kernel applied the star, then the same click again" },
  { outcome: "dropped", next: true, sent: [true], note: "the kernel never saw the star, then the same click again" },
] as const

test("after a star that timed out, the next click reads the kernel's star first and sends only what differs", async () => {
  for (const kind of starKinds) for (const { outcome, next, sent, note } of uncertain) {
    const { navigator, link, kernel, shown, click, travelling } = await starring(kind)
    kernel.lose.push(outcome)
    const first = click(true)
    const last = click(next)
    assert.equal(shown(), next, `${kind.kind}, ${note}: the screen shows the last click`)
    const readsBefore = reads(link)
    await drain(travelling, "oldest first")
    assert.equal((await first).changed, false, `${kind.kind}, ${note}: the timed-out click is told it failed`)
    assert.deepEqual(await last, { changed: true }, `${kind.kind}, ${note}`)
    assert.equal(kernel.pinned, next, `${kind.kind}, ${note}: the kernel holds the last click`)
    assert.equal(shown(), next, `${kind.kind}, ${note}: so does the screen`)
    assert.equal(reads(link), readsBefore + 1, `${kind.kind}, ${note}: the star was read once after the uncertain failure`)
    assert.deepEqual(kernel.applied, sent, `${kind.kind}, ${note}: no redundant mutation`)
    await navigator.close()
  }
})

test("a star that timed out with no click after it shows the kernel's value once the link is good again", async () => {
  for (const kind of starKinds) for (const outcome of ["applied", "dropped"] as const) {
    const { navigator, link, kernel, shown, click, travelling } = await starring(kind)
    kernel.lose.push(outcome)
    const first = click(true)
    link.setStatus({ state: "reconnecting", reason: "link lost" })
    await drain(travelling, "oldest first")
    assert.equal((await first).changed, false)
    assert.equal(shown(), true, `${kind.kind} ${outcome}: until the kernel answers, the screen keeps the click, not a guess`)
    const readsBefore = reads(link)
    await settle()
    assert.equal(reads(link), readsBefore, `${kind.kind} ${outcome}: nothing is read while the link is down`)
    ready(link)
    await settle()
    assert.equal(shown(), outcome === "applied", `${kind.kind} ${outcome}: the kernel's value`)
    assert.deepEqual(kernel.applied, outcome === "applied" ? [true] : [], `${kind.kind} ${outcome}: the failed click is not sent again`)
    await navigator.close()
  }
})

test("an unknown star is read again with the usual pauses while the link says it is ready", async () => {
  const { navigator, latest, timers } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let pinned = false
  let readsFailing = 2
  link.answer = request => {
    if ("SetRoomPinned" in request) { pinned = (request.SetRoomPinned as { pinned: boolean }).pinned; return new Error("kernel request timed out") }
    if (pinned && readsFailing > 0) { readsFailing--; return new Error("kernel request timed out") }
    const snap = snapshot([{ id: "r1" }])
    return reply({ ...snap, sessions: snap.sessions.map(session => ({ ...session, pinned })) })
  }
  ready(link)
  await settle()
  assert.equal((await navigator.pinRoom(kernelId("k1"), "r1", true)).changed, false)
  assert.equal(pinnedRoom(navigator, "k1"), true, "the click stays while the kernel's value is unknown")
  assert.deepEqual(timers.delays().filter(delay => delay !== 1_000), [10])
  timers.fire()
  await settle()
  assert.deepEqual(timers.delays(), [20], "the next failure waits longer")
  timers.fire()
  await settle()
  assert.deepEqual(timers.delays(), [30])
  timers.fire()
  await settle()
  assert.equal(readsFailing, 0)
  assert.deepEqual(timers.delays(), [])
  assert.equal(pinnedRoom(navigator, "k1"), true, "the kernel had applied it")
})

test("UX-STOP-TURN once the kernel has taken a Stop the Room list is read again, so the agent's idle mark shows without waiting for an announcement", async () => {
  const directory = new FakeDirectory()
  directory.entries = [entry("k1")]
  const links: FakeLink[] = []
  let working = true
  const answer = (request: Parameters<FakeLink["answer"]>[0]) => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "v", session_id: "r1" } } }
    if ("GetSessionState" in request) return recordedSessionStateReply({ session: { id: "r1", agents: [{ id: "a1" }], prompt_states: { a1: { active_prompt: { id: "p", status: "Running" } } } } })
    if ("CancelActivePrompt" in request) { working = false; return { PromptCancelled: { cancellation: { prompt: { id: "p", target_agent_id: "a1" }, started_next: null } } } }
    return reply(snapshot([{ id: "r1", agents: [{ id: "a1", working }] }]))
  }
  const navigator = startNavigator({ directory, openKernelLink: id => { const link = new FakeLink(id); link.answer = answer; links.push(link); return link }, retryDelaysMs: [10] })
  await settle()
  ready(links[0])
  await settle()
  const reads = () => links.flatMap(link => link.requests).filter(request => "GetRoomListSnapshot" in request).length
  assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]!.working, true)
  const before = reads()
  await navigator.prompts.stop({ kernelId: kernelId("k1"), sessionId: "r1", agentId: "a1" }, turnOnlyStop)
  await settle()
  assert.equal(reads(), before + 1, "one read after the Stop")
  assert.equal(agentsOfRoom(navigator.agents.get(), kernelId("k1"), "r1")[0]!.working, false)
  await navigator.close()
})

test("UX-STOP-TURN a Stop nobody answered is not reported as a failure, a Stop the kernel refused is", async () => {
  const directory = new FakeDirectory()
  directory.entries = [entry("k1")]
  const links: FakeLink[] = []
  let cancel: () => never = () => { throw new Error("websocket closed") }
  const answer = (request: Parameters<FakeLink["answer"]>[0]) => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "v", session_id: "r1" } } }
    if ("GetSessionState" in request) return recordedSessionStateReply({ session: { id: "r1", agents: [{ id: "a1" }], prompt_states: { a1: { active_prompt: { id: "p", status: "Running" } } } } })
    if ("CancelActivePrompt" in request) return cancel()
    return reply(snapshot([{ id: "r1", agents: [{ id: "a1", working: true }] }]))
  }
  const navigator = startNavigator({ directory, openKernelLink: id => { const link = new FakeLink(id); link.answer = answer; links.push(link); return link }, retryDelaysMs: [10] })
  await settle()
  ready(links[0])
  await settle()
  const agent = { kernelId: kernelId("k1"), sessionId: "r1", agentId: "a1" }
  await assert.rejects(navigator.prompts.stop(agent, turnOnlyStop), /websocket closed/)
  assert.deepEqual(navigator.prompts.failures.get(), [], "the Stop may have reached the kernel: its turn reads the answer back")
  cancel = () => { throw kernelRefusal("This agent has no running turn") }
  await assert.rejects(navigator.prompts.stop(agent, turnOnlyStop), /no running turn/)
  assert.equal(navigator.prompts.failures.get().length, 1)
  await navigator.close()
})

test("the directory is ready only once its kernels are listed", async () => {
  const { navigator } = setup([entry("k1"), entry("k2", { presence: "offline" })])
  const listedWhenReady: (readonly string[])[] = []
  navigator.directoryPhase.subscribe(() => { if (navigator.directoryPhase.get().state === "ready") listedWhenReady.push(navigator.kernels.get().order) })
  await settle()
  assert.deepEqual(listedWhenReady, [["k1", "k2"]])
  await navigator.close()
})

const withAccounts = (...accounts: [string, string, string][]) => ({ ...snapshot([]), provider_accounts: accounts.map(([provider, profile_id, label]) => ({ provider, profile_id, label, is_default: false })) })

test("the Navigator tells when a kernel's provider accounts change, from the snapshot it already reads", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = () => reply(withAccounts())
  ready(link)
  await settle()
  const seen = [navigator.accountIdentities.get()[kernelId("k1")]]
  navigator.accountIdentities.subscribe(() => seen.push(navigator.accountIdentities.get()[kernelId("k1")]))
  link.answer = () => reply(withAccounts(["codex", "work", "Work"]))
  link.emit({ event: "client_catalog_changed", inventory_version: "v2" } as never)
  await later()
  link.emit({ event: "client_catalog_changed", inventory_version: "v3" } as never)
  await later()
  link.answer = () => reply(withAccounts(["codex", "work", "Personal"]))
  link.emit({ event: "client_catalog_changed", inventory_version: "v4" } as never)
  await later()
  assert.equal(seen.length, 3, "an unchanged account list announces nothing")
  assert.notEqual(seen[1], seen[0])
  assert.notEqual(seen[2], seen[1])
  assert.equal(link.requests.filter(r => "GetRoomListSnapshot" in r).length, 4)
})

test("UX-NEW-ROOM-READY the catalog and worktrees are read once with the defaults, a part the kernel cannot answer is not asked again until the next warm, and a catalog change is read with the known revisions", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  const catalogReply = (revision: string) => {
    const value = recordedKernelReply("client-catalog-snapshot")
    value.ClientCatalogSnapshot.snapshot.revisions = { provider_accounts: revision, provider_catalog: revision, provider_commands: revision, terminal_commands: revision }
    value.ClientCatalogSnapshot.snapshot.provider_catalog = { all: [], default: {}, connected: [] }
    value.ClientCatalogSnapshot.snapshot.provider_accounts = []
    value.ClientCatalogSnapshot.snapshot.provider_commands = {}
    value.ClientCatalogSnapshot.snapshot.terminal_commands = { nodes: [] }
    return value
  }
  let revision = "r1"
  link.answer = request => "GetRoomListSnapshot" in request ? reply({ ...snapshot([]), launch_target: { workspace_id: "w1", worktree_id: "t1" } })
    : "GetClientCatalogSnapshot" in request ? catalogReply(revision) : "ListWorkspaceWorktrees" in request ? {} : "GetUserConfig" in request ? { UserConfig: { config: {} } } : {}
  ready(link)
  navigator.warmLaunch(kernelId("k1"))
  await settle(); await settle()
  const count = (name: string) => link.requests.filter(request => name in request).length
  assert.deepEqual([count("GetUserConfig"), count("GetClientCatalogSnapshot"), count("ListWorkspaceWorktrees")], [1, 1, 1], "each part is read once")
  assert.equal(launchOf(navigator.launch.get(), kernelId("k1")).worktrees, null, "a worktree list the kernel cannot give is not invented")
  await settle(); await settle()
  assert.equal(count("ListWorkspaceWorktrees"), 1, "a failed read waits for the next warm")
  revision = "r2"
  link.emit({ event: "client_catalog_changed", revision: "r2" } as unknown as KernelEventRecord)
  await settle()
  assert.equal(count("GetClientCatalogSnapshot"), 2)
  assert.deepEqual((link.requests.filter(request => "GetClientCatalogSnapshot" in request)[1] as { GetClientCatalogSnapshot: { known: { provider_catalog: string } } }).GetClientCatalogSnapshot.known.provider_catalog, "r1", "the change is asked for against what is held")
  assert.equal(launchOf(navigator.launch.get(), kernelId("k1")).catalog?.revisions?.provider_catalog, "r2")
  await navigator.close()
})

test("UX-ROOM-LIST a confirmation that arrives after a newer rows event does not put the older row back", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let release: (value: unknown) => void = () => {}
  let alias = "One"
  link.answer = request => "AliasSession" in request ? new Promise(resolve => { release = resolve }) : reply(snapshot([{ id: "r1", alias }]))
  ready(link)
  await settle()
  const renamed = navigator.changeRoom(kernelId("k1"), "r1", { kind: "rename", alias: "A" })
  await settle()
  // Another client renamed the Room to B; the list event lane delivered it before this browser's confirmation of A.
  alias = "B"
  link.emit(rowsChanged(snapshot([{ id: "r1", alias: "B" }]).sessions))
  await settle()
  assert.deepEqual(titles(navigator), ["A"], "this person's own choice shows until the kernel answers it (UI-OPTIMISTIC-01)")
  release({ SessionAliased: { session: { id: "r1", alias: "A", status: "Active" } } })
  assert.deepEqual(await renamed, { changed: true })
  assert.deepEqual(titles(navigator), ["B"], "the kernel's later row stands")
  await navigator.close()
})

test("UX-NO-FALSE-STATE a Room made from the popup keeps the chosen settings in its header after the Room list names it", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let listed = false
  link.answer = request => "CreateSession" in request ? { SessionCreated: { session: { id: "r9", alias: "New" }, agent: { id: "a9" } } }
    : "GetRoomListSnapshot" in request ? reply(snapshot(listed ? [{ id: "r9", alias: "New", agents: [{ id: "a9" }] }] : [])) : new Promise(() => {})
  ready(link)
  await settle()
  await navigator.prompts.createRoom(kernelId("k1"), chosen)
  listed = true
  link.emit({ event: "replay_gap" } as KernelEventRecord)
  await settle()
  const room = navigator.openRoom(kernelId("k1"), "r9")
  assert.deepEqual(room.state.get().agents.map(agent => [agent.effort, agent.mode, agent.permission]), [["high", "plan", "required"]], "no placeholder that looks like a value")
  await room.close()
  await navigator.close()
})

test("MP-09 an account picked before the directory arrives is read when its link becomes ready", async () => {
  const { navigator, latest } = setup([entry("k1")])
  navigator.warmLaunch(kernelId("k1"), { provider: "opencode", account: "work" })
  await settle()
  const link = latest("k1")!
  ready(link); await settle()
  const scopes = link.requests.flatMap(request => "GetClientCatalogSnapshot" in request ? [(request.GetClientCatalogSnapshot as { scope: { provider: string; account_profiles: Record<string, string> } }).scope] : [])
  assert.ok(scopes.some(scope => scope.provider === "opencode" && scope.account_profiles.opencode === "work"))
  await navigator.close()
})

test("UX-NEW-ROOM-PROJECT Create names the Project returned by the kernel", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = request => "CreateSession" in request ? { SessionCreated: { session: { id: "r9", project_id: "p-new" }, agent: { id: "a9" } } }
    : "RenameProject" in request ? { ProjectRenamed: { project: { id: "p-new", name: "Release" } } } : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  ready(link); await settle()
  const before = link.requests.length
  const project = { kind: "new", name: "Release" } as const
  await navigator.prompts.createRoom(kernelId("k1"), { ...chosen, project })
  assert.deepEqual(link.requests.slice(before).map(request => Object.keys(request)[0]), ["CreateSession", "RenameProject"])
  assert.deepEqual(link.requests.at(-1), { RenameProject: { project_id: "p-new", name: "Release" } })
  assert.deepEqual((link.requests[before] as { CreateSession: Record<string, unknown> }).CreateSession.project_selection, { kind: "new" })
  await navigator.close()
})


test("Create names the first agent after the kernel created it, and leaves the kernel's id when no name was given", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = request => "CreateSession" in request ? { SessionCreated: { session: { id: "r9" }, agent: { id: "agent-1" } } }
    : "AliasAgent" in request ? { AgentAliased: { agent: { id: "agent-1", alias: "reviewer" } } } : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  ready(link); await settle()
  const before = link.requests.length
  await navigator.prompts.createRoom(kernelId("k1"), { ...chosen, agentName: "reviewer" })
  assert.deepEqual(link.requests.slice(before).map(request => Object.keys(request)[0]), ["CreateSession", "AliasAgent"])
  assert.deepEqual(link.requests.at(-1), { AliasAgent: { session_id: "r9", agent_id: "agent-1", alias: "reviewer" } })
  const after = link.requests.length
  await navigator.prompts.createRoom(kernelId("k1"), { ...chosen, agentName: "agent-1" })
  await navigator.prompts.createRoom(kernelId("k1"), chosen)
  assert.deepEqual(link.requests.slice(after).map(request => Object.keys(request)[0]).filter(name => name === "AliasAgent"), [], "the default name and no name send no rename")
  await navigator.close()
})

test("UX-NEW-ROOM-PROJECT a naming failure belongs to the created Room", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = request => {
    if ("RenameProject" in request) throw new Error("Project name already in use")
    return "CreateSession" in request ? { SessionCreated: { session: { id: "r9", project_id: "p-new" }, agent: { id: "a9" } } } : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  }
  ready(link); await settle()
  const room = await navigator.prompts.createRoom(kernelId("k1"), { ...chosen, project: { kind: "new", name: "Release" } })
  assert.equal(room.sessionId, "r9")
  assert.match(navigator.prompts.creationIssues.get()[JSON.stringify(["k1", "r9"])]!, /Room created; Project naming failed: Project name already in use/)
  await navigator.close()
})

test("UX-NEW-ROOM-WORKSPACE a missing directory is created on Create before its Room", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = request => "CreateWorkspaceDirectory" in request ? { WorkspaceDirectoryCreated: { directory: "/real/new" } }
    : "CreateSession" in request ? { SessionCreated: { session: { id: "r9" }, agent: { id: "a9" } } } : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  ready(link); await settle()
  const before = link.requests.length
  const options = { ...chosen, workspaceId: "/requested/new", workspaceDirectory: "/requested/new", worktree: { kind: "existing", path: "/requested/new" } } as const
  await navigator.prompts.createRoom(kernelId("k1"), options)
  const sent = link.requests.slice(before)
  assert.deepEqual(sent[0], { CreateWorkspaceDirectory: { path: "/requested/new" } })
  const create = (sent[1] as { CreateSession: Record<string, unknown> }).CreateSession
  assert.equal(create.workspace_id, "/real/new")
  assert.equal(create.worktree_id, "/real/new", "use the kernel's canonical directory")
  await navigator.close()
})

test("UX-NEW-ROOM-SLICE Create starts a headless slice before creating its Room", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = request => "CreateSlice" in request ? { SliceCreated: { slice: { id: "s-new", status: "created", workspace_id: "w1", worktree_id: "t1" } } }
    : "StartSlice" in request ? { SliceStarted: { slice: { id: "s-new", status: "running", workspace_id: "w1", worktree_id: "t1" } } }
    : "CreateSession" in request ? { SessionCreated: { session: { id: "r9" }, agent: { id: "a9" } } } : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  ready(link); await settle()
  const before = link.requests.length
  const ordinarySend = link.send.bind(link)
  const timeouts: (number | undefined)[] = []
  const send: KernelLink["send"] = (request, options) => {
    if ("CreateSlice" in request || "StartSlice" in request) timeouts.push(options?.timeoutMs)
    return ordinarySend(request)
  }
  link.send = send
  const options = { ...chosen, slice: { kind: "new", display: "headless" } } as const
  await navigator.prompts.createRoom(kernelId("k1"), options)
  assert.deepEqual(timeouts, [undefined, undefined], "slice provisioning keeps the transport's ordinary cold-start budget")
  const sent = link.requests.slice(before)
  assert.deepEqual(sent.map(request => Object.keys(request)[0]), ["CreateSlice", "StartSlice", "CreateSession"])
  const slice = (sent[0] as { CreateSlice: Record<string, unknown> }).CreateSlice
  assert.equal(slice.display_mode, "headless")
  assert.equal(slice.workspace_id, "w1")
  assert.equal(slice.worktree_id, "t1")
  assert.equal((sent[2] as { CreateSession: Record<string, unknown> }).CreateSession.slice_ref, "s-new")
  await navigator.close()
})

test("UX-NEW-ROOM-SLICE a refused slice start never creates a Room", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  link.answer = request => {
    if ("StartSlice" in request) throw new Error("Docker is unavailable")
    return "CreateSlice" in request ? { SliceCreated: { slice: { id: "s-new", status: "created", workspace_id: "w1", worktree_id: "t1" } } }
      : "CreateSession" in request ? { SessionCreated: { session: { id: "r9" }, agent: { id: "a9" } } } : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  }
  ready(link); await settle()
  const options = { ...chosen, slice: { kind: "new", display: "headed" } } as const
  await assert.rejects(navigator.prompts.createRoom(kernelId("k1"), options), /Docker is unavailable/)
  assert.equal(link.requests.some(request => "CreateSession" in request), false)
  await navigator.close()
})

test("UX-NEW-ROOM-SLICE reuse checks the live slice scope before creating a Room", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let workspace = "other"
  link.answer = request => "ListSlices" in request ? { SlicesListed: { slices: [{ id: "s1", name: "QA", status: "running", workspace_id: workspace, worktree_id: "t1" }] } }
    : "CreateSession" in request ? { SessionCreated: { session: { id: "r9" }, agent: { id: "a9" } } } : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  ready(link); await settle()
  const options = { ...chosen, slice: { kind: "existing", id: "s1" } } as const
  await assert.rejects(navigator.prompts.createRoom(kernelId("k1"), options), /different workspace/)
  assert.equal(link.requests.some(request => "CreateSession" in request), false)
  workspace = "w1"
  await navigator.prompts.createRoom(kernelId("k1"), options)
  assert.equal(link.requests.some(request => "StartSlice" in request), false)
  const create = link.requests.find(request => "CreateSession" in request) as { CreateSession: Record<string, unknown> }
  assert.equal(create.CreateSession.slice_ref, "s1")
  await navigator.close()
})

test("UX-NEW-ROOM-COLLABORATIONS invites each person at their chosen level after CreateSession", async () => {
  const invitations: unknown[] = []
  const collaboration = { crossAccountInvites: true as const, people: async () => [{ userId: "u2", name: "Ada" }], invite: async (invite: unknown) => { invitations.push(invite) } }
  const deps = { collaboration, now: Date.now }
  const { navigator, latest } = setup([entry("k1")], deps)
  await settle()
  const link = latest("k1")!
  link.answer = request => "CreateSession" in request ? { SessionCreated: { session: { id: "r9", alias: "Release" }, agent: { id: "a9" } } }
    : "CreateSessionInvite" in request ? { SessionInviteCreated: { session: { id: "r9" }, invite: { invite_token: "test-only-invite", invite: { session_id: "r9" } } } } : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  ready(link); await settle()
  const before = link.requests.length
  const options = { ...chosen, collaborators: [{ userId: "u2", name: "Ada", level: "private" }, { userId: "u3", name: "Lin", level: "full" }] } as const
  await navigator.prompts.createRoom(kernelId("k1"), options)
  assert.deepEqual(link.requests.slice(before).map(request => Object.keys(request)[0]), ["CreateSession", "CreateSessionInvite", "CreateSessionInvite"])
  assert.deepEqual(link.requests.filter(request => "CreateSessionInvite" in request).map(request => (request.CreateSessionInvite as { collaboration_level: string }).collaboration_level), ["private", "full"])
  assert.deepEqual(invitations, [{ sessionId: "r9", kernelId: "k1", displayName: "Release", userId: "u2", level: "private", localInviteToken: "test-only-invite" }, { sessionId: "r9", kernelId: "k1", displayName: "Release", userId: "u3", level: "full", localInviteToken: "test-only-invite" }])
  await navigator.close()
})


const linkInvite = { roomId: "r9", displayName: "Release", level: "full", expiresInMs: 3_600_000 } as const
const answerInvite = (link: { answer: (request: Record<string, unknown>) => unknown }) => { link.answer = request => "CreateSessionInvite" in request ? { SessionInviteCreated: { session: { id: "r9" }, invite: { invite_token: "test-only-invite", invite: { invite_id: "inv-1", session_id: "r9" } } } } : "RevokeSessionInvite" in request ? { SessionInviteRevoked: {} } : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {} }

test("INVITE-LINK the kernel invite comes first and the host supplies the address", async () => {
  const sent: unknown[] = []
  const collaboration = { crossAccountInvites: true as const, people: async () => [], invite: async () => {}, inviteByLink: async (invite: unknown, origin: string) => { sent.push({ invite, origin }); return "https://chariox.test/opaque-invite" } }
  const deps = { collaboration, now: Date.now }
  const { navigator, latest } = setup([entry("k1")], deps)
  await settle()
  const link = latest("k1")!
  answerInvite(link); ready(link); await settle()
  assert.equal(navigator.prompts.canInviteByLink, true)
  const before = link.requests.length
  const url = await navigator.prompts.inviteLink(kernelId("k1"), linkInvite, "https://chariox.test")
  assert.deepEqual(link.requests.slice(before), [{ CreateSessionInvite: { session_id: "r9", expires_in_ms: 3_600_000, max_uses: 1, collaboration_level: "full" } }])
  assert.deepEqual(sent, [{ origin: "https://chariox.test", invite: { sessionId: "r9", kernelId: "k1", displayName: "Release", level: "full", localInviteToken: "test-only-invite", expiresInMs: 3_600_000 } }])
  assert.equal(url, "https://chariox.test/opaque-invite")
  await navigator.close()
})

test("INVITE-LINK a Cloud refusal revokes the kernel invite and fails with Cloud's reason", async () => {
  const collaboration = { crossAccountInvites: true as const, people: async () => [], invite: async () => {}, inviteByLink: async () => { throw new Error("Cloud did not confirm the collaboration invite.") } }
  const deps = { collaboration, now: Date.now }
  const { navigator, latest } = setup([entry("k1")], deps)
  await settle()
  const link = latest("k1")!
  answerInvite(link); ready(link); await settle()
  await assert.rejects(navigator.prompts.inviteLink(kernelId("k1"), linkInvite, "https://chariox.test"), /did not confirm/)
  assert.deepEqual(link.requests.filter(request => "RevokeSessionInvite" in request), [{ RevokeSessionInvite: { session_id: "r9", invite_ref: "inv-1" } }])
  await navigator.close()
})

test("INVITE-LINK an invite the kernel does not confirm for this Room is never sent to Cloud", async () => {
  const sent: unknown[] = []
  const collaboration = { crossAccountInvites: true as const, people: async () => [], invite: async () => {}, inviteByLink: async (invite: unknown, origin: string) => { sent.push({ invite, origin }); return "https://chariox.test/opaque-invite" } }
  const deps = { collaboration, now: Date.now }
  const { navigator, latest } = setup([entry("k1")], deps)
  await settle()
  const link = latest("k1")!
  link.answer = request => "CreateSessionInvite" in request ? { SessionInviteCreated: { session: { id: "other" }, invite: { invite_token: "test-only-invite", invite: { invite_id: "inv-1", session_id: "other" } } } } : "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  ready(link); await settle()
  await assert.rejects(navigator.prompts.inviteLink(kernelId("k1"), linkInvite, "https://chariox.test"), /did not confirm an invite for this Room/)
  assert.deepEqual(sent, [])
  await navigator.close()
})

test("INVITE-LINK without Cloud no link is offered and none is made", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  answerInvite(link); ready(link); await settle()
  assert.equal(navigator.prompts.canInviteByLink, false)
  await assert.rejects(navigator.prompts.inviteLink(kernelId("k1"), linkInvite, "https://chariox.test"), /cannot send collaboration invites/)
  assert.equal(link.requests.some(request => "CreateSessionInvite" in request), false)
  await navigator.close()
})

test("R-02 an offline directory entry recovers without a presence event", async () => {
  const { navigator, directory, latest, timers } = setup([entry("k1", { presence: "offline" })])
  await settle()
  assert.equal(label(navigator, "k1"), "Offline")
  directory.entries = [entry("k1")]
  timers.fire(); await settle()
  assert.ok(latest("k1"), "the directory is re-read even when the presence stream is unavailable")
  ready(latest("k1")); await settle()
  assert.equal(label(navigator, "k1"), "Connected")
  await navigator.close()
})


test("MP-08/09/10/11 automatic settings reads never create an action failure", async t => {
  const { navigator, latest } = setup([entry("k1")])
  t.after(() => navigator.close())
  await settle()
  ready(latest("k1"))
  await settle()
  latest("k1")!.answer = () => { throw new Error("target daemon is not connected to relay") }
  const target = { kernelId: kernelId("k1"), sessionId: "r1", agentId: "a" }
  await assert.rejects(navigator.prompts.configuration(target, true), /not connected/)
  assert.deepEqual(navigator.prompts.failures.get(), [], "background reads leave notices to explicit actions")
  await navigator.close()
})

test("a Room list read that failed while the kernel was stalled is read again on the usual pauses, a few times, and then fills the launch target", async () => {
  const { virtualClock } = await import("./test-support.js")
  const clock = virtualClock()
  const directory = new FakeDirectory(); directory.entries = [entry("a")]
  const link = new FakeLink(kernelId("a"))
  let stalledUntil = clock.now() + 10_000
  const target = { workspace_id: "w1", worktree_id: "/work/w1", directory: "/work/w1", worktree_label: "w1 / main", repository_state: "ready" as const }
  link.answer = request => "GetRoomListSnapshot" in request
    ? clock.now() < stalledUntil ? new Error("The kernel connection attempt timed out.") : reply({ ...snapshot([{ id: "r1", alias: "One" }]), launch_target: target })
    : {}
  const navigator = startNavigator({ directory, openKernelLink: () => link, now: clock.now, schedule: clock.schedule, jitter: delay => delay })
  try {
    await clock.advance(100)
    link.setStatus({ state: "ready", protocol: 999 })
    await clock.advance(10_000)
    assert.equal(launchOf(navigator.launch.get(), kernelId("a")).target, null, "nothing is known of the launch place while the kernel stalls")
    await clock.advance(50_000)
    assert.equal(launchOf(navigator.launch.get(), kernelId("a")).target?.workspace_id, "w1", "once the kernel answers again the Room list and its launch place arrive without a reload")
    assert.deepEqual(roomsOf(navigator.rooms.get(), kernelId("a")).rooms.map(room => room.title), ["One"])
    const reads = link.requests.filter(request => "GetRoomListSnapshot" in request).length
    assert.ok(reads <= 6, `the Room list was read ${reads} times: the first, at most three retries and the one that answered`)
  } finally { await navigator.close() }
})

test("a Room list read that keeps failing is retried on pauses that grow to a ceiling and goes on at that pace, not faster", async () => {
  const { virtualClock } = await import("./test-support.js")
  const clock = virtualClock()
  const directory = new FakeDirectory(); directory.entries = [entry("a")]
  const link = new FakeLink(kernelId("a"))
  link.answer = request => "GetRoomListSnapshot" in request ? new Error("The kernel connection attempt timed out.") : {}
  const navigator = startNavigator({ directory, openKernelLink: () => link, now: clock.now, schedule: clock.schedule, jitter: delay => delay })
  try {
    await clock.advance(100)
    link.setStatus({ state: "ready", protocol: 999 })
    await clock.advance(60_000)
    const first = link.requests.filter(request => "GetRoomListSnapshot" in request).length
    assert.ok(first >= 5, `${first} reads in the first minute: the first, and a retry after 2 s, 4 s, 8 s and 16 s`)
    await clock.advance(10 * 60_000)
    const later = link.requests.filter(request => "GetRoomListSnapshot" in request).length - first
    assert.ok(later >= 18 && later <= 21, `${later} reads in ten minutes: one per 30 s while the kernel does not answer`)
  } finally { await navigator.close() }
})

// The owner's kernel stopped for 30 s (SIGSTOP) came back to a Prompt bar with no launch place for good: the Room list was read
// four times in its first seven seconds and never again until an event or a reload.
test("a Room list read that failed while the kernel was silent for much longer than its first retries arrives by itself once the kernel answers", async () => {
  const { virtualClock } = await import("./test-support.js")
  const clock = virtualClock()
  const directory = new FakeDirectory(); directory.entries = [entry("a")]
  const link = new FakeLink(kernelId("a"))
  let silent = true
  const target = { workspace_id: "w1", worktree_id: "/work/w1", directory: "/work/w1", worktree_label: "w1 / main", repository_state: "ready" as const }
  link.answer = request => "GetRoomListSnapshot" in request
    ? silent ? new Error("The kernel connection attempt timed out.") : reply({ ...snapshot([{ id: "r1", alias: "One" }]), launch_target: target })
    : {}
  const navigator = startNavigator({ directory, openKernelLink: () => link, now: clock.now, schedule: clock.schedule, jitter: delay => delay })
  try {
    await clock.advance(100)
    link.setStatus({ state: "ready", protocol: 999 })
    await clock.advance(40_000)
    assert.equal(launchOf(navigator.launch.get(), kernelId("a")).target, null)
    silent = false
    await clock.advance(31_000)
    assert.equal(launchOf(navigator.launch.get(), kernelId("a")).target?.workspace_id, "w1", "the next read on the ceiling pause fills the launch place")
  } finally { await navigator.close() }
})

test("a link that comes back reads the Room list and the launch data at once, whatever pause their last failures left", async () => {
  const { virtualClock } = await import("./test-support.js")
  const clock = virtualClock()
  const directory = new FakeDirectory(); directory.entries = [entry("a")]
  const link = new FakeLink(kernelId("a"))
  let silent = true
  link.answer = request => silent ? new Error("The kernel connection attempt timed out.") : "GetRoomListSnapshot" in request ? reply(snapshot([{ id: "r1", alias: "One" }])) : "GetUserConfig" in request ? { UserConfig: { config: { providers: { default: "codex" } } } } : {}
  const navigator = startNavigator({ directory, openKernelLink: () => link, now: clock.now, schedule: clock.schedule, jitter: delay => delay })
  try {
    navigator.warmLaunch(kernelId("a"))
    await clock.advance(100)
    link.setStatus({ state: "ready", protocol: 999 })
    await clock.advance(40_000)
    assert.equal(launchOf(navigator.launch.get(), kernelId("a")).defaults, null)
    silent = false
    link.setStatus({ state: "reconnecting", reason: "The machine is not answering." })
    link.setStatus({ state: "ready", protocol: 999 })
    await clock.advance(10)
    assert.equal(launchOf(navigator.launch.get(), kernelId("a")).defaults?.provider, "codex", "the defaults are read when the link returns, not after the last pause")
    assert.deepEqual(roomsOf(navigator.rooms.get(), kernelId("a")).rooms.map(room => room.title), ["One"])
  } finally { await navigator.close() }
})


test("row 1881: an open Files window follows its folder again after the device was locked and unlocked, also once the shared link was replaced", async () => {
  const { navigator, latest, timers } = setup([entry("k1")])
  await settle()
  const lock = (locked: boolean, own = true) => ({
    event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: "r",
    body: { snapshot: { data: { result: { op: "lock", lock: { locked, enforced_for_client: own } } } } },
  }) as unknown as KernelEventRecord
  const shared = latest("k1")!
  ready(shared)
  await settle()
  const registry = new FilesRegistry(navigator)
  const stop = registry.forKernel(kernelId("k1")).watchFolder("/home/me")
  await settle()
  const files = latest("k1")!
  assert.notEqual(files, shared, "Files watches on its own link")
  const watch = [{ resource: "file_changes", params: { paths: ["/home/me"] }, known_revision: null }]
  assert.deepEqual(files.resourceWatches, [watch])

  // The kernel drops the file watch at the lock and says nothing about it on that link.
  shared.emit(lock(true)); await settle()
  assert.equal(files.resourceWatches.length, 1, "a locked device is not asked")
  shared.emit(lock(false)); await settle()
  assert.deepEqual(files.resourceWatches, [watch, watch], "the unlock sends the watch set once more")

  shared.emit(lock(true, false)); shared.emit(lock(false, false)); await settle()
  assert.equal(files.resourceWatches.length, 2, "a viewer on another machine lost nothing")

  shared.setStatus({ state: "unreachable", reason: "gone" }); await settle()
  timers.fire(); await settle()
  const next = latest("k1")!
  assert.ok(next !== shared && next !== files, "the shared link was replaced")
  ready(next); await settle()
  const before = files.resourceWatches.length
  next.emit(lock(true)); next.emit(lock(false)); await settle()
  assert.equal(files.resourceWatches.length, before + 1, "the unlock is heard on the new link too")

  stop(); await settle()
  const after = files.resourceWatches.length
  next.emit(lock(true)); next.emit(lock(false)); await settle()
  assert.equal(files.resourceWatches.length, after, "nothing is watched, so nothing is sent")
  registry.close()
  await navigator.close()
})

test("FILES-WATCH each watch set owns a raw link and never replaces another view's subscriptions", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const shared = latest("k1")!
  const first = navigator.openFileWatchLink(kernelId("k1"))
  const firstRaw = latest("k1")!
  const second = navigator.openFileWatchLink(kernelId("k1"))
  const secondRaw = latest("k1")!
  let a = 0, b = 0
  first.onEvent(() => { a++ }); second.onEvent(() => { b++ })
  firstRaw.emit({ event: "kernel_resource_changed" })
  assert.equal(a, 1); assert.equal(b, 0)
  await first.close()
  assert.equal(firstRaw.closed, true)
  assert.equal(secondRaw.closed, false)
  assert.equal(shared.closed, false)
  secondRaw.emit({ event: "kernel_resource_changed" })
  assert.equal(b, 1)
  await second.close()
  await navigator.close()
})

// W-R1 (orch12-r1 on staging L12, 2026-11-20): closing a Room window sent its detaches, and each held the kernel's command queue for
// the Room about 6 s, so opening the Room again waited 17-26 s for its attach. A Room closed and opened again within the grace time
// keeps its attachment: the kernel sees no detach and no new attach, and the Room is ready at once.
const lingerSetup = async () => {
  const harness = setup([entry("k1")])
  await settle()
  let attachments = 0
  harness.latest("k1")!.answer = request => "AttachSessionView" in request
    ? { SessionViewAttached: { attachment: { id: `att-${++attachments}`, session_id: "r1" }, state: recordedSessionStateReply({ session: { id: "r1", agents: [] }, agent_activity: {} }), history: { SessionHistoryOutline: { agents: [] } } } }
    : "EndSession" in request ? { SessionEnded: { session: { id: "r1", alias: "One", status: "Ended" } } }
    : "GetRoomListSnapshot" in request ? reply(snapshot([{ id: "r1", alias: "One" }])) : {}
  harness.latest("k1")!.setStatus({ state: "ready", protocol: 1030 })
  await settle()
  const sent = (kind: string) => harness.latest("k1")!.requests.filter(request => kind in request).length
  return { ...harness, sent }
}

test("W-R1 a Room window closed and opened again within the grace time keeps its attachment: no detach, no new attach, ready at once", async () => {
  const { navigator, timers, sent } = await lingerSetup()
  const first = navigator.openRoom(kernelId("k1"), "r1")
  await settle()
  assert.equal(first.state.get().phase, "ready")
  await first.close()
  await settle()
  assert.equal(sent("DetachFromSession"), 0, "a closed window's attachment stays for the grace time")
  const again = navigator.openRoom(kernelId("k1"), "r1")
  assert.equal(again.state.get().phase, "ready", "the Room opened again is ready at once")
  await settle()
  assert.equal(sent("AttachSessionView"), 1, "and needs no new attachment")
  assert.equal(again.attachment(), "att-1")
  await again.close()
  await settle()
  timers.fire()
  await settle()
  assert.equal(sent("DetachFromSession"), 1, "once the grace time has passed the attachment is released")
  const later = navigator.openRoom(kernelId("k1"), "r1")
  await settle()
  assert.equal(sent("AttachSessionView"), 2, "a Room opened after the grace time attaches again")
  await later.close()
  await navigator.close()
})

test("W-R1 a closed Room that is archived meanwhile, or a Navigator that closes, releases the attachment at once", async () => {
  const { navigator, sent } = await lingerSetup()
  const room = navigator.openRoom(kernelId("k1"), "r1")
  await settle()
  await room.close()
  await settle()
  assert.deepEqual(await navigator.changeRoom(kernelId("k1"), "r1", { kind: "archive" }), { changed: true })
  await settle()
  assert.equal(sent("DetachFromSession"), 1, "an archived Room keeps nothing")
  const other = navigator.openRoom(kernelId("k1"), "r1")
  await settle()
  assert.equal(sent("AttachSessionView"), 2)
  await other.close()
  await settle()
  await navigator.close()
  await settle()
  assert.equal(sent("DetachFromSession"), 2, "closing the Navigator releases a Room still in its grace time")
})

// UI-OPTIMISTIC-01 (view-action baseline: room-window and room-contents-flyout changeRoom): a rename or archive shows in the Room list at
// once, a refusal brings the Room back as the kernel has it; a delete leaves at once with Undo and is sent only once Undo has passed.
test("a Room rename or archive shows at once, and a refusal brings the Room back as the kernel has it", async () => {
  const { navigator, latest } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let refuse = (_error: Error) => {}
  link.answer = request => {
    if ("AliasSession" in request || "EndSession" in request) return new Promise((_resolve, reject) => { refuse = reject })
    return reply(snapshot([{ id: "r1", alias: "One" }, { id: "r2", alias: "Two" }]))
  }
  ready(link)
  await settle()
  const renaming = navigator.changeRoom(kernelId("k1"), "r1", { kind: "rename", alias: "Uno" })
  await settle()
  assert.deepEqual(titles(navigator), ["Two", "Uno"], "the new name shows before the kernel answers")
  refuse(new Error("the name is taken"))
  assert.equal((await renaming).changed, false)
  assert.deepEqual(titles(navigator), ["One", "Two"], "a refusal brings the old name back")
  const archiving = navigator.changeRoom(kernelId("k1"), "r2", { kind: "archive" })
  await settle()
  assert.deepEqual(titles(navigator), ["One"], "the archived Room leaves at once")
  refuse(new Error("refused"))
  assert.equal((await archiving).changed, false)
  assert.deepEqual(titles(navigator), ["One", "Two"], "a refusal brings it back")
  await navigator.close()
})

test("a deleted Room leaves at once; Undo brings it back with nothing sent, and the delete is sent once Undo has passed", async () => {
  const { navigator, latest, timers } = setup([entry("k1")])
  await settle()
  const link = latest("k1")!
  let deleted = false
  link.answer = request => {
    if ("DeleteSession" in request) { deleted = true; return { SessionDeleted: { session: { id: "r1", alias: "One", status: "Active" } } } }
    return reply(snapshot(deleted ? [{ id: "r2", alias: "Two" }] : [{ id: "r1", alias: "One" }, { id: "r2", alias: "Two" }]))
  }
  ready(link)
  await settle()
  navigator.deleteRoomWithUndo(kernelId("k1"), "r1")
  assert.deepEqual(titles(navigator), ["Two"], "the Room leaves at once")
  assert.equal(navigator.pendingRoomDeletes.get().length, 1, "and Undo is offered")
  navigator.undoRoomDelete(kernelId("k1"), "r1")
  assert.deepEqual(titles(navigator), ["One", "Two"], "Undo brings it back")
  timers.fire(); await settle()
  assert.equal(link.requests.filter(request => "DeleteSession" in request).length, 0, "nothing reached the kernel")
  navigator.deleteRoomWithUndo(kernelId("k1"), "r1")
  timers.fire(); await settle()
  assert.equal(link.requests.filter(request => "DeleteSession" in request).length, 1, "the delete is sent once Undo has passed")
  assert.deepEqual(titles(navigator), ["Two"])
  await navigator.close()
})

test("row 1430: dictation retires a reconnecting shared link and opens a fresh one immediately", async () => {
  const directory = new FakeDirectory()
  directory.entries = [entry("k1")]
  const dictationStatus = {
    Dictation: {
      result: {
        event: "status",
        status: {
          configured: true,
          key_state: "saved",
          service: "openai",
          vault_key: "dictation-user-openai",
          model_id: "whisper-base-q5_1",
          model_size_bytes: 59_707_625,
          languages: ["en"],
          auto_detect: false,
          languages_chosen: false,
          model: { state: "ready" },
        },
      },
    },
  }
  const opened: FakeLink[] = []
  const navigator = startNavigator({
    directory,
    openKernelLink: id => {
      const link = new FakeLink(id)
      link.answer = request => "Dictation" in request ? dictationStatus : reply(snapshot([]))
      link.setStatus({ state: "ready", protocol: 1041 })
      opened.push(link)
      return link
    },
  })
  await settle()
  assert.equal(opened.length, 1)
  const first = opened[0]!

  const s1 = await navigator.dictation.status(kernelId("k1"))
  assert.equal(s1.configured, true)

  // Drop the shared link into reconnecting (as happens on cellular/Wi-Fi switch).
  first.setStatus({ state: "reconnecting", reason: "relay dropped" })
  await settle()

  const s2 = await navigator.dictation.status(kernelId("k1"))
  assert.equal(s2.configured, true)
  assert.equal(opened.length, 2, "dictation must retire the reconnecting shared link instead of waiting in reconnect backoff")
  assert.equal(first.closed, true)
  await navigator.close()
})

test("navigator.close cancels pending bounded-send timers so uncompleted reads do not leak after shutdown", async () => {
  let scheduled = 0, cancelled = 0
  const directory = new FakeDirectory()
  directory.entries = [entry("k1")]
  let link!: FakeLink
  const navigator = startNavigator({
    directory,
    openKernelLink: id => { link = new FakeLink(id); return link },
    schedule: () => {
      scheduled++
      let active = true
      return () => { if (active) { active = false; cancelled++ } }
    },
  })
  await settle()
  link.answer = () => new Promise(() => {})
  ready(link)
  await settle()
  assert.ok(scheduled > 0, "reads that wait for the kernel armed their timers")
  await navigator.close()
  assert.equal(cancelled, scheduled, "closing the Navigator cancels every pending timer")
})

test("row 2568: remembered launch seeds missing providers on cold start but never overwrites live provider registry on later DataLayer writes", async t => {
  const saved = registeredProviders()
  clearProviderRegistry()
  t.after(() => {
    clearProviderRegistry()
    if (saved.length > 0) setProviderRegistry(saved)
  })

  const cachedCodex: ProviderRegistryEntry = {
    id: "codex",
    display_name: "Codex Cached",
    backends: [{ id: "codex", label: "Codex Cached" }],
    hosts_third_party_models: false,
  }
  const staleCodex: ProviderRegistryEntry = {
    id: "codex",
    display_name: "Codex Stale",
    backends: [{ id: "codex", label: "Codex Stale" }],
    hosts_third_party_models: false,
  }
  const gemini: ProviderRegistryEntry = {
    id: "gemini",
    display_name: "Gemini",
    backends: [{ id: "gemini", label: "Gemini" }],
    hosts_third_party_models: false,
  }
  const minimalCatalog = { all: [{ id: "codex", name: "Codex", models: {} }], default: {}, connected: ["codex"] }
  const data = rememberedStore([{
    kernel: entry("k1"),
    launch: {
      catalog: { catalog: minimalCatalog, accounts: [], revisions: null, providers: [cachedCodex] },
      accountCatalogs: {
        [JSON.stringify(["codex", "acc1"])]: { catalog: minimalCatalog, accounts: [], revisions: null, providers: [cachedCodex] },
      },
    },
  }])

  const { navigator, latest } = setup([entry("k1"), entry("k2", { presence: "offline" })], { data })
  assert.equal(registeredProviders().find(p => p.id === "codex")?.display_name, "Codex Cached", "cold start seeds remembered provider display_name")
  await settle()

  const link = latest("k1")!
  link.answer = request => {
    if ("GetClientCatalogSnapshot" in request) {
      const reply = recordedKernelReply("client-catalog-snapshot")
      const { snapshot } = reply.ClientCatalogSnapshot
      snapshot.revisions = { provider_accounts: "rev-1", provider_catalog: "rev-1", provider_commands: "rev-1", terminal_commands: "rev-1" }
      snapshot.provider_catalog = minimalCatalog
      snapshot.provider_accounts = []
      snapshot.provider_commands = {
        codex: {
          provider: "codex",
          display_name: "Codex Live",
          backends: [{ id: "codex", label: "Codex Live" }],
          hosts_third_party_models: false,
        },
      }
      return reply
    }
    return {}
  }
  ready(link)
  navigator.warmLaunch(kernelId("k1"))
  await settle()

  assert.equal(registeredProviders().find(p => p.id === "codex")?.display_name, "Codex Live", "live kernel catalog updates display_name")
  const versionAfterLive = providerRegistryVersion()

  // Trigger unrelated DataLayer write: hydrateStoredLaunch runs via data.subscribe(), while k1's cached accountCatalog still carries "Codex Cached".
  data.put(desktopAppsResource, kernelId("k1"), undefined, [])
  assert.equal(registeredProviders().find(p => p.id === "codex")?.display_name, "Codex Live", "unrelated DataLayer write must not overwrite live provider display_name with cached accountCatalog")
  assert.equal(providerRegistryVersion(), versionAfterLive, "provider registry version must stay stable on unrelated DataLayer write")

  // Offline k2 hydrates late with a stale codex entry plus an unseen provider ("gemini"): live codex stays untouched, unseen gemini is seeded.
  data.put(launchCatalogResource, kernelId("k2"), undefined, {
    catalog: { catalog: minimalCatalog, accounts: [], revisions: null, providers: [staleCodex, gemini] },
    accountCatalogs: {
      [JSON.stringify(["codex", "acc2"])]: {
        catalog: minimalCatalog,
        accounts: [],
        revisions: null,
        providers: [staleCodex, { id: "claude", display_name: "Claude", backends: [{ id: "claude", label: "Claude" }], hosts_third_party_models: false }],
      },
    },
  })
  assert.equal(registeredProviders().find(p => p.id === "codex")?.display_name, "Codex Live", "offline kernel cache must not overwrite live codex display_name")
  assert.equal(registeredProviders().find(p => p.id === "gemini")?.display_name, "Gemini", "unseen provider from offline kernel cache is still seeded")
  assert.equal(registeredProviders().find(p => p.id === "claude")?.display_name, "Claude", "unseen provider from missing accountCatalog scope is still seeded")

  // Subsequent unrelated write does not churn provider registry version when all remembered scopes are already hydrated.
  const versionAfterOfflineSeed = providerRegistryVersion()
  data.put(desktopAppsResource, kernelId("k2"), undefined, [])
  assert.equal(providerRegistryVersion(), versionAfterOfflineSeed, "provider registry version stays stable once remembered catalogs are hydrated")

  await navigator.close()
})

test("row 2174: Stop failure on an Assistant held working by an accepted prompt is not swallowed as idle", async () => {
  const { navigator, latest, later } = setup([entry("k1")])
  await settle()

  const link = latest("k1")!
  const assistantAgent = { kernelId: kernelId("k1"), sessionId: "hidden-1", agentId: "helper-1" }
  let hangStopReads = false
  link.answer = request => {
    if ("GetRoomListSnapshot" in request) {
      return reply({
        ...snapshot([]),
        assistants: [{
          assistant_id: "asst-1",
          name: "Helper",
          provider: "codex",
          is_default: true,
          thread: { session_id: "hidden-1", agent_id: "helper-1" },
          created_at_ms: 1,
          activity: "idle",
        }],
      })
    }
    if ("AttachSessionView" in request) {
      return { SessionViewAttached: { attachment: { id: "att-1", session_id: "hidden-1" } } }
    }
    if ("SubmitPrompt" in request) {
      return { PromptSubmitted: { session_id: "hidden-1", outcome: { Started: { prompt: { id: "prompt-1", target_agent_id: "helper-1" } } } } }
    }
    if ("GetSessionState" in request && hangStopReads) {
      return new Promise(() => {})
    }
    return {}
  }
  link.setStatus({ state: "ready", protocol: 1041 })
  await settle()

  // Submit a prompt to the Assistant so visibleAssistants holds it working while raw inventory still reports idle.
  await navigator.prompts.submit({ kind: "agent", source: "explicit", agent: assistantAgent }, "hello", [])
  assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "working")

  // Drop the pending row (as happens once the turn appears in the transcript) while the working hold stays active.
  navigator.prompts.pending.update(() => [])
  assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "working")

  // Hold the machine and press Stop: once the settle timer fires, Stop must record the failure rather than dropping it as idle.
  hangStopReads = true
  navigator.stops.stop(assistantAgent, turnOnlyStop)
  await later(10_000)

  const failure = navigator.prompts.failures.get().find(row => row.action === "stop" && row.agent.agentId === "helper-1")
  assert.ok(failure, "Stop failure is recorded while visibleAssistants holds the Assistant working")
  assert.equal(failure.cause.kind, "refused")

  await navigator.close()
})

test("row 2174: outstanding Stop survives machine offline and reconnects to read back still-running turn for Room and Assistant", async () => {
  const { virtualClock } = await import("./test-support.js")
  for (const kind of ["room", "assistant"] as const) {
    const clock = virtualClock()
    const directory = new FakeDirectory()
    directory.entries = [entry("k1")]
    const links: FakeLink[] = []
    const target = kind === "room"
      ? { kernelId: kernelId("k1"), sessionId: "r1", agentId: "a1" }
      : { kernelId: kernelId("k1"), sessionId: "hidden-1", agentId: "helper-1" }
    let cancelPending = false
    let sessionStateRunning = true

    const attachAnswer = (l: FakeLink) => {
      l.answer = request => {
        if ("GetRoomListSnapshot" in request) {
          return reply({
            ...snapshot(kind === "room" ? [{ id: "r1", agents: [{ id: "a1", working: true }] }] : []),
            ...(kind === "assistant" ? {
              assistants: [{
                assistant_id: "asst-1",
                name: "Helper",
                provider: "codex",
                is_default: true,
                thread: { session_id: "hidden-1", agent_id: "helper-1" },
                created_at_ms: 1,
                activity: "working",
              }],
            } : {}),
          })
        }
        if ("AttachSessionView" in request) {
          return { SessionViewAttached: { attachment: { id: "att-1", session_id: target.sessionId } } }
        }
        if ("GetSessionState" in request) {
          return recordedSessionStateReply({
            session: {
              id: target.sessionId,
              agents: [{ id: target.agentId, provider: "codex" }],
              prompt_states: sessionStateRunning
                ? { [target.agentId]: { active_prompt: { id: "prompt-1", target_agent_id: target.agentId, status: "running" }, queued_prompts: [] } }
                : {},
            },
            agent_activity: { [target.agentId]: { status: sessionStateRunning ? "working" : "idle" } },
          })
        }
        if ("CancelActivePrompt" in request && cancelPending) {
          return new Promise(() => {})
        }
        return {}
      }
    }
    const navigator = startNavigator({
      directory,
      openKernelLink: id => {
        const link = new FakeLink(id)
        attachAnswer(link)
        links.push(link)
        return link
      },
      now: clock.now,
      schedule: clock.schedule,
      jitter: delay => delay,
    })
    try {
      await clock.advance(100)
      links.at(-1)!.setStatus({ state: "ready", protocol: 1041 })
      await clock.advance(100)

      // Press Stop while CancelActivePrompt hangs, then the machine becomes offline.
      cancelPending = true
      navigator.stops.stop(target, turnOnlyStop)
      await clock.advance(100)

      // Machine becomes offline: publishOnKernelChange republishes visibleAgents/visibleAssistants as idle,
      // which must NOT drop the outstanding Stop attempt before reconnect reads back the turn.
      links.at(-1)!.setStatus({ state: "unreachable", reason: "target daemon is not connected to relay" })
      directory.entries = [entry("k1", { presence: "offline" })]
      directory.changed()
      for (let second = 0; second < 90; second++) {
        await clock.advance(1_000)
        if (links.at(-1)!.status().state !== "unreachable") {
          links.at(-1)!.setStatus({ state: "unreachable", reason: "target daemon is not connected to relay" })
        }
      }
      if (kind === "room") assert.equal(navigator.agents.get()[kernelId("k1")]?.["r1"]?.[0]?.working, false, "room agent displays idle while offline")
      else assert.equal(navigator.assistants.get()[kernelId("k1")]?.[0]?.activity, "idle", "assistant displays idle while offline")
      assert.ok(
        navigator.stops.turns.get().some(row => row.agent.agentId === target.agentId),
        `${kind}: outstanding Stop attempt is preserved while machine is offline`,
      )

      // Machine comes back online while the original prompt is still running -> Stop must settle and report the failure.
      cancelPending = false
      directory.entries = [entry("k1", { presence: "online" })]
      directory.changed()
      await clock.advance(100)
      links.at(-1)!.setStatus({ state: "ready", protocol: 1041 })
      await clock.advance(15_000)

      const failure = navigator.prompts.failures.get().find(row => row.action === "stop" && row.agent.agentId === target.agentId)
      assert.ok(failure, `${kind}: reconnect reads back still-running turn and records Stop failure`)
      assert.equal(failure.cause.kind, "refused")

      // Going offline again must NOT dismiss an existing Stop failure either.
      links.at(-1)!.setStatus({ state: "unreachable", reason: "target daemon is not connected to relay" })
      directory.entries = [entry("k1", { presence: "offline" })]
      directory.changed()
      for (let second = 0; second < 90; second++) {
        await clock.advance(1_000)
        if (links.at(-1)!.status().state !== "unreachable") {
          links.at(-1)!.setStatus({ state: "unreachable", reason: "target daemon is not connected to relay" })
        }
      }
      assert.ok(
        navigator.prompts.failures.get().some(row => row.action === "stop" && row.agent.agentId === target.agentId),
        `${kind}: offline display state must not dismiss an existing Stop failure`,
      )
      sessionStateRunning = false
    } finally {
      await navigator.close()
    }
  }
})
