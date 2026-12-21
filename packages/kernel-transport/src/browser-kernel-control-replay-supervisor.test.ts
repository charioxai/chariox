// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { BrowserKernelControlReplaySupervisor } from "./browser-kernel-control-replay-supervisor.js"

test("control replay supervisor coalesces scheduled replays and adds bounded jitter", () => {
  const harness = controlReplayHarness({ random: () => 0.5 })

  harness.supervisor.schedule("closed", 2)
  harness.supervisor.schedule("closed again", 2)

  assert.equal(harness.timer.scheduled.length, 1)
  assert.equal(harness.timer.scheduled[0]?.delayMs, 375)
  assert.deepEqual(harness.logs[0], {
    level: "info",
    event: "relay_control_replay_scheduled",
    fields: {
      delayMs: 375,
      baseDelayMs: 250,
      jitterMs: 125,
      pendingRequestCount: 2,
      message: "closed",
      target: { daemon_id: "daemon-1" },
    },
  })
})

test("control replay supervisor resets backoff after successful replay", async () => {
  const harness = controlReplayHarness({ random: () => 0 })

  harness.supervisor.schedule("closed", 1)
  harness.timer.runNext()
  await flushMicrotasks()
  harness.supervisor.schedule("closed again", 1)

  assert.deepEqual(harness.replayCalls, [1])
  assert.equal(harness.logs[1]?.event, "relay_control_replay_sent")
  assert.equal(harness.timer.scheduled[0]?.delayMs, 250)
})

test("control replay supervisor backs off failed replay attempts", async () => {
  const harness = controlReplayHarness({
    random: () => 0,
    replayPendingControlRequests: async () => {
      throw new Error("still offline")
    },
  })

  harness.supervisor.schedule("closed", 1)
  harness.timer.runNext()
  await flushMicrotasks()

  assert.equal(harness.logs[1]?.event, "relay_control_replay_failed")
  assert.equal(harness.logs[2]?.event, "relay_control_replay_scheduled")
  assert.equal(harness.logs[2]?.fields.baseDelayMs, 500)
  assert.equal(harness.timer.scheduled[0]?.delayMs, 500)
})

test("control replay supervisor reschedules incomplete replay attempts", async () => {
  let pendingRequestCount = 2
  const harness = controlReplayHarness({
    random: () => 0,
    pendingControlRequestCount: () => pendingRequestCount,
    replayPendingControlRequests: async () => {
      pendingRequestCount = 1
      return 1
    },
  })

  harness.supervisor.schedule("closed", 2)
  harness.timer.runNext()
  await flushMicrotasks()

  assert.equal(harness.logs[1]?.event, "relay_control_replay_sent")
  assert.equal(harness.logs[2]?.event, "relay_control_replay_incomplete")
  assert.equal(harness.logs[2]?.fields.remainingPendingRequestCount, 1)
  assert.equal(harness.logs[3]?.event, "relay_control_replay_scheduled")
  assert.equal(harness.logs[3]?.fields.baseDelayMs, 500)
  assert.equal(harness.timer.scheduled[0]?.delayMs, 500)
})

test("requests already replayed on the live connection do not keep the replay loop running", async () => {
  // Long-poll credits are always pending; only unreplayed ones count as remaining.
  const harness = controlReplayHarness({
    random: () => 0,
    pendingControlRequestCount: () => 5,
    unreplayedControlRequestCount: () => 0,
    replayPendingControlRequests: async () => 5,
  })

  harness.supervisor.schedule("closed", 5)
  harness.timer.runNext()
  await flushMicrotasks()

  assert.deepEqual(harness.logs.map(log => log.event), ["relay_control_replay_scheduled", "relay_control_replay_sent"])
  assert.equal(harness.timer.scheduled.length, 0)
})

test("control replay supervisor clears pending timer and resets delay", () => {
  const harness = controlReplayHarness({ random: () => 0 })

  harness.supervisor.schedule("closed", 1)
  harness.supervisor.clear()
  harness.supervisor.schedule("closed again", 1)

  assert.equal(harness.timer.scheduled.length, 1)
  assert.equal(harness.timer.scheduled[0]?.delayMs, 250)
})

test("control replay supervisor suppresses stale replay side effects after clear", async () => {
  const replayGate: { resolve?: (value: number) => void } = {}
  const harness = controlReplayHarness({
    random: () => 0,
    pendingControlRequestCount: () => 1,
    replayPendingControlRequests: async () => new Promise<number>((resolve) => {
      replayGate.resolve = resolve
    }),
  })

  harness.supervisor.schedule("closed", 1)
  harness.timer.runNext()
  await flushMicrotasks()
  harness.supervisor.clear()

  assert.ok(replayGate.resolve)
  replayGate.resolve(1)
  await flushMicrotasks()

  assert.equal(harness.logs.some((log) => log.event === "relay_control_replay_sent"), false)
  assert.equal(harness.logs.some((log) => log.event === "relay_control_replay_failed"), false)
  assert.equal(harness.logs.some((log) => log.event === "relay_control_replay_incomplete"), false)
  assert.equal(harness.timer.scheduled.length, 0)
})

test("replay stops when interrupted requests settle amid continuous new traffic", async () => {
  let ids = ["interrupted"]
  const replayed: Array<ReadonlySet<string> | undefined> = []
  const harness = controlReplayHarness({
    random: () => 0,
    pendingControlRequestCount: () => ids.length,
    pendingControlRequestIds: () => ids,
    replayPendingControlRequests: async (batch) => { replayed.push(batch); return 1 },
  })
  harness.supervisor.schedule("closed", 1)
  harness.timer.runNext()
  await flushMicrotasks()
  // The interrupted reply arrives while the next display ACK is pending.
  ids = ["fresh-ack"]
  harness.timer.runNext()
  await flushMicrotasks()
  assert.equal(replayed.length, 1, "healthy ACKs must not extend the recovery batch")
  assert.deepEqual([...replayed[0]!], ["interrupted"])
  assert.equal(harness.timer.scheduled.length, 0)
  harness.supervisor.schedule("next real disconnect", 1)
  assert.equal(harness.timer.scheduled[0]?.delayMs, 250)
})

function controlReplayHarness(options: {
  readonly random?: () => number
  readonly unreplayedControlRequestCount?: () => number
  readonly pendingControlRequestCount?: () => number
  readonly pendingControlRequestIds?: () => readonly string[]
  readonly replayPendingControlRequests?: (batch?: ReadonlySet<string>) => Promise<number>
} = {}): {
  readonly supervisor: BrowserKernelControlReplaySupervisor
  readonly timer: FakeControlReplayTimer
  readonly logs: Array<{ level: string; event: string; fields: Record<string, unknown> }>
  readonly replayCalls: number[]
} {
  const timer = new FakeControlReplayTimer()
  const logs: Array<{ level: string; event: string; fields: Record<string, unknown> }> = []
  const replayCalls: number[] = []
  let pendingRequestCount = 1
  const dependencies = {
    pendingControlRequestCount: options.pendingControlRequestCount ?? (() => pendingRequestCount),
    unreplayedControlRequestCount: options.unreplayedControlRequestCount,
    pendingControlRequestIds: options.pendingControlRequestIds ?? (() => Array.from({length:(options.pendingControlRequestCount ?? (() => pendingRequestCount))()}, (_, i) => String(i))),
    replayPendingControlRequests: options.replayPendingControlRequests ?? (async () => {
      replayCalls.push(pendingRequestCount)
      const replayed = pendingRequestCount
      pendingRequestCount = 0
      return replayed
    }),
    safeRelayTarget: () => ({ daemon_id: "daemon-1" }),
    logTransport: (level: "debug" | "info" | "warn", event: string, fields: Record<string, unknown>) => logs.push({ level, event, fields }),
    timer,
    random: options.random ?? (() => 0),
  }
  const supervisor = new BrowserKernelControlReplaySupervisor(dependencies)
  return {
    supervisor,
    timer,
    logs,
    replayCalls,
  }
}

class FakeControlReplayTimer {
  readonly scheduled: Array<{ id: number; delayMs: number; callback: () => void }> = []
  private nextId = 1

  setTimeout(callback: () => void, delayMs: number): number {
    const id = this.nextId++
    this.scheduled.push({ id, delayMs, callback })
    return id
  }

  clearTimeout(timerId: number): void {
    const index = this.scheduled.findIndex((entry) => entry.id === timerId)
    if (index >= 0) {
      this.scheduled.splice(index, 1)
    }
  }

  runNext(): void {
    const entry = this.scheduled.shift()
    assert.ok(entry)
    entry.callback()
  }
}

async function flushMicrotasks(): Promise<void> {
  await Promise.resolve()
  await Promise.resolve()
}
