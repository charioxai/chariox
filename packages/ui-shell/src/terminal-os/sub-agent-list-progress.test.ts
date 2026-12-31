// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { AgentTree } from "./sub-agent-tree.js"
import { subAgentRows, subAgentStripe } from "./sub-agent-list.js"
import { readAgentTree } from "./sub-agent-tree-reader.js"

test("row 1314: starting sub-agent with activity-only liveness reads running rather than starting", () => {
  const now = 1_700_000_000_000
  const tree = {
    root_agent_id: "root",
    totals: { running: 1, waiting: 0, needs_user: 0, done: 0, error: 0 },
    nodes: [
      {
        agent_id: "start",
        alias: "Start",
        parent_agent_id: null,
        state: "running",
        active_prompt_id: "p-1",
        liveness: { stalled: false, events: [], lastActivityAtMs: now - 120_000 },
      },
    ],
  } as unknown as AgentTree

  const [row] = subAgentRows(tree, now)
  assert.equal(row?.word, "running")
  assert.equal(row?.status, "running")
})

test("row 1509: a sub-agent whose provider fell silent says so when the machine gives no reason", () => {
  const tree = readAgentTree({
    AgentTree: {
      tree: {
        root: "root",
        rev: 1,
        totals: { live: 0, running: 0, needs_user: 0 },
        nodes: [{ agent_id: "silent", provider: "opencode", state: "idle", depth: 1, created_at_ms: 1, outcome: "stream_ended" }],
      },
    },
  }, "root")

  assert.equal(tree.nodes[0]?.outcome, "stream_ended")
  assert.match(JSON.stringify(subAgentRows(tree, 2)), /The provider stopped responding\./)
})

test("a sub-agent waiting on an armed or paused usage limit is not counted as an error", () => {
  const make = (decision: Record<string, unknown>, outcome: string = "usage_limit") => readAgentTree({
    AgentTree: {
      tree: {
        root: "root",
        rev: 1,
        totals: { live: 0, running: 0, needs_user: 0 },
        nodes: [{
          agent_id: "child-worker",
          alias: "child-worker",
          parent_agent_id: "root",
          provider: "claude",
          state: "idle",
          depth: 1,
          created_at_ms: 1,
          outcome,
          usage_limit_stop: {
            provider: "claude",
            account_profile: "work",
            prompt_id: "p-1",
            resumes_at_ms: 1_800_000_000_000,
            state: decision,
          },
        }],
      },
    },
  }, "root")

  const armed = make({ state: "armed", at_ms: 1_800_000_000_000 })
  assert.equal(subAgentStripe(armed)?.text, "1 sub-agent waiting", "armed usage-limit child must not read 'with errors'")
  const [armedRow] = subAgentRows(armed, 2)
  assert.equal(armedRow?.word, "waiting")
  assert.equal(armedRow?.status, "waiting")

  const declined = make({ state: "declined" })
  assert.equal(subAgentStripe(declined)?.text, "1 sub-agent idle", "paused usage-limit child must not read 'with errors'")
  const [declinedRow] = subAgentRows(declined, 2)
  assert.equal(declinedRow?.word, "idle")
  assert.equal(declinedRow?.status, "paused")

  // A real non-limit failure still counts as an error even if usage_limit_stop is present.
  const realError = make({ state: "armed", at_ms: 1_800_000_000_000 }, "provider_crashed")
  assert.equal(subAgentStripe(realError)?.text, "1 sub-agent with errors")
})
