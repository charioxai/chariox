// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { loadWorkflowCodeSource } from "../room/workflow-code-source.js"

test("MP-08 workflow code reads the bound artifact without exporting a different workflow", async () => {
  const requests: Record<string, unknown>[] = []
  const source = await loadWorkflowCodeSource("r", { id: "w", code_source: { artifact_name: "saved" } }, async request => { requests.push(request); return { WorkflowCodeArtifact: { artifact: { source: "export default saved" } } } }, async () => { throw Error("must not rebind saved source") })
  assert.equal(source, "export default saved")
  assert.deepEqual(requests, [{ GetWorkflowCodeArtifact: { session_id: "r", name: "saved" } }])
})

test("MP-08 workflow code binds generated source at the acknowledged revision", async () => {
  const requests: Record<string, unknown>[] = [], bound: Record<string, unknown>[] = []
  const source = await loadWorkflowCodeSource("r", { id: "w", revision: 7 }, async request => { requests.push(request); return "ExportWorkflowCodeSource" in request ? { WorkflowCodeSourceExported: { export: { files: [{ path: "workflow.js", contents: "export default generated" }] } } } : { Bound: {} } }, async response => { bound.push(response) })
  assert.equal(source, "export default generated")
  assert.equal(requests.length, 3)
  assert.equal((requests[2]?.BindWorkflowCodeSource as { expected_workflow_revision: number }).expected_workflow_revision, 7)
  assert.deepEqual(bound, [{ Bound: {} }])
})

test("MP-08 a malformed stored workflow source fails clearly without silently generating another", async () => {
  let requests = 0
  await assert.rejects(loadWorkflowCodeSource("r", { id: "w", code_source: { artifact_name: "saved" } }, async () => { requests++; return { WorkflowCodeArtifact: { artifact: {} } } }, async () => {}), /stored workflow-code source/)
  assert.equal(requests, 1)
})
