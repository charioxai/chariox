// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { OutlineKernel } from "../navigator/outline.js"
import { environmentKernels, importRowText, updatingText } from "./project-environment-text.js"

const kernel = (id: string, connectivity: OutlineKernel["connectivity"], projectIds: readonly string[]) =>
  ({ id, name: id, connectivity, projects: projectIds.map(project => ({ id: project, name: project, pinned: false, rooms: [] })) }) as unknown as OutlineKernel

test("environmentKernels, updatingText, and importRowText avoid filter/some/find allocations", () => {
  const kernels = [
    kernel("a", { state: "connected", protocol: 1014 }, ["p1"]),
    kernel("old", { state: "connected", protocol: 973 }, ["p1"]),
    kernel("away", { state: "reconnecting", reason: "x" }, ["p1"]),
    kernel("b", { state: "connected", protocol: 1015 }, ["p2", "p1"]),
  ]
  const transfer = {
    operationId: "o",
    projectId: "p",
    checkoutPath: "/w",
    kind: "import" as const,
    state: "running" as const,
    startedAtMs: 1,
    endedAtMs: null,
    exitCode: null,
    reason: null,
    updates: 0,
    outputTail: "",
    sourceLabel: "Mac",
    entries: [
      { kind: "secret" as const, name: "A", state: "imported" as const, reason: null },
      { kind: "file" as const, name: "B", state: "failed" as const, reason: "offline" },
      { kind: "secret" as const, name: "C", state: "importing" as const, reason: null },
    ],
  }

  const origFilter = Array.prototype.filter
  const origSome = Array.prototype.some
  const origFind = Array.prototype.find
  let allocCalls = 0
  Array.prototype.filter = function (...args: unknown[]) {
    allocCalls++
    return (origFilter as (...a: unknown[]) => unknown[]).apply(this, args)
  }
  Array.prototype.some = function (...args: unknown[]) {
    allocCalls++
    return (origSome as (...a: unknown[]) => boolean).apply(this, args)
  }
  Array.prototype.find = function (...args: unknown[]) {
    allocCalls++
    return (origFind as (...a: unknown[]) => unknown).apply(this, args)
  }
  try {
    const matched = environmentKernels(kernels, "p1")
    assert.equal(matched.length, 2)
    assert.equal(matched[0]?.id, "a")
    assert.equal(matched[1]?.id, "b")
    assert.equal(updatingText(transfer), "Updating from Mac · 2 of 3")
    assert.deepEqual(importRowText(transfer, { kind: "file", name: "B" }), { text: "offline", problem: true })
    assert.deepEqual(importRowText(transfer, { kind: "secret", name: "C" }), { text: "Importing from Mac", problem: false })
    assert.equal(importRowText(transfer, { kind: "file", name: "MISSING" }), null)
  } finally {
    Array.prototype.filter = origFilter
    Array.prototype.some = origSome
    Array.prototype.find = origFind
  }
  assert.equal(allocCalls, 0)
})
