// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Polling drill (A0): what the new UI asks each kernel for, per minute, when it sits idle in a visible tab and in a hidden one.
// The Navigator is the real one, over fake links and a fake clock; the liveness timing is the product default. The numbers it
// prints are the request budget the polling slices bring down.
import assert from "node:assert/strict"
import test from "node:test"

import { startNavigator } from "./navigator/navigator.js"
import { entry, FakeDirectory, FakeLink, kernelId, reply, snapshot, virtualClock } from "./navigator/test-support.js"
import { defaultLinkLiveness, shareKernelLinks, type LinkLiveness } from "./platform/shared-kernel-links.js"

const kernelHeartbeatMs = 5_000

/** A page the drill can hide and show. */
function fakePage() {
  const listeners = new Set<() => void>()
  let visible = true
  return {
    visible: () => visible,
    onChange: (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener) } },
    set(next: boolean) { visible = next; for (const listener of [...listeners]) listener() },
  }
}

const kindOf = (request: object) => Object.keys(request)[0]!

async function drill(options: { readonly kernels: number; readonly hiddenFromStart?: boolean; readonly minutes: number; readonly heartbeatMs: number | null }) {
  const clock = virtualClock()
  const page = fakePage()
  const directory = new FakeDirectory()
  directory.entries = Array.from({ length: options.kernels }, (_, index) => entry(`k${index + 1}`))
  const links = new Map<string, FakeLink>()
  const liveness = { ...defaultLinkLiveness, now: clock.now, every: clock.every, visibility: page } as LinkLiveness
  const navigator = startNavigator({
    directory, liveness, now: clock.now, schedule: clock.schedule, jitter: delay => delay,
    openKernelLink: id => {
      const link = new FakeLink(id)
      link.answer = request => "GetRoomListSnapshot" in request ? reply(snapshot([{ id: "room-1" }])) : "GetDaemonHealth" in request ? { DaemonHealth: {} } : {}
      links.set(id, link)
      return link
    },
  })
  await clock.advance(10)
  for (const link of links.values()) link.setStatus({ state: "ready", protocol: 1000 })
  await clock.advance(1_000)
  if (options.hiddenFromStart) page.set(false)
  for (const link of links.values()) link.requests.length = 0
  const beats = options.heartbeatMs
  for (let spent = 0; spent < options.minutes * 60_000; spent += 250) {
    if (beats !== null && spent % beats === 0) for (const link of links.values()) link.emit({ event: "heartbeat" } as never)
    await clock.advance(250)
  }
  const perMinute = [...links.values()].map(link => {
    const counts: Record<string, number> = {}
    for (const request of link.requests) counts[kindOf(request)] = (counts[kindOf(request)] ?? 0) + 1
    return Object.fromEntries(Object.entries(counts).map(([kind, count]) => [kind, count / options.minutes]))
  })
  await navigator.close()
  return perMinute
}

const show = (label: string, perKernel: readonly Record<string, number>[]) => console.log(`polling drill ${label}: per kernel per minute ${JSON.stringify(perKernel[0])}`)

test("idle visible tab, kernels heartbeating every 5 s: their heartbeats prove they are alive, so no GetDaemonHealth goes out", async () => {
  const perKernel = await drill({ kernels: 2, minutes: 1, heartbeatMs: kernelHeartbeatMs })
  show("idle visible", perKernel)
  for (const counts of perKernel) {
    assert.equal(counts.GetDaemonHealth ?? 0, 0, `${counts.GetDaemonHealth} GetDaemonHealth per minute on a link that hears the kernel`)
    assert.equal(counts.GetRoomListSnapshot ?? 0, 0, "an idle Room list reads nothing")
  }
})

test("hidden tab: no liveness probe at all", async () => {
  const perKernel = await drill({ kernels: 2, minutes: 1, heartbeatMs: kernelHeartbeatMs, hiddenFromStart: true })
  show("idle hidden", perKernel)
  for (const counts of perKernel) assert.equal(counts.GetDaemonHealth ?? 0, 0, `${counts.GetDaemonHealth} GetDaemonHealth per minute while hidden`)
})

test("a kernel whose subscription sends no heartbeat is probed only now and then", async () => {
  const perKernel = await drill({ kernels: 1, minutes: 1, heartbeatMs: null })
  show("idle visible, no heartbeat", perKernel)
  assert.ok((perKernel[0]!.GetDaemonHealth ?? 0) <= 4, `${perKernel[0]!.GetDaemonHealth} GetDaemonHealth per minute on a silent link`)
})

// The cut that closes nothing is still found, and a hidden page does not look for it.
async function silentLink(hidden: boolean) {
  const clock = virtualClock()
  const page = fakePage()
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1000 }
  // A question into the cut is lost: it fails when its time to answer is over.
  link.send = (async (request: object, options?: { timeoutMs?: number }) => { link.requests.push(request as never); return await new Promise((_, reject) => clock.schedule(() => reject(new Error("timed out")), options?.timeoutMs ?? 1_000)) }) as typeof link.send
  const liveness = { ...defaultLinkLiveness, now: clock.now, every: clock.every, visibility: page } as LinkLiveness
  const view = shareKernelLinks(() => link, liveness)(kernelId("k1"))
  if (hidden) page.set(false)
  return { clock, page, link, view }
}

test("a link the kernel stopped answering turns reconnecting after three missed heartbeats", async () => {
  const { clock, link, view } = await silentLink(false)
  await clock.advance(10_000)
  assert.equal(view.status().state, "ready", "two missed heartbeats change nothing")
  await clock.advance(10_000)
  assert.equal(view.status().state, "reconnecting")
  assert.ok(link.requests.some(request => "GetDaemonHealth" in request), "the question was asked once the link had been quiet that long")
})

test("a hidden page never probes, and asks at once when it is shown again", async () => {
  const { clock, page, link, view } = await silentLink(true)
  await clock.advance(600_000)
  assert.equal(link.requests.length, 0, "no question while hidden")
  assert.equal(view.status().state, "ready", "a hidden page does not suspect the link")
  page.set(true)
  await clock.advance(10)
  assert.equal(link.requests.filter(request => "GetDaemonHealth" in request).length, 1, "one question as soon as the page is shown")
})
