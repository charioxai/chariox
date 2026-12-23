// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { snapshot } from "../navigator/test-support.js"
import { applyConfirmedChange, applyRowsChanged, readRowsChanged } from "./rows-delta.js"

test("rows-delta avoids intermediate filter/map/includes/find/some/every allocations and preserves unchanged arrays", () => {
  const held = {
    ...snapshot([{ id: "s1" }, { id: "s2" }, { id: "s3" }]),
    projects: [{ id: "p1", name: "Alpha" }, { id: "p2", name: "Beta" }],
  }

  const originalFilter = Array.prototype.filter
  const originalMap = Array.prototype.map
  const originalIncludes = Array.prototype.includes
  const originalFind = Array.prototype.find
  const originalSome = Array.prototype.some
  const originalEvery = Array.prototype.every

  let filterCalls = 0
  let mapCalls = 0
  let includesCalls = 0
  let findCalls = 0
  let someCalls = 0
  let everyCalls = 0

  Array.prototype.filter = function (this: unknown[], ...args: Parameters<typeof originalFilter>) {
    filterCalls += 1
    return originalFilter.apply(this, args)
  } as typeof Array.prototype.filter
  Array.prototype.map = function (this: unknown[], ...args: Parameters<typeof originalMap>) {
    mapCalls += 1
    return originalMap.apply(this, args)
  } as typeof Array.prototype.map
  Array.prototype.includes = function (this: unknown[], ...args: Parameters<typeof originalIncludes>) {
    includesCalls += 1
    return originalIncludes.apply(this, args)
  } as typeof Array.prototype.includes
  Array.prototype.find = function (this: unknown[], ...args: Parameters<typeof originalFind>) {
    findCalls += 1
    return originalFind.apply(this, args)
  } as typeof Array.prototype.find
  Array.prototype.some = function (this: unknown[], ...args: Parameters<typeof originalSome>) {
    someCalls += 1
    return originalSome.apply(this, args)
  } as typeof Array.prototype.some
  Array.prototype.every = function (this: unknown[], ...args: Parameters<typeof originalEvery>) {
    everyCalls += 1
    return originalEvery.apply(this, args)
  } as typeof Array.prototype.every

  try {
    // Single session update with no project changes must keep held.projects by reference.
    const singleChange = readRowsChanged({
      inventory_version: "v2",
      structural_version: "sv2",
      activity_revision: "ar2",
      schema_version: 14,
      sessions: [{ id: "s2", alias: "Updated" }],
    })!
    const afterSingle = applyRowsChanged(held, singleChange)
    assert.equal(afterSingle.projects, held.projects)
    assert.equal(afterSingle.sessions.length, 3)
    assert.equal(afterSingle.sessions[1]?.alias, "Updated")
    assert.equal(afterSingle.sessions_total, 3)

    // Multi-removal + append.
    const multiChange = readRowsChanged({
      inventory_version: "v3",
      structural_version: "sv3",
      activity_revision: "ar3",
      schema_version: 14,
      sessions: [{ id: "s4" }],
      removed_session_ids: ["s1", "s3"],
    })!
    const afterMulti = applyRowsChanged(afterSingle, multiChange)
    assert.equal(afterMulti.projects, held.projects)
    assert.equal(afterMulti.sessions.length, 2)
    assert.equal(afterMulti.sessions[0]?.id, "s2")
    assert.equal(afterMulti.sessions[1]?.id, "s4")
    assert.equal(afterMulti.sessions_total, 2)

    // Confirmed changes.
    const pinned = applyConfirmedChange(afterMulti, "ProjectPinned", { project: { id: "p1", pinned: true } })!
    assert.equal(pinned.projects?.[0]?.pinned, true)
    assert.equal(pinned.sessions, afterMulti.sessions)

    const aliased = applyConfirmedChange(pinned, "SessionAliased", { session: { id: "s2", alias: "Renamed", status: "active" } })!
    assert.equal(aliased.sessions[0]?.alias, "Renamed")

    const deleted = applyConfirmedChange(aliased, "SessionDeleted", { session: { id: "s2" } })!
    assert.equal(deleted.sessions.length, 1)
    assert.equal(deleted.sessions[0]?.id, "s4")
    assert.equal(deleted.sessions_total, 1)

    assert.equal(filterCalls, 0)
    assert.equal(mapCalls, 0)
    assert.equal(includesCalls, 0)
    assert.equal(findCalls, 0)
    assert.equal(someCalls, 0)
    assert.equal(everyCalls, 0)
  } finally {
    Array.prototype.filter = originalFilter
    Array.prototype.map = originalMap
    Array.prototype.includes = originalIncludes
    Array.prototype.find = originalFind
    Array.prototype.some = originalSome
    Array.prototype.every = originalEvery
  }
})
