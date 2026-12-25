// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { formatRollbackReason } from "./use-action.js"
import { workflowRefusal } from "./workflow-refusals.js"

const said = (kernel: string) => formatRollbackReason("Couldn’t change this workflow", workflowRefusal(new Error(kernel))).replace("Couldn’t change this workflow: ", "")
const run = "workflow run `ae0d0bcdb7ac92e441d2fee807d495ae` cannot perform", queue = "workflow node reference `01a2a5271c510001` is invalid in workflow `01a2a5271c060001` for session `18f3a8e3b40bd4eb`:"

// The left side is the kernel's text (apps/kernel/base/src/error.rs), ids included.
for (const [kernel, person] of [
  [`${run} \`pause workflow run\` while Completed`, "The run is already completed."],
  [`${run} \`pause workflow run\` while Paused`, "The run is already paused."],
  [`${run} \`resume workflow run\` while Running`, "The run is already running."],
  [`${run} \`resume workflow run\` while Paused`, "It has no step left to resume."],
  [`${run} \`cancel workflow run\` while Stopped (code=request_failed retryable=false)`, "The run is already stopped."],
  [`${queue} workflow prompt queue has queued prompts`, "Prompts are waiting in it. Clear them first."],
  [`${queue} workflow prompt queue alias already exists`, "Another queue has this name."],
  [`${queue} default workflow prompt queue cannot be removed`, "Every workflow keeps its default queue."],
  ["workflow alias `nightly` is already in use for session `18f3a8e3b40bd4eb`", "Another workflow has this name."],
  ["workflow endpoint alias `morning` is already in use for workflow `01a2a5271c060001` in session `18f3a8e3b40bd4eb`", "Another entry point has this name."],
  ["workflow edge `01a2a5271c510001` -> `01a2a5271c510002` already exists in workflow `01a2a5271c060001` for session `18f3a8e3b40bd4eb`", "These steps are already connected."],
  ["workflow `01a2a5271c060001` in session `18f3a8e3b40bd4eb` already has a node for agent `agent-339e0a391af93884`", "This agent is already in the workflow."],
  ["workflow run `ae0d0bcdb7ac92e441d2fee807d495ae` was not found in session `18f3a8e3b40bd4eb`", "It no longer exists."],
  ["workflow edge `01a2a5271c510001` was not found in workflow `01a2a5271c060001` for session `18f3a8e3b40bd4eb`", "It no longer exists."],
  [`${queue} source and target nodes must be different (code=request_failed retryable=false)`, "Source and target nodes must be different."],
  [`${queue} workflow prompt queue was not found`, "it no longer exists."],
  ["kernel request timed out after 20000 ms", "the machine didn’t answer in time."],
] as const) test(`a refused workflow change says why: ${kernel.replace(/`[0-9a-f]{12,}`/g, "…")}`, () => {
  assert.equal(said(kernel), person)
  assert.doesNotMatch(said(kernel), /[0-9a-f]{8,}|`/)
})
