// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The owner's staging inventory as a Navigator fixture, run on a virtual clock so a minute costs milliseconds.
import type { KernelId } from "../platform/kernel-link.js"
import { withRetryJitter } from "@chariox/kernel-transport/retry-delays"
import { startNavigator } from "./navigator.js"
import { entry, FakeDirectory, FakeLink, virtualClock } from "./test-support.js"

const second = 1_000
const day = 24 * 60 * 60 * second

/** The owner's staging inventory: three kernels that answer, one that the relay refuses, a reconnecting one and sixteen old ones. */
export async function stagingLike(options: { readonly seconds: number; readonly heartbeatEverySeconds?: number }) {
  const clock = virtualClock()
  const directory = new FakeDirectory()
  const opens = new Map<string, number>()
  let lists = 0
  const beat = () => {
    directory.entries = [
      entry("b3", { displayName: "new-lanes-executor", lastSeenAt: clock.now() }),
      entry("mac", { displayName: "Owner Mac", machineName: "Owners-MacBook-Pro", lastSeenAt: clock.now() }),
      entry("linux", { displayName: "omarchy", lastSeenAt: clock.now() }),
      ...Array.from({ length: 16 }, (_, index) => entry(`old${index}`, { displayName: `old ${index}`, presence: "offline", lastSeenAt: clock.now() - (8 + index) * day })),
    ]
  }
  beat()
  const list = directory.list.bind(directory)
  directory.list = async () => { lists++; return list() }
  const links = new Map<string, FakeLink[]>()
  const open = (id: KernelId) => {
    const link = new FakeLink(id)
    links.set(id, [...(links.get(id) ?? []), link])
    opens.set(id, (opens.get(id) ?? 0) + 1)
    // The relay accepts the connection of b3 and linux; for the Mac it drops it: the handshake times out after ten seconds.
    clock.schedule(() => link.setStatus(id === "mac" ? { state: "unreachable", reason: "relay handshake timed out" } : { state: "ready", protocol: 999 }), id === "mac" ? 10 * second : 50)
    return link
  }
  const navigator = startNavigator({
    directory, openKernelLink: open, now: clock.now, schedule: clock.schedule, jitter: delay => withRetryJitter(delay, () => 0.5),
    liveness: { quietMs: 1_250, answerMs: 1_250, tickMs: 250, now: clock.now, every: clock.every },
  })
  // The presence stream tells the page about every heartbeat.
  const stopBeats = clock.every(() => { beat(); directory.changed() }, (options.heartbeatEverySeconds ?? 5) * second)
  await clock.advance(options.seconds * second)
  stopBeats()
  return { navigator, opens, lists: () => lists, links, clock }
}
