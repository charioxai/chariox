// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { withoutSecretShapedFields } from "../data/sanitize.js"
import { rememberedWorkflowsOf } from "./room-workflows.js"

test("rememberedWorkflowsOf avoids Object.fromEntries, filter, and slice allocations", () => {
  const runs = Array.from({ length: 25 }, (_, i) => ({ id: `run-${i}`, created_at_ms: i * 100 }))
  const session = {
    id: "room-1",
    alias: "Design",
    workflows: [{ id: "wf-1", name: "Deploy" }],
    agents: [
      { id: "a1", name: "Builder", interactions: [{ id: "i1" }], pending_interactions: [], banners: [], decisions: [], grants: [] },
    ],
    workflow_runs: runs,
  }

  let fromEntriesCalls = 0
  let filterCalls = 0
  let sliceCalls = 0
  const origFromEntries = Object.fromEntries
  const origFilter = Array.prototype.filter
  const origSlice = Array.prototype.slice

  Object.fromEntries = ((it: Iterable<readonly [PropertyKey, unknown]>) => {
    fromEntriesCalls += 1
    return origFromEntries(it)
  }) as typeof Object.fromEntries
  Array.prototype.filter = function <S>(this: unknown[], ...args: Parameters<Array<unknown>["filter"]>): S[] {
    filterCalls += 1
    return origFilter.apply(this, args) as S[]
  }
  Array.prototype.slice = function (this: unknown[], ...args: Parameters<Array<unknown>["slice"]>) {
    sliceCalls += 1
    return origSlice.apply(this, args)
  }

  let snap: ReturnType<typeof rememberedWorkflowsOf>
  let baselineFromEntries = 0
  let baselineFilter = 0
  try {
    snap = rememberedWorkflowsOf(session)
    const afterFromEntries = fromEntriesCalls
    const afterFilter = filterCalls
    fromEntriesCalls = 0
    filterCalls = 0
    withoutSecretShapedFields(snap)
    baselineFromEntries = fromEntriesCalls
    baselineFilter = filterCalls
    fromEntriesCalls = afterFromEntries
    filterCalls = afterFilter
  } finally {
    Object.fromEntries = origFromEntries
    Array.prototype.filter = origFilter
    Array.prototype.slice = origSlice
  }

  assert.ok(snap)
  assert.equal(snap!.id, "room-1")
  const keptAgents = snap!.agents as Array<Record<string, unknown>>
  assert.equal(keptAgents.length, 1)
  assert.equal(keptAgents[0]!.interactions, undefined)
  assert.equal(keptAgents[0]!.name, "Builder")
  const keptRuns = snap!.workflow_runs as Array<{ id: string }>
  assert.equal(keptRuns.length, 20)
  assert.equal(keptRuns[0]!.id, "run-24")

  assert.equal(fromEntriesCalls, baselineFromEntries, "rememberedWorkflowsOf must add zero Object.fromEntries calls beyond sanitize")
  assert.equal(filterCalls, baselineFilter, "rememberedWorkflowsOf must add zero Array.prototype.filter calls beyond sanitize")
  assert.equal(sliceCalls, 0, "rememberedWorkflowsOf must avoid Array.prototype.slice allocations")
})
