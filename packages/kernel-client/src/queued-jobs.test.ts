import assert from "node:assert/strict"
import test from "node:test"

import type { SessionProcess, SessionProcessState } from "./kernel-events.js"
import { queuedJobRate, queuedJobsForAgent } from "./queued-jobs.js"

const GIB = 2 ** 30
const row = (pid: number, agent: string, state: SessionProcessState): SessionProcess => ({
  process_id: `process-${pid}`, owner: { kind: "agent", id: agent }, pid, command: "sh",
  resident_set_bytes: 1, cpu_millis: 0, disk_io_bytes: null, disk_written_bytes: null, deleted_open_bytes: 0, outlived: false, age_ms: 0, sampled_at_ms: 0, state,
})

test("OF-22/23 remote eligibility and estimates are kernel state, hidden without eligibility", () => {
  const process = row(1, "a", { kind: "held", reason: "memory", position: 2, need_bytes: GIB, free_bytes: 0, command_line: "build", since_ms: 1 })
  const estimate = { amount_micros: 40000, currency: "USD", kind: "estimate" as const, memory_mib: 16384, minutes: 30 }
  const [job] = queuedJobsForAgent([{ ...process, remote_available: true, estimate }], "a")
  assert.equal(job!.rate, "≈ $0.04")
  assert.match(job!.rateDetail!, /16 GB, about 30 min/)
  assert.equal(job!.remoteAvailable, true)
  assert.equal(queuedJobsForAgent([{ ...process, remote_available: false, estimate }], "a")[0]!.rate, undefined)
})

test("an agent's waiting commands read as queued-job rows in line order", () => {
  const processes = [
    row(10, "a", { kind: "running" }),
    row(11, "a", { kind: "paused", reason: "memory", position: 1, need_bytes: 3 * GIB, free_bytes: GIB, command_line: "pnpm test", since_ms: 1 }),
    row(12, "a", { kind: "held", reason: "memory", position: 3, need_bytes: 6 * GIB, free_bytes: GIB, command_line: "cargo build --release", since_ms: 1 }),
    row(13, "b", { kind: "held", reason: "memory", position: 1, need_bytes: 9 * GIB, free_bytes: 2 * GIB, command_line: "make", since_ms: 1 }),
    row(14, "a", { kind: "held", reason: "disk", position: 1, need_bytes: 15 * GIB, free_bytes: 0, command_line: "docker build .", since_ms: 1 }),
    row(15, "a", { kind: "held", reason: "memory", position: 2, need_bytes: 6 * GIB, free_bytes: GIB, command_line: "", since_ms: 1 }),
  ]
  assert.deepEqual(queuedJobsForAgent(processes, "a").map(job => [job.command, job.wait]), [
    ["docker build .", "waiting for disk space, needs 15 GB"],
    ["sh", "waiting for memory, 2nd in line"],
    ["cargo build --release", "waiting for memory, 3rd in line"],
    ["pnpm test", "paused at the memory limit"],
  ])
  assert.deepEqual(queuedJobsForAgent(processes, "b").map(job => [job.wait, job.detail]), [
    ["waiting for memory, needs 9 GB", "Needs about 9 GB; 2 GB free"],
  ])
  assert.deepEqual(queuedJobsForAgent(processes, null), [])
})

test("handles invalid currency codes, non-finite sizes, and malformed queue positions without throwing", () => {
  const bad = row(Number.NaN, "a", {
    kind: "held",
    reason: "memory",
    position: Number.NaN,
    need_bytes: Number.NaN,
    free_bytes: Number.POSITIVE_INFINITY,
    command_line: "cargo test",
    since_ms: 1,
  })
  const good = row(2, "a", {
    kind: "held",
    reason: "memory",
    position: 2.8,
    need_bytes: 2 * GIB,
    free_bytes: GIB,
    command_line: "pnpm build",
    since_ms: 1,
  })
  const jobs = queuedJobsForAgent([
    {
      ...bad,
      remote_available: true,
      estimate: {
        amount_micros: Number.NaN,
        currency: "INVALID_CURRENCY",
        kind: "estimate",
        memory_mib: Number.NaN,
        minutes: Number.POSITIVE_INFINITY,
      },
    },
    good,
  ], "a")
  assert.deepEqual(jobs.map(job => job.command), ["pnpm build", "cargo test"])
  assert.equal(jobs[0]!.wait, "waiting for memory, 2nd in line")
  assert.equal(jobs[1]!.wait, "waiting for memory, 1st in line")
  assert.equal(jobs[1]!.detail, "Needs about 1 GB; 1 GB free")
  assert.equal(jobs[1]!.rate, "≈ < 0.01 INVALID_CURRENCY")
  assert.equal(jobs[1]!.rateDetail, "About < 0.01 INVALID_CURRENCY on a VM (1 GB)")
})

test("queuedJobRate never rounds a rental price down and keeps exact decimals below 1.00 and two decimals from 1.00 up", () => {
  const cases: readonly [number, string][] = [
    [6_500, "$0.0065/min"],
    [36_000, "$0.036/min"],
    [500_000, "$0.50/min"],
    [1_000_000, "$1.00/min"],
    [1_250_000, "$1.25/min"],
    [2_500_000, "$2.50/min"],
    [12_500_000, "$12.50/min"],
    [100_000_000, "$100.00/min"],
    [1_001_000, "$1.01/min"],
  ]
  for (const [amount_micros, expected] of cases) {
    const out = queuedJobRate({ amount_micros, currency: "USD", kind: "per_minute", memory_mib: 4096 })
    assert.equal(out.rate, expected, `amount_micros=${amount_micros}`)
  }
})
