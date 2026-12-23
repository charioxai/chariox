import assert from "node:assert/strict"
import test from "node:test"
import { createSessionProcessController, sessionProcessLines } from "./session-process-controller.js"
import type { SessionProcess } from "@chariox/kernel-client/kernel-events"
const row = (pid: number, sampled = Date.now()): SessionProcess => ({ process_id: `process-${pid}`, owner: {kind: "agent", id: "agent-a"}, pid, command: "python3", resident_set_bytes: 1048576, cpu_millis: 250, disk_io_bytes: null, disk_written_bytes: null, deleted_open_bytes: 0, outlived: false, age_ms: 12000, sampled_at_ms: sampled, state: {kind: "running"} })

test("process rows expose owners and resources and exclude stale samples", () => {
  const lines = sessionProcessLines([row(123, 10000), row(456, 1)], 50000)
  assert.match(lines.join("\n"), /agent:agent-a.*123.*python3.*1.0 MiB.*25.0%.*52s/)
  assert.doesNotMatch(lines.join("\n"), /456/)
})

// The kernel sends a quiet process once and again after 30 s, not every sample: the age is read from the sample time.
test("a quiet process stays listed and its age keeps growing between samples", () => {
  const sampled = 100_000
  const early = sessionProcessLines([row(123, sampled)], sampled + 1000).join("\n")
  const later = sessionProcessLines([row(123, sampled)], sampled + 31_000).join("\n")
  assert.match(early, /123.*13s/)
  assert.match(later, /123.*43s/)
})

test("the live process panel refreshes samples, scrolls, and stops refreshing on close", async () => {
  let rows = [row(123), row(456)]
  let renderCount = 0
  const timers: Array<() => void> = []
  const panel = createSessionProcessController({ processes: () => rows, sessionId: () => "room-probe", readRoomProcesses: async () => [], ownerLabel: row => row.owner.id, render: () => { renderCount++ }, schedule: callback => timers.push(callback), pageSize: () => 2 })
  panel.open()
  await new Promise<void>(resolve => setImmediate(resolve))
  assert.match(panel.visibleLines().join("\n"), /123/)
  panel.handleKey({name: "down"}); panel.handleKey({name: "down"})
  assert.match(panel.visibleLines().join("\n"), /456/)
  rows = [row(789), row(800)]
  timers.shift()!()
  await new Promise<void>(resolve => setImmediate(resolve))
  assert.match(panel.visibleLines().join("\n"), /800/)
  panel.close()
  const afterClose = renderCount
  timers.shift()!()
  assert.equal(renderCount, afterClose)
})

test("the process overlay includes terminal jobs from Room resources", async () => {
  const terminal: SessionProcess = { ...row(321), owner: { kind: "terminal", id: "term-probe" } }
  const reads: string[] = []
  const deps = {
    processes: () => [row(123)],
    sessionId: () => "room-probe",
    readRoomProcesses: async (sessionId: string) => {
      reads.push(sessionId)
      return [terminal, row(444)]
    },
    ownerLabel: (process: SessionProcess) => process.owner.id,
    render: () => {},
    schedule: () => {},
    pageSize: () => 20,
  }
  const panel = createSessionProcessController(deps)
  panel.open()
  await new Promise<void>(resolve => setImmediate(resolve))
  const visible = panel.visibleLines().join("\n")
  assert.match(visible, /term-probe.*321/)
  assert.match(visible, /agent-a.*123/)
  assert.doesNotMatch(visible, /444/)
  assert.deepEqual(reads, ["room-probe"])
  panel.close()
})

test("session process controller guards non-finite metrics, NaN pageSize, and resolves superseded confirmation on open", async () => {
  const badRow = {
    ...row(999, 50_000),
    resident_set_bytes: Number.NaN,
    cpu_millis: Number.POSITIVE_INFINITY,
    age_ms: Number.NaN,
  }
  const rendered = sessionProcessLines([badRow], 50_000).join("\n")
  assert.match(rendered, /0\.0 MiB.*0\.0%.*0s/)

  const panel = createSessionProcessController({
    processes: () => [row(123)],
    sessionId: () => "room-probe",
    readRoomProcesses: async () => [],
    ownerLabel: (p) => p.owner.id,
    render: () => {},
    schedule: () => {},
    pageSize: () => Number.NaN,
  })
  const confirmPromise = panel.confirmAgentStop("agent-a")
  panel.open()
  assert.equal(await confirmPromise, false)
  assert.equal(panel.confirming(), false)
  panel.handleKey({ name: "pagedown" })
  assert.ok(panel.visibleLines().length >= 2)
  panel.close()
})
