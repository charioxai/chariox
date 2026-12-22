// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"

import { keepTerminalLink, keepTerminalLinksOf, keptTerminalLinkMs, takeTerminalLink } from "./kept-terminal-links.js"

const machine = "k1" as never
const link = () => { const seen = { closed: 0 }; return { seen, held: { close: () => { seen.closed += 1 }, setOnChange: () => {} } } }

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
