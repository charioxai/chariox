// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { applyConfirmedChange, applyRowsChanged, readRowsChanged } from "./rows-delta.js"
import { snapshot } from "../navigator/test-support.js"

test("Room deltas keep complete totals through inserts, replacements, repeats and removals", () => {
  let held = snapshot([{ id: "one" }])
  const apply = (sessions: { id: string }[], removed_session_ids: string[] = []) => {
    const change = readRowsChanged({ inventory_version: "v2", sessions, removed_session_ids })!
    held = applyRowsChanged(held, change)
    assert.equal(held.sessions_total, held.sessions.length)
  }
  apply([{ id: "two" }])
  assert.equal(held.sessions_total, 2)
  apply([{ id: "two" }])
  apply([], ["one", "missing"])
  apply([], ["one"])
  apply([], ["two"])
  assert.equal(held.sessions_total, 0)
})

test("Room deltas preserve partial inventory totals and pagination", () => {
  const change = readRowsChanged({ inventory_version: "v2", sessions: [{ id: "two" }, { id: "three" }], removed_session_ids: ["one"] })!
  for (const partial of [{ sessions_total: 5 }, { sessions_total: 1, sessions_next_cursor: "next" }]) {
    const held = { ...snapshot([{ id: "one" }]), ...partial }
    const changed = applyRowsChanged(held, change)
    assert.deepEqual(changed.sessions.map(room => room.id), ["two", "three"])
    assert.equal(changed.sessions_total, held.sessions_total)
    assert.equal(changed.sessions_next_cursor, held.sessions_next_cursor)
  }
})

test("a confirmed Room deletion keeps complete totals and preserves partial totals", () => {
  for (const [total, expected] of [[1, 0], [5, 5]]) {
    const held = { ...snapshot([{ id: "one" }]), sessions_total: total }
    const changed = applyConfirmedChange(held, "SessionDeleted", { session: { id: "one" } })!
    assert.deepEqual(changed.sessions, [])
    assert.equal(changed.sessions_total, expected)
  }
})
