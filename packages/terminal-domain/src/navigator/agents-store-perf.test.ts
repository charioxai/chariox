// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { PublicSnapshot } from "../inventory/public-snapshot.js"
import type { KernelId } from "../platform/kernel-link.js"
import { agentsOfRoom, applySnapshot, forgetKernelAgents, noAgents } from "./agents-store.js"

test("agents-store shares empty room fallbacks, skips no-op forgets, and avoids Array.map allocations", () => {
  const k1 = "k1" as KernelId
  const snapshot: PublicSnapshot = {
    schema_version: 14,
    inventory_version: "v1",
    structural_version: "sv1",
    activity_revision: "ar1",
    sessions: [
      {
        id: "r1",
        repository_state: "ready",
        worktree_label: "main",
        agents: [
          {
            id: "a1",
            alias: "Planner",
            created_at_ms: 100,
            provider: "codex",
            model: "demo-model",
            activity: { working: true, unread_idle_output: false },
          },
          {
            id: "a2",
            alias: "Reviewer",
            created_at_ms: 200,
            activity: { unread_idle_output: true },
          },
        ],
      },
      {
        id: "r-empty",
        agents: [],
      },
    ],
  }

  const originalMap = Array.prototype.map
  let mapCalls = 0
  Array.prototype.map = function (this: unknown[], ...args: Parameters<typeof originalMap>) {
    mapCalls += 1
    return originalMap.apply(this, args)
  } as typeof Array.prototype.map

  try {
    const empty1 = agentsOfRoom(noAgents, k1, "missing")
    const empty2 = agentsOfRoom(noAgents, k1, "missing-2")
    assert.deepEqual(empty1, [])
    assert.equal(empty1, empty2)

    const state = applySnapshot(noAgents, k1, snapshot)
    const agents = agentsOfRoom(state, k1, "r1")
    assert.equal(agents.length, 2)
    assert.equal(agents[0]?.status, "working")
    assert.equal(agents[1]?.status, "unread")
    assert.equal(agentsOfRoom(state, k1, "r-empty"), empty1)

    assert.equal(forgetKernelAgents(state, "other" as KernelId), state)
    assert.equal(mapCalls, 0)
  } finally {
    Array.prototype.map = originalMap
  }
})
