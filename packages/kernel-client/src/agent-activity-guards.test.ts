import assert from "node:assert/strict"
import test from "node:test"
import {
  agentRuntimeActiveTurnIsBusy,
  agentRuntimeCompletedTurnIsNewer,
  projectAgentRuntimeActivity,
} from "./agent-activity.js"

test("agent-activity uses own-property reads, safe integer counts, and finite completedAtMs comparison", () => {
  const inheritedActivity = Object.create({
    status: "working",
    busy: true,
    active_prompt_count: 3,
    error: true,
  })
  const projected = projectAgentRuntimeActivity(inheritedActivity)
  assert.equal(projected.status, null)
  assert.equal(projected.busy, false)
  assert.equal(projected.activePromptCount, 0)
  assert.equal(projected.error, false)

  const inheritedTurn = Object.create({ status: "completed" })
  assert.equal(agentRuntimeActiveTurnIsBusy(inheritedTurn), true)

  const overflowCounts = projectAgentRuntimeActivity({
    active_prompt_count: Number.MAX_SAFE_INTEGER + 10,
    queued_prompt_count: 1e30,
  })
  assert.equal(overflowCounts.activePromptCountExplicit, false)
  assert.equal(overflowCounts.queuedPromptCountExplicit, false)

  const baseTurn = {
    turnId: "t1",
    promptId: "p1",
    providerRunId: "r1",
    agentId: "a1",
    completedAtMs: 100,
    settlementStatus: "completed" as const,
    providerTermination: null,
    durationMs: 10,
    changedPaths: [],
    undoAvailable: false,
    undoUnavailableReason: null,
  }
  assert.equal(agentRuntimeCompletedTurnIsNewer(baseTurn, { ...baseTurn, completedAtMs: Number.NaN }), false)
  assert.equal(agentRuntimeCompletedTurnIsNewer({ ...baseTurn, completedAtMs: Number.NaN }, baseTurn), true)
})
