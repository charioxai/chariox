// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { RoomTerminalSummary } from "@chariox/kernel-client/room-terminal-types"
import { RoomTerminalList } from "./data/room-terminal-list.js"

const terminal = (id: string, driver: RoomTerminalSummary["driver"] = { state: "free" }): RoomTerminalSummary => ({
  terminal_id: id, scope: "room", session_id: "room", title: id, program: "zsh", working_directory: "/work", cols: 80, rows: 24,
  status: { state: "running" }, driver, opened_by: { kind: "user" }, user_interacted: false, created_at_ms: 1, output_offset: 0,
})

function room() {
  const answers: { operation: string; yes: (result: unknown) => void; no: (why: string) => void }[] = []
  const list = new RoomTerminalList({
    target: { sessionId: "room" }, initial: ["one", "two", "three"].map(id => terminal(id)),
    client: () => ({ send: ((request: { RoomTerminal: { operation: { operation: string } } }) => new Promise((resolve, reject) => {
      answers.push({ operation: request.RoomTerminal.operation.operation, yes: result => resolve({ RoomTerminal: { result } }), no: why => reject(new Error(why)) })
    })) as never }),
  })
  return { list, answers, names: () => list.state.terminals.map(one => one.terminal_id) }
}

test("a closed terminal leaves with the press and stands in its place again when the machine does not close it", async () => {
  const { list, answers, names } = room()
  const closing = list.close("two")
  assert.deepEqual(names(), ["one", "three"])
  const refused = assert.rejects(closing, /busy/)
  answers[0]!.no("The terminal is busy.")
  await refused
  assert.deepEqual(names(), ["one", "two", "three"])
})

test("a list read before the machine closed a terminal does not bring it back", async () => {
  const { list, answers, names } = room()
  const reading = list.refresh(), closing = list.close("two")
  answers[0]!.yes({ result: "listed", terminals: ["one", "two", "three"].map(id => terminal(id)), unavailable: [] })
  await reading
  assert.deepEqual(names(), ["one", "three"])
  answers[1]!.yes({ result: "closed", terminal_id: "two" })
  await closing
  assert.deepEqual(names(), ["one", "three"])
})

const busy = { state: "busy", driven_by: { kind: "user" } } as RoomTerminalSummary["driver"]
const listed = (...terminals: RoomTerminalSummary[]) => ({ result: "listed", terminals, unavailable: [] })

test("a press on the close button takes the tab away before the machine's list is read again", async () => {
  const { list, answers, names } = room()
  const closing = list.close("two", true)
  assert.deepEqual(names(), ["one", "three"])
  assert.deepEqual(answers.map(one => one.operation), ["list"])
  answers[0]!.yes(listed(terminal("one"), terminal("two"), terminal("three")))
  await new Promise(resolve => setImmediate(resolve))
  assert.deepEqual(answers.map(one => one.operation), ["list", "close"])
  answers[1]!.yes({ result: "closed", terminal_id: "two" })
  assert.equal(await closing, "closed")
  assert.deepEqual(names(), ["one", "three"])
})

test("a program started since the last list brings the tab back and is not closed without a question", async () => {
  const { list, answers, names } = room()
  const closing = list.close("two", true)
  answers[0]!.yes(listed(terminal("one"), terminal("two", busy), terminal("three")))
  assert.equal(await closing, "busy")
  assert.deepEqual(names(), ["one", "two", "three"])
  assert.equal(await list.close("two", true), "busy")
  assert.equal(answers.length, 1, "nothing was closed, and what is known to run is asked about at once")
})

test("without a link the press is refused, not swallowed", async () => {
  const list = new RoomTerminalList({ target: { sessionId: "room" }, initial: [terminal("one")], client: () => null })
  await assert.rejects(list.close("one", true))
  assert.equal(list.state.terminals.length, 1)
})

test("a terminal another window closed meanwhile counts as closed, and nothing is asked of the machine", async () => {
  const { list, answers, names } = room()
  const closing = list.close("two", true)
  // The kernel leaves `unavailable` out when every machine answered.
  answers[0]!.yes({ result: "listed", terminals: [terminal("one"), terminal("three")] })
  assert.equal(await closing, "closed")
  assert.deepEqual(answers.map(one => one.operation), ["list"])
  assert.deepEqual(names(), ["one", "three"])
})

test("a list without every machine does not say that a terminal is gone", async () => {
  const { list, answers } = room()
  const closing = list.close("two", true)
  answers[0]!.yes({ ...listed(terminal("one"), terminal("three")), unavailable: [{ host_agent: "a-1", message: "The machine did not answer." }] })
  await new Promise(resolve => setImmediate(resolve))
  assert.deepEqual(answers.map(one => one.operation), ["list", "close"])
  answers[1]!.yes({ result: "closed", terminal_id: "two" })
  assert.equal(await closing, "closed")
})

for (const first of [0, 1]) test(`two terminals that could not be closed stand in their old order, the ${first === 0 ? "first" : "second"} one back first`, async () => {
  const { list, answers, names } = room()
  const closings = [list.close("one"), list.close("two")]
  assert.deepEqual(names(), ["three"])
  for (const at of [first, 1 - first]) { const refused = assert.rejects(closings[at]!); answers[at]!.no("The link was lost."); await refused }
  assert.deepEqual(names(), ["one", "two", "three"])
})
