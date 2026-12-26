// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { applyDirectory, applyLinkStatus, connectivityLabel, kernelConnectivity, noKernels } from "./kernels-store.js"
import { navigatorOutline } from "./outline.js"
import { entry, kernelId, snapshot } from "./test-support.js"
import { applySnapshot as applyAgentsSnapshotFor, noAgents } from "./agents-store.js"
import { applySnapshot as applyRoomsSnapshotFor, noRooms } from "./rooms-store.js"

test("each link state has its own plain label and an expired token says who to ask", () => {
  const labels = (link: Parameters<typeof applyLinkStatus>[2], issuer: "cloud" | "kernel" | "pasted" = "cloud") => {
    const state = applyLinkStatus(applyDirectory(noKernels, [entry("k1", { issuer })]), kernelId("k1"), link)
    return connectivityLabel(kernelConnectivity(state.byId.k1!))
  }
  assert.equal(labels(null), "Connecting…")
  assert.equal(labels({ state: "ready", protocol: null }), "Connected")
  assert.equal(labels({ state: "access-expired", issuer: "cloud" }, "cloud"), "Signed out")
  assert.match(labels({ state: "access-expired", issuer: "pasted" }, "pasted"), /Paste a new one/)
  assert.match(labels({ state: "access-expired", issuer: "kernel" }, "kernel"), /Pair with the machine/)
})

test("a link status for a machine that is not listed changes nothing", () => {
  const state = applyDirectory(noKernels, [entry("k1")])
  assert.equal(applyLinkStatus(state, kernelId("zz"), { state: "ready", protocol: 1 }), state)
})

test("the outline groups Rooms by machine and Project, with agents and Workflows, newest Room first", () => {
  const kernels = applyDirectory(noKernels, [entry("k1", { displayName: "studio" }), entry("k2", { displayName: "Laptop", presence: "offline" })])
  const listed = snapshot([
    { id: "new", alias: "New", lastActive: 5, created: 2, agents: [{ id: "a2", alias: "reviewer", created: 2 }, { id: "a3", created: 1, unread: true }], workflows: [{ id: "w1", alias: "Release" }] },
    { id: "old", alias: "Old", lastActive: 50, created: 1, agents: [{ id: "a1" }] },
    { id: "loose", project: "gone", created: 2 },
    { id: "ended", ended: true },
  ], [{ id: "p1", name: "Main", created_at_ms: 3 }, { id: "p2", name: "Empty", created_at_ms: 1 }])
  const rooms = applyRoomsSnapshotFor(noRooms, kernelId("k1"), listed)
  const agents = applyAgentsSnapshotFor(noAgents, kernelId("k1"), listed)
  const outline = navigatorOutline(kernels, rooms, agents)
  assert.deepEqual(outline.map(kernel => [kernel.name, kernel.connectivity.state]), [["Laptop", "offline"], ["studio", "connecting"]], "machines are listed by name, whatever order the control plane gave")
  const studio = outline[1]!
  assert.deepEqual(studio.projects.map(project => [project.name, project.rooms.map(entry => entry.room.title)]), [
    ["Main", ["New", "Old"]],
    ["No Project", ["loose"]],
    ["Empty", []],
  ])
  const newest = studio.projects[0]!.rooms[0]!
  assert.deepEqual(newest.agents.map(agent => [agent.id, agent.name, agent.unread, agent.status]), [["a3", "a3", true, "unread"], ["a2", "reviewer", false, "idle"]])
  assert.deepEqual(newest.workflows.map(workflow => workflow.name), ["Release"])
  assert.equal(newest.room.status, "unread")
  assert.equal(newest.room.unreadAgentCount, 1)
  assert.equal(studio.unreadAgentCount, 1)
  assert.equal(outline[0]!.roomList.state, "loading", "a machine nothing was read from shows a loading list")
})

test("an agent without an alias is named by its provider and short reference, then by its id", () => {
  const listed = snapshot([{ id: "r", agents: [{ id: "agent-long-id", ref: "f076dab0", created: 1 }, { id: "agent-plain", created: 2 }, { id: "agent-named", alias: "reviewer", ref: "x", created: 3 }] }])
  const agents = applyAgentsSnapshotFor(noAgents, kernelId("k1"), listed)
  assert.deepEqual(agents.k1!.r!.map(agent => agent.name), ["codex f076dab0", "agent-plain", "reviewer"])
})

test("an agent's place is its worktree branch in a repository, else its directory, and its slice when it has one", () => {
  const listed = snapshot([
    { id: "git", repository: "ready", agents: [{ id: "a", branch: "codex/wayfinder-pilot", directory: "/work/app", slice: "Review intake" }, { id: "b", directory: "/work/app" }] },
    { id: "plain", repository: "not-repository", agents: [{ id: "a", branch: "ignored", directory: "/home/me/notes" }, { id: "b" }] },
  ])
  const agents = applyAgentsSnapshotFor(noAgents, kernelId("k1"), listed)
  assert.deepEqual(agents.k1!.git!.map(agent => [agent.location, agent.slice]), [[{ kind: "branch", label: "codex/wayfinder-pilot" }, "Review intake"], [{ kind: "directory", label: "/work/app" }, null]])
  assert.deepEqual(agents.k1!.plain!.map(agent => [agent.location, agent.slice]), [[{ kind: "directory", label: "/home/me/notes" }, null], [null, null]])
})

test("an agent names the machine it runs on and when the machine created it", () => {
  const agents = applyAgentsSnapshotFor(noAgents, kernelId("k1"), snapshot([{ id: "r", agents: [{ id: "a", runsOn: "k2", created: 7 }, { id: "b", created: 9 }] }]))
  assert.deepEqual(agents.k1!.r!.map(agent => [agent.runsOnKernelId, agent.createdAtMs]), [["k2", 7], [null, 9]])
})

test("a Room's status is error, then working, then unread, then idle", () => {
  const listed = snapshot([
    { id: "e", agents: [{ id: "a", error: true }, { id: "b", working: true }] },
    { id: "w", agents: [{ id: "a", working: true }, { id: "b", unread: true }] },
    { id: "u", agents: [{ id: "a", unread: true }] },
    { id: "i", agents: [{ id: "a" }] },
  ])
  const rooms = applyRoomsSnapshotFor(noRooms, kernelId("k1"), listed)
  assert.deepEqual(Object.fromEntries(rooms.k1!.rooms.map(room => [room.id, room.status])), { e: "error", w: "working", u: "unread", i: "idle" })
})

test("UX-STOP-TURN an agent that is working and also carries an error mark is still working", () => {
  const listed = applyAgentsSnapshotFor(noAgents, kernelId("k1"), snapshot([{ id: "r", agents: [{ id: "a", working: true, error: true }, { id: "b" }] }]))
  const [a, b] = listed.k1!.r!
  assert.deepEqual([a!.status, a!.working, b!.working], ["error", true, false])
})


test("S-01 a Room with a kernel-reported pending interaction needs input", () => {
  const before = snapshot([{ id: "r", agents: [{ id: "a", working: true }] }])
  const listed = { ...before, sessions: before.sessions.map(room => ({ ...room, activity: Object.assign({ working_agent_count: 1 }, { pending_interaction_count: 1 }) })) }
  assert.equal(applyRoomsSnapshotFor(noRooms, kernelId("k1"), listed).k1!.rooms[0]!.status, "needs-input")
})

test("offline and retry labels describe the central display state", () => {
  assert.equal(connectivityLabel({ state: "reconnecting", reason: "retrying" }), "Reconnecting…")
  assert.equal(connectivityLabel({ state: "unreachable", reason: "failed" }), "Cannot reach the machine")
  assert.equal(connectivityLabel({ state: "offline" }), "Offline")
})

test("MP-08 / MP-09 / MP-10 / MP-11 Projects follow their most recent active Room and keep creation ties", () => {
  const kernels = applyDirectory(noKernels, [entry("k1")])
  const listed = { ...snapshot([
    { id: "r1", project: "old", lastActive: 10 }, { id: "r2", project: "recent", lastActive: 50 },
  ]), projects: [
    { id: "old", name: "Old", created_at_ms: 1 }, { id: "recent", name: "Recent", created_at_ms: 2 },
    { id: "pin-b", name: "Pinned B", pinned: true, pinned_at_ms: 20, created_at_ms: 3 }, { id: "pin-a", name: "Pinned A", pinned: true, pinned_at_ms: 10, created_at_ms: 4 },
  ] }
  const outline = (value: typeof listed) => navigatorOutline(kernels, applyRoomsSnapshotFor(noRooms, kernelId("k1"), value), noAgents)[0]!
  assert.deepEqual(outline(listed).projects.map(project => project.id), ["pin-a", "pin-b", "recent", "old"])
  assert.deepEqual(outline({ ...listed, projects: [...listed.projects].reverse(), sessions: [...listed.sessions].reverse() }).projects.map(project => project.id), ["pin-a", "pin-b", "recent", "old"])
})

test("MP-08 / MP-09 / MP-10 / MP-11 names depend on the session alias, never workspace labels or presence", () => {
  const first = { ...snapshot([{ id: "r1", alias: "coordinator-b3fast" }, { id: "r2", alias: "tmp-4499" }]), sessions: snapshot([{ id: "r1", alias: "coordinator-b3fast" }, { id: "r2", alias: "tmp-4499" }]).sessions.map(session => ({ ...session, created_at_ms: 1, directory: "/tmp/one", worktree_label: "one", last_used_at_ms: 100 })) }
  const second = { ...first, sessions: [...first.sessions].reverse().map(session => ({ ...session, directory: "/tmp/two", worktree_label: "two", last_used_at_ms: 999999 })) }
  const names = (value: typeof first) => applyRoomsSnapshotFor(noRooms, kernelId("k1"), value).k1!.rooms.map(room => [room.id, room.title])
  assert.deepEqual(names(first), names(second))
})

test("a device that went offline shows the machine reconnecting at once, and never red while it is offline", () => {
  const listed = applyLinkStatus(applyDirectory(noKernels, [entry("k1")]), kernelId("k1"), { state: "ready", protocol: 1 }, 1_000)
  const lost = applyLinkStatus(listed, kernelId("k1"), { state: "reconnecting", reason: "This device is offline.", networkOffline: true, attemptFailed: true }, 2_000)
  assert.equal(kernelConnectivity(lost.byId.k1!).state, "reconnecting", "the browser's own offline signal is certain: no grace")
  const later = applyLinkStatus(applyLinkStatus(lost, kernelId("k1"), { state: "reconnecting", reason: "This device is offline.", networkOffline: true, attemptFailed: true }, 40_000), kernelId("k1"), { state: "reconnecting", reason: "This device is offline.", networkOffline: true, attemptFailed: true }, 70_000)
  assert.equal(kernelConnectivity(later.byId.k1!).state, "reconnecting", "the machine is not known to be gone while this device has no network")
  const back = applyLinkStatus(later, kernelId("k1"), { state: "ready", protocol: 1 }, 71_000)
  assert.equal(kernelConnectivity(back.byId.k1!).state, "connected")
})

test("row 2162 a relay target-not-connected status leaves connected immediately without grace, still settles unreachable, and recovers on ready", () => {
  const listed = applyLinkStatus(applyDirectory(noKernels, [entry("k1")]), kernelId("k1"), { state: "ready", protocol: 1100 }, 1_000)
  assert.equal(kernelConnectivity(listed.byId.k1!).state, "connected")
  const away = applyLinkStatus(
    listed,
    kernelId("k1"),
    { state: "reconnecting", reason: "target daemon is not connected to relay (code=target_not_connected retryable=true)", transportReady: true },
    2_000,
  )
  assert.equal(kernelConnectivity(away.byId.k1!).state, "reconnecting", "relay target-away is certain: dot must not stay green during grace")
  const failed = applyLinkStatus(
    applyLinkStatus(away, kernelId("k1"), { state: "reconnecting", reason: "target daemon is not connected to relay", attemptFailed: true }, 40_000),
    kernelId("k1"),
    { state: "reconnecting", reason: "target daemon is not connected to relay", attemptFailed: true },
    70_000,
  )
  assert.equal(kernelConnectivity(failed.byId.k1!).state, "unreachable", "unlike device networkOffline, target-away still settles unreachable after repeated failures")
  const back = applyLinkStatus(failed, kernelId("k1"), { state: "ready", protocol: 1100 }, 71_000)
  assert.equal(kernelConnectivity(back.byId.k1!).state, "connected")
})
