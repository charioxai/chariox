import assert from "node:assert/strict"
import test from "node:test"
import { subAgentStripe } from "../../../packages/kernel-client/dist/sub-agent-list.js"
import { STRIPE_EXPECTATIONS, trees } from "./sub-agents-tui-drill.mjs"

test("sub-agents TUI drill stripe expectations match subAgentStripe and keep idle separate from done", () => {
  for (const [name, expected] of Object.entries(STRIPE_EXPECTATIONS)) {
    assert.equal(
      subAgentStripe(trees[name])?.text,
      expected,
      `drill expectation for ${name} must match subAgentStripe`,
    )
  }
  assert.equal(trees.waits.nodes[0].liveness.waiting_events[0].work_id, "t")
  assert.equal("task_id" in trees.waits.nodes[0].liveness.waiting_events[0], false)
})
