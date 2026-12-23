// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { applyDirectory, applyLinkStatus, noKernels, type KernelsState } from "./kernels-store.js"
import { applySnapshot, noRooms, roomSummary, type RoomsState } from "./rooms-store.js"
import { noResponsiblePaging, projectKey, responsibleChoices, responsibleRow, roomAge, roomKey } from "./responsible-choices.js"
import { entry, kernelId, snapshot } from "./test-support.js"
import type { InventorySessionSource } from "../inventory/public-snapshot.js"

const minute = 60_000
type Room = Parameters<typeof snapshot>[0][number]
const room = (id: string, ago: number, agents: string[], extra: Partial<Room> = {}): Room => ({ id, alias: `Room ${id}`, lastActive: 10_000_000 - ago * minute, agents: agents.map(name => ({ id: `${id}-${name}`, alias: name })), ...extra })

function stores(kernels: { readonly id: string; readonly name?: string; readonly state?: "connected" | "offline" | "reconnecting" | "unreachable"; readonly rooms: Room[]; readonly projects?: { id: string; name: string }[] }[]): { kernels: KernelsState; rooms: RoomsState } {
  let known = applyDirectory(noKernels, kernels.map(kernel => entry(kernel.id, { displayName: kernel.name ?? kernel.id, presence: kernel.state === "offline" ? "offline" : "online" })), 1_000)
  let rooms = noRooms
  for (const kernel of kernels) {
    const state = kernel.state ?? "connected"
    if (state === "connected" || state === "reconnecting") known = applyLinkStatus(known, kernelId(kernel.id), { state: "ready", protocol: 1016 }, 1_000)
    if (state === "reconnecting") known = applyLinkStatus(known, kernelId(kernel.id), { state: "reconnecting", reason: "dropped", attemptFailed: true }, 8_000)
    if (state === "unreachable") for (const [status, at] of [[{ state: "reconnecting", reason: "no answer", attemptFailed: true }, 1_000], [{ state: "unreachable", reason: "no answer" }, 2_000], [{ state: "unreachable", reason: "no answer" }, 40_000]] as const) known = applyLinkStatus(known, kernelId(kernel.id), status, at)
    rooms = applySnapshot(rooms, kernelId(kernel.id), snapshot(kernel.rooms, kernel.projects))
  }
  return { kernels: known, rooms }
}
const choose = (state: { kernels: KernelsState; rooms: RoomsState }, search = "", paging = noResponsiblePaging, home = "this") => responsibleChoices(state.rooms, state.kernels, kernelId(home), search, paging)

test("wfresponsible a Room lists its top-level agents by name", () => {
  const summary = roomSummary(kernelId("k"), { id: "r", agents: [{ id: "a1", alias: "orch12" }, { id: "a2", agent_ref: "7", provider: "claude" }, { id: "a3" }] } as unknown as InventorySessionSource)
  assert.deepEqual(summary.agents, [{ id: "a1", name: "orch12" }, { id: "a2", name: "claude 7" }, { id: "a3", name: "a3" }])
})

test("wfresponsible the picker orders machines, projects and Rooms and keeps the person row first", () => {
  const state = stores([
    { id: "zeta", name: "Zeta", rooms: [room("z1", 5, ["zed"])] },
    { id: "this", name: "Executor", rooms: [room("old", 300, ["a"], { project: "p2" }), room("new", 1, ["b"], { project: "p2" }), room("loose", 50, ["c"], { project: "none" }), room("mid", 20, ["d"], { project: "p1" })], projects: [{ id: "p1", name: "Chariox" }, { id: "p2", name: "Billing" }] },
    { id: "alpha", name: "Alpha", rooms: [room("x1", 2, ["x"])] },
  ])
  const choices = choose(state)
  assert.equal(choices.you, true)
  assert.deepEqual(choices.machines.map(machine => [machine.name, machine.thisMachine]), [["Executor", true], ["Alpha", false], ["Zeta", false]], "this machine first, then by name")
  const executor = choices.machines[0]!
  assert.deepEqual(executor.projects.map(project => project.name), ["Billing", "Chariox", "No project"], "projects by their latest Room; the Rooms of no project last")
  assert.deepEqual(executor.projects[0]!.rooms.map(entry => [entry.id, entry.agents.map(agent => agent.name)]), [["new", ["b"]], ["old", ["a"]]], "Rooms by last activity, newest first")
})

test("wfresponsible the most recent Room of a machine opens by default and the person flips the rest", () => {
  const state = stores([{ id: "this", rooms: [room("a", 1, ["x"]), room("b", 9, ["y"])] }])
  const open = (choices: ReturnType<typeof choose>) => choices.machines[0]!.projects.flatMap(project => project.rooms).map(entry => [entry.id, entry.open])
  assert.deepEqual(open(choose(state)), [["a", true], ["b", false]])
  assert.deepEqual(open(choose(state, "", { extra: {}, flipped: [roomKey("this", "a"), roomKey("this", "b")] })), [["a", false], ["b", true]])
})

test("wfresponsible five Rooms per project, then Show older adds ten and counts what is left", () => {
  const rooms = Array.from({ length: 22 }, (_, index) => room(`r${index}`, index + 1, ["agent"]))
  const state = stores([{ id: "this", rooms }])
  const project = (paging = noResponsiblePaging) => choose(state, "", paging).machines[0]!.projects[0]!
  assert.deepEqual([project().rooms.length, project().older], [5, 17])
  const key = projectKey("this", "p1")
  assert.deepEqual([project({ extra: { [key]: 10 }, flipped: [] }).rooms.length, project({ extra: { [key]: 10 }, flipped: [] }).older], [15, 7])
  assert.deepEqual([project({ extra: { [key]: 20 }, flipped: [] }).rooms.length, project({ extra: { [key]: 20 }, flipped: [] }).older], [22, 0])
  assert.deepEqual(project().rooms.map(entry => entry.id), ["r0", "r1", "r2", "r3", "r4"], "the newest five stay")
})

test("wfresponsible a search flattens: matches by agent, Room, project and machine, all open, no paging", () => {
  const rooms = Array.from({ length: 12 }, (_, index) => room(`r${index}`, index + 1, index === 9 ? ["needle", "other"] : ["agent"]))
  const state = stores([{ id: "this", name: "Executor", rooms }, { id: "far", name: "Build host", rooms: [room("f1", 3, ["builder"], { project: "p9" })], projects: [{ id: "p9", name: "Reviewer" }] }])
  const byAgent = choose(state, "needle")
  assert.equal(byAgent.you, false, "the person row does not match")
  assert.deepEqual(byAgent.machines.map(machine => machine.name), ["Executor"])
  assert.deepEqual(byAgent.machines[0]!.projects[0]!.rooms.map(entry => [entry.id, entry.open, entry.agents.map(agent => agent.name)]), [["r9", true, ["needle"]]], "only the matching agent, its Room open, beyond the first five")
  assert.equal(byAgent.machines[0]!.projects[0]!.older, 0)
  assert.deepEqual(choose(state, "room r3").machines[0]!.projects[0]!.rooms.map(entry => entry.id), ["r3"], "by Room name")
  assert.deepEqual(choose(state, "reviewer").machines.map(machine => machine.name), ["Build host"], "by project name")
  assert.deepEqual(choose(state, "build").machines.map(machine => machine.name), ["Build host"], "by machine name")
  assert.deepEqual(choose(state, "executor needle").machines[0]!.projects[0]!.rooms.map(entry => entry.id), ["r9"], "words narrow together")
  assert.equal(choose(state, "you").you, true)
})

test("wfresponsible offline machines are not listed; a reconnecting one stays", () => {
  const state = stores([
    { id: "this", name: "Executor", rooms: [room("a", 1, ["x"])] },
    { id: "gone", name: "Offline box", state: "offline", rooms: [room("g", 1, ["lost"])] },
    { id: "slow", name: "Slow box", state: "reconnecting", rooms: [room("s", 1, ["still-here"])] },
    { id: "cut", name: "Cut box", state: "unreachable", rooms: [room("c", 1, ["cut-off"])] },
  ])
  assert.deepEqual(choose(state).machines.map(machine => machine.name), ["Executor", "Slow box"])
  assert.deepEqual(choose(state, "lost").machines, [], "a search does not bring an offline machine back")
})

test("wfresponsible a machine with no agents is not listed and a Room with none is skipped", () => {
  const state = stores([{ id: "this", rooms: [room("empty", 1, []), room("full", 2, ["a"])] }, { id: "bare", rooms: [room("none", 1, [])] }])
  const choices = choose(state)
  assert.deepEqual(choices.machines.map(machine => machine.kernelId), ["this"])
  assert.deepEqual(choices.machines[0]!.projects[0]!.rooms.map(entry => entry.id), ["full"])
})

test("wfresponsible the panel row names the agent with its place, also after its machine went offline or its agent is gone", () => {
  const live = stores([{ id: "this", name: "Executor", rooms: [room("a", 1, ["orch12"], { project: "p1" })], projects: [{ id: "p1", name: "Chariox" }] }])
  const chosen = { kind: "agent", kernel_id: "this", room_id: "a", agent_id: "a-orch12", label: "orch12 (old name)" } as const
  assert.deepEqual(responsibleRow({ kind: "person" }, live.kernels, live.rooms), { name: "You", place: "" })
  assert.deepEqual(responsibleRow(chosen, live.kernels, live.rooms), { name: "orch12", place: "Executor · Chariox · Room a" }, "the live name wins over the label")
  const offline = stores([{ id: "this", name: "Executor", state: "offline", rooms: [room("a", 1, ["orch12"], { project: "p1" })], projects: [{ id: "p1", name: "Chariox" }] }])
  assert.deepEqual(responsibleRow(chosen, offline.kernels, offline.rooms), { name: "orch12", place: "Executor · Chariox · Room a" }, "an offline machine keeps the chosen agent")
  assert.deepEqual(choose(offline).machines, [], "while the picker does not list it")
  const removed = stores([{ id: "this", name: "Executor", rooms: [room("a", 1, ["someone"])] }])
  assert.deepEqual(responsibleRow(chosen, removed.kernels, removed.rooms), { name: "orch12 (old name)", place: "Executor · Main · Room a" }, "an agent that is gone reads by its label")
  assert.deepEqual(responsibleRow(chosen, noKernels, noRooms), { name: "orch12 (old name)", place: "" }, "nothing known of the place")
})

test("wfresponsible a Room's last activity reads now, minutes, hours or days", () => {
  const now = 100 * 24 * 60 * minute
  assert.deepEqual([0, 30_000, 12 * minute, 3 * 60 * minute + 5, 26 * 60 * minute, 2 * 24 * 60 * minute + 9].map(ago => roomAge(now - ago, now)), ["now", "now", "12m", "3h", "1d", "2d"])
  assert.equal(roomAge(0, now), "", "a Room with no activity time shows none")
})
