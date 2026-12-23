// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import type { HealthProcess } from "../health/process-feed.js"
import { roomKey, type MachineNode, type RoomSamples } from "../machines/process-tree.js"
import { processChanges, samplesAfter } from "./process-changes.js"
import { useProcessActions } from "./use-process-actions.js"

const kernel = "k-1" as KernelId, room = roomKey(kernel, "r-1")
const row = (process_id: string, agent: string, state: HealthProcess["state"] = { kind: "running" }) => ({ process_id, pid: 1, command: "sleep", owner: { kind: "agent", id: agent }, resident_set_bytes: 0, cpu_millis: 0, age_ms: 0, sampled_at_ms: 0, disk_io_bytes: null, state }) as HealthProcess
const samples: RoomSamples = { [room]: [row("p-1", "a-1"), row("p-2", "a-1", { kind: "held", reason: "memory", position: 1, need_bytes: 1, free_bytes: 0, command_line: "make" } as HealthProcess["state"]), row("p-3", "a-2")] }
const node = (process: HealthProcess | null, agent = "a-1") => ({ id: process?.process_id ?? agent, kind: process ? "process" : "owner", label: "x", state: "Running", rows: [], children: [], target: { kernel, room: "r-1", owner: { kind: "agent", id: agent } }, ...(process ? { process } : {}) }) as MachineNode

async function actions(t: TestContext) {
  const said: string[] = [], answers: ((value: unknown) => void)[] = [], refusals: ((error: Error) => void)[] = []
  const navigator = { requestKernel: () => new Promise((resolve, reject) => { answers.push(resolve); refusals.push(reject) }) } as unknown as Navigator
  t.mock.timers.enable({ apis: ["setTimeout"] })
  let current!: ReturnType<typeof useProcessActions>
  const Probe = () => { current = useProcessActions(navigator, message => said.push(message)); return null }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<Probe/>))
  const shown = () => (samplesAfter(samples, processChanges(navigator).get())[room] ?? []).map(process => `${process.process_id} ${process.state.kind}`)
  return { navigator, current: () => current, said, answers, refusals, shown }
}

test("a stopped command leaves the list with the press, before the machine answers, and stays away once it said yes", async t => {
  const at = await actions(t), rows = samples[room]!
  const stopping = at.current().stop(node(rows[0]!))
  assert.deepEqual(at.shown(), ["p-2 held", "p-3 running"])
  at.answers[0]!({ SessionProcessesStopped: {} })
  assert.equal(await stopping, true)
  assert.deepEqual(at.shown(), ["p-2 held", "p-3 running"])
  assert.deepEqual(at.said, [])
})

test("a refused stop brings the command back and says why", async t => {
  const at = await actions(t), rows = samples[room]!
  const stopping = at.current().stop(node(rows[0]!))
  at.refusals[0]!(new Error("not connected"))
  assert.equal(await stopping, false)
  assert.deepEqual(at.shown(), ["p-1 running", "p-2 held", "p-3 running"])
  assert.equal(at.said.length, 1)
})

test("a waiting command runs with the press; stopping an agent's commands leaves the others alone", async t => {
  const at = await actions(t), rows = samples[room]!
  void at.current().start(node(rows[1]!))
  assert.deepEqual(at.shown(), ["p-1 running", "p-2 running", "p-3 running"])
  void at.current().stop({ ...node(null), children: [node(rows[0]!), node(rows[1]!)] })
  assert.deepEqual(at.shown(), ["p-3 running"])
  const later = { ...samples, [room]: [...rows, row("p-4", "a-1")] }
  assert.deepEqual(samplesAfter(later, processChanges(at.navigator).get())[room]!.map(process => process.process_id), ["p-3", "p-4"], "a command the agent starts afterwards is shown")
  for (const answer of at.answers) answer({ SessionProcessesStopped: {}, SessionProcessStartedNow: {} })
})

test("a command the machine still lists ten seconds after its yes is shown again", async t => {
  const at = await actions(t), rows = samples[room]!
  const stopping = at.current().stop(node(rows[0]!))
  at.answers[0]!({ SessionProcessesStopped: {} }); await stopping
  t.mock.timers.tick(9_999)
  assert.deepEqual(at.shown(), ["p-2 held", "p-3 running"])
  t.mock.timers.tick(1)
  assert.deepEqual(at.shown(), ["p-1 running", "p-2 held", "p-3 running"])
})

test("Kill all pressed again before the first answer: each press takes back and ends its own change", async t => {
  const at = await actions(t), rows = samples[room]!, later = { ...samples, [room]: [...rows, row("p-4", "a-1")] }
  const left = () => samplesAfter(later, processChanges(at.navigator).get())[room]!.map(process => process.process_id)
  const owner = { ...node(null), children: [node(rows[0]!), node(rows[1]!)] }
  const first = at.current().stop(owner), second = at.current().stop({ ...owner, children: [node(row("p-4", "a-1"))] })
  assert.deepEqual(left(), ["p-3"])
  at.answers[1]!({ SessionProcessesStopped: {} }); await second
  at.refusals[0]!(new Error("not connected")); assert.equal(await first, false)
  assert.deepEqual(left(), ["p-1", "p-2", "p-3"], "the refused press gives its commands back")
  t.mock.timers.tick(10_000)
  assert.deepEqual(left(), ["p-1", "p-2", "p-3", "p-4"], "the confirmed one is believed for ten seconds")
  assert.equal(at.said.length, 1); assert.doesNotMatch(at.said[0]!, /Try again\.:/)
})
