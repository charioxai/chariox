// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"

import { keepTerminalLink, keepTerminalLinksOf, keptTerminalLinkMs, takeTerminalLink } from "./kept-terminal-links.js"
import { holdRoomBrowserLink, type RoomBrowserLinkEnvironment, type RoomBrowserLinkState } from "./room-browser-link.js"

const machine = "k1" as never
const link = () => { const seen = { closed: 0 }; return { seen, held: { close: () => { seen.closed += 1 }, setOnChange: () => {}, retryNow: () => {} } } }

test("a closed Terminal's link waits for the next one, goes after its time, and never outlives the shell it belongs to", t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const host = {} as RoomBrowserHost, a = link(), b = link(), c = link(), d = link()
  const signOut = keepTerminalLinksOf(host)
  keepTerminalLink(host, machine, a.held)
  assert.ok(takeTerminalLink(host, machine) === a.held)
  assert.equal(takeTerminalLink(host, machine), null, "it is handed out once")
  t.mock.timers.tick(keptTerminalLinkMs)
  assert.equal(a.seen.closed, 0, "a link in use is not closed")
  keepTerminalLink(host, machine, b.held)
  keepTerminalLink(host, machine, c.held)
  assert.equal(b.seen.closed, 1, "one link is kept for a machine")
  t.mock.timers.tick(keptTerminalLinkMs)
  assert.equal(c.seen.closed, 1)
  keepTerminalLink(host, machine, d.held)
  signOut()
  assert.equal(d.seen.closed, 1)
  const late = link()
  keepTerminalLink(host, machine, late.held)
  assert.equal(late.seen.closed, 1, "a window that closes after the sign-out keeps nothing")
})

test("a Terminal opened again after its link failed connects at once instead of waiting out the pause", async () => {
  let reachable = false, attempts = 0
  const client = {} as never, timers = new Set<unknown>()
  const host = { open: () => { attempts += 1; return { client: reachable ? Promise.resolve(client) : Promise.reject(new Error("machine away")), close: async () => {} } } } as unknown as RoomBrowserHost
  const environment: RoomBrowserLinkEnvironment = { setTimeout: run => { timers.add(run); return run }, clearTimeout: timer => { timers.delete(timer) }, onWake: () => () => {} }
  const signOut = keepTerminalLinksOf(host)
  const held = holdRoomBrowserLink(host, machine, () => {}, environment)
  await new Promise(done => setImmediate(done))
  assert.equal(attempts, 1)
  assert.equal(timers.size, 1, "the failed link waits for its next attempt")
  keepTerminalLink(host, machine, held)
  reachable = true
  const seen: RoomBrowserLinkState[] = []
  takeTerminalLink(host, machine)?.setOnChange(state => { seen.push(state) })
  await new Promise(done => setImmediate(done))
  assert.equal(attempts, 2, "opened again, it tries at once")
  assert.equal(timers.size, 0)
  assert.ok(seen.at(-1)?.client === client)
  held.close()
  signOut()
})
