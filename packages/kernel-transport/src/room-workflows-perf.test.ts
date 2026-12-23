// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { roomWorkflowRows, roomWorkflowRunTargets, type RoomWorkflowInventory } from "./room-workflows.js"

test("roomWorkflowRows and roomWorkflowRunTargets avoid JSON.stringify and intermediate filter/flatMap arrays", () => {
  const inventory: RoomWorkflowInventory = {
    session_id: "room",
    home_kernel_id: "home",
    revision: "r1",
    workflow_count: 2,
    workflows: [
      {
        workflow_id: "wf-1",
        workflow_revision: 1,
        label: "Workflow 1",
        state: "mixed",
        running_count: 1,
        paused_count: 1,
        queued_count: 0,
        endpoints: [
          { endpoint_id: "ep-a", entry_node_id: "n1", label: "A", can_start: true },
          { endpoint_id: "ep-b", entry_node_id: "n2", label: "B", can_start: true },
        ],
        runs: [
          { run_id: "r-1", endpoint_id: "ep-a", status: "Running", can_pause: true, can_resume: false, can_stop: true },
          { run_id: "r-2", endpoint_id: "ep-b", status: "Paused", can_pause: false, can_resume: true, can_stop: true },
        ],
      },
      {
        workflow_id: "wf-2",
        workflow_revision: 1,
        label: "Workflow 2",
        state: "idle",
        running_count: 0,
        paused_count: 0,
        queued_count: 0,
        endpoints: [
          { endpoint_id: "ep-c", entry_node_id: "n3", label: "C", can_start: true },
        ],
        runs: [],
      },
    ],
  }

  const originalStringify = JSON.stringify
  const originalFilter = Array.prototype.filter
  const originalFlatMap = Array.prototype.flatMap
  let stringifyCalls = 0
  let filterCalls = 0
  let flatMapCalls = 0

  JSON.stringify = ((...args: Parameters<typeof JSON.stringify>) => {
    stringifyCalls += 1
    return originalStringify(...args)
  }) as typeof JSON.stringify
  Array.prototype.filter = function (...args: Parameters<typeof originalFilter>) {
    filterCalls += 1
    return originalFilter.apply(this, args)
  }
  Array.prototype.flatMap = (function (this: unknown[], ...args: Parameters<typeof originalFlatMap>) {
    flatMapCalls += 1
    return originalFlatMap.apply(this, args)
  }) as unknown as typeof originalFlatMap

  try {
    const rows = roomWorkflowRows(inventory)
    assert.equal(rows.length, 3)
    assert.equal(new Set(rows.map(r => r.key)).size, 3)
    assert.deepEqual(roomWorkflowRunTargets(inventory.workflows[0]!, "pause"), ["r-1"])
    assert.deepEqual(roomWorkflowRunTargets(inventory.workflows[0]!, "stop"), ["r-1", "r-2"])

    assert.equal(stringifyCalls, 0)
    assert.equal(filterCalls, 0)
    assert.equal(flatMapCalls, 0)
  } finally {
    JSON.stringify = originalStringify
    Array.prototype.filter = originalFilter
    Array.prototype.flatMap = originalFlatMap
  }
})
