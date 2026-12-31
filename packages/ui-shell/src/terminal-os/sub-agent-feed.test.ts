// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { publishSubAgentTree, readSubAgentTrees } from "./sub-agent-trees.js"
import { keptMs } from "./room-audit-channel.js"
import { openSubAgentFeed } from "./sub-agent-feed.js"

const machine = "machine-1" as KernelId
const agent = (id: string) => ({ id, status: "idle", tools: 0, decisions: 0 })
const tree = (root: string) => ({ root, rev: 1, totals: { live: 1, running: 1, needs_user: 0 }, nodes: [{}] }) as never

/** A machine that does not answer yet, and a clock the test moves. */
function rig() {
  const opened: { closed: boolean }[] = []
  const due: { run: () => void; ms: number }[] = []
  const navigator = {
    kernels: { get: () => ({ byId: {} }), subscribe: () => () => {} },
    openViewLink: () => {
      const link = { closed: false }
      opened.push(link)
      return { status: () => ({ state: "connecting", protocol: null }), onStatus: () => () => {}, onEvent: () => () => {}, send: async () => ({}), unwatchSession: async () => {}, close: async () => { link.closed = true } }
    },
  } as unknown as Navigator
  const timers = { after: (run: () => void, ms: number) => { const entry = { run, ms }; due.push(entry); return () => { const at = due.indexOf(entry); if (at >= 0) due.splice(at, 1) } } }
  return { navigator, timers, opened, pass: (ms: number) => { for (const entry of due.splice(0)) if (entry.ms <= ms) entry.run(); else due.push(entry) } }
}
const shown = (room: string) => readSubAgentTrees(machine, room).map(entry => entry.root)

test("a Room that is shown again has its sub-agents at once, without the agents that left meanwhile", async () => {
  const { navigator, timers, opened } = rig()
  const first = openSubAgentFeed(navigator, machine, "room-1", timers)
  first.observe([agent("a"), agent("b")])
  publishSubAgentTree(machine, "room-1", "a", tree("a")); publishSubAgentTree(machine, "room-1", "b", tree("b"))
  first.release()
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(opened[0]!.closed, true, "nobody shows the Room: its link is closed")
  assert.deepEqual(shown("room-1"), ["a", "b"])
  const second = openSubAgentFeed(navigator, machine, "room-1", timers)
  assert.deepEqual(shown("room-1"), ["a", "b"], "the last known state, before the machine answers")
  second.observe([agent("a")])
  assert.deepEqual(shown("room-1"), ["a"])
  second.release()
})

test("the sub-agents of a Room nobody shows end after a while, not while it is shown again", () => {
  const { navigator, timers, pass } = rig()
  openSubAgentFeed(navigator, machine, "room-2", timers).release()
  publishSubAgentTree(machine, "room-2", "a", tree("a"))
  const again = openSubAgentFeed(navigator, machine, "room-2", timers)
  pass(keptMs)
  assert.deepEqual(shown("room-2"), ["a"])
  again.release()
  pass(keptMs)
  assert.deepEqual(shown("room-2"), [])
})
