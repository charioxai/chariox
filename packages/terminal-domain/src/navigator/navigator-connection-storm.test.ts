// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A relay that drops new connections must not be answered with a storm of new ones.
// Every number here is counted over a simulated stretch of the Navigator's own clock.
import assert from "node:assert/strict"
import test from "node:test"

import { connectivityLabel, kernelConnectivity } from "./kernels-store.js"
import type { KernelId } from "../platform/kernel-link.js"
import { withRetryJitter } from "@chariox/kernel-transport/retry-delays"
import { startNavigator } from "./navigator.js"
import { entry, FakeDirectory, FakeLink, virtualClock } from "./test-support.js"
import { stagingLike } from "./storm-fixture.js"

const second = 1_000

test("a kernel the relay refuses is attempted a bounded number of times per minute while its heartbeats keep arriving", async () => {
  const { navigator, opens } = await stagingLike({ seconds: 120 })
  // Old behaviour: every fresh heartbeat reopened the link at once, about one attempt per ten seconds forever.
  assert.ok((opens.get("mac") ?? 0) <= 6, `the refused kernel was opened ${opens.get("mac")} times in two minutes`)
  assert.equal(opens.get("b3"), 1, "a kernel that answers keeps its one link")
  assert.equal(opens.get("linux"), 1)
  await navigator.close()
})

test("the retry pauses grow towards a ceiling and never repeat the same short pause", async () => {
  const { navigator, opens } = await stagingLike({ seconds: 600 })
  // Ten minutes at a ten second cadence would be sixty attempts; growing pauses with a one minute ceiling keep it near a dozen.
  assert.ok((opens.get("mac") ?? 0) <= 14, `the refused kernel was opened ${opens.get("mac")} times in ten minutes`)
  await navigator.close()
})

test("old offline kernels never get a link and do not keep the directory read at a fixed ten second beat", async () => {
  const { navigator, opens, lists } = await stagingLike({ seconds: 120, heartbeatEverySeconds: 10_000 })
  for (let index = 0; index < 16; index++) assert.equal(opens.get(`old${index}`) ?? 0, 0, `old ${index} got a link`)
  // A presence stream that is silent leaves only the poll: a fixed ten second beat would read the dashboard twelve times a minute.
  assert.ok(lists() <= 12, `the directory was read ${lists()} times in two minutes`)
  await navigator.close()
})

test("a refused kernel reads as unreachable for the browser while the directory still names it online", async () => {
  const { navigator } = await stagingLike({ seconds: 90 })
  const mac = navigator.kernels.get().byId["mac"]!
  assert.equal(mac.presence, "online")
  assert.notEqual(connectivityLabel(kernelConnectivity(mac)), "Connected")
  assert.equal(connectivityLabel(kernelConnectivity(navigator.kernels.get().byId["b3"]!)), "Connected")
  await navigator.close()
})

// Live finding (machname, 2026-11-10): a kernel stopped for 75 s was listed online by Cloud two seconds after it started, but the open
// picker showed it again only 38 s later. The page had seen the kernel offline and had kept opening links that the relay refused; when
// the presence stream said "online" the kernel still read "reconnecting", turned unreachable at once on the next failed check, and then
// waited out a growing pause and the 30 s directory poll (kept slow by other kernels that stay offline) because no event came with the heartbeats.
// A Room (or any other view) holding the shared link through the outage keeps it alive when the Navigator lets go of its own lease: the kernel
// listed online again must still get a new transport, and the views must be told to take it.
for (const [outageSeconds, relayLagSeconds, viewHolds] of [[20, 0, false], [45, 0, false], [66, 0, false], [75, 0, false], [90, 0, false], [75, 3, false], [20, 0, true], [45, 0, true], [75, 0, true], [75, 3, true]] as const) {
  test(`a kernel away ${outageSeconds} s that the relay knows ${relayLagSeconds} s after Cloud lists it online is connected within seconds of that${viewHolds ? ", while a Room holds the link" : ""}`, async () => {
    const clock = virtualClock()
    const directory = new FakeDirectory()
    let alive = true
    let relayKnows = true
    let lastHeard = clock.now()
    const others = ["old-1", "old-2", "old-3"].map(id => entry(id, { displayName: id, presence: "offline", lastSeenAt: 1 }))
    // Cloud says so when the presence changes, and only then: heartbeats alone raise no event.
    const publish = () => { directory.entries = [alive ? entry("k", { displayName: "Studio", lastSeenAt: clock.now() }) : entry("k", { displayName: "Studio", presence: "offline", lastSeenAt: lastHeard }), ...others]; directory.changed() }
    const heartbeat = () => { directory.entries = directory.entries.map(item => item.kernelId === "k" && item.presence !== "offline" ? { ...item, lastSeenAt: clock.now() } : item) }
    publish()
    clock.every(heartbeat, 5 * second)
    const links: FakeLink[] = []
    const open = (id: KernelId) => {
      const link = new FakeLink(id)
      links.push(link)
      if (id === "k") clock.schedule(() => link.setStatus(alive && relayKnows ? { state: "ready", protocol: 999 } : { state: "unreachable", reason: "Selected relay kernel target is not online" }), alive && relayKnows ? 900 : 15)
      else clock.schedule(() => link.setStatus({ state: "unreachable", reason: "Selected relay kernel target is not online" }), 15)
      return link
    }
    const navigator = startNavigator({
      directory, openKernelLink: open, now: clock.now, schedule: clock.schedule, jitter: delay => withRetryJitter(delay, () => 0.5),
      liveness: { quietMs: 1_250, answerMs: 1_250, tickMs: 250, now: clock.now, every: clock.every },
    })
    const label = () => connectivityLabel(kernelConnectivity(navigator.kernels.get().byId["k"]!))
    await clock.advance(20 * second)
    assert.equal(label(), "Connected")
    const first = links.filter(link => link.kernelId === "k").at(-1)!
    const room = viewHolds ? navigator.openViewLink("k" as KernelId) : null
    const roomSaw: string[] = []
    room?.onStatus(status => roomSaw.push(status.state))
    alive = false
    lastHeard = clock.now()
    // Cloud lists it offline about six seconds after the last heartbeat; the link notices later, by its own health checks.
    clock.schedule(publish, 6 * second)
    clock.schedule(() => first.setStatus({ state: "reconnecting", reason: "The machine is not answering.", transportReady: true } as never), 16 * second)
    clock.schedule(() => first.setStatus({ state: "unreachable", reason: "The machine did not answer repeated health checks." }), 30 * second)
    await clock.advance(outageSeconds * second)
    alive = true
    relayKnows = relayLagSeconds === 0
    clock.schedule(publish, 1 * second)
    clock.schedule(() => { relayKnows = true }, (1 + relayLagSeconds) * second)
    await clock.advance((6 + relayLagSeconds) * second)
    assert.equal(label(), "Connected", "the kernel is shown connected seconds after Cloud listed it online")
    if (room) {
      assert.ok(links.filter(link => link.kernelId === "k").length > 1, "the old transport that a Room held was replaced")
      assert.ok(roomSaw.some(state => state === "unreachable"), "the Room is told its link ended, so it takes the new one")
      const again = navigator.openViewLink("k" as KernelId)
      assert.equal(again.status().state, "ready", "a view opened now gets the kernel's new link")
      await again.close()
      await room.close()
    }
    await navigator.close()
  })
}
