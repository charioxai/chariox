// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { startWorkflowActions } from "./workflow-actions.js"
import { kernelId } from "./test-support.js"

const room = { kernelId: kernelId("k"), sessionId: "room" }
const kernel = (answers: Record<string, Record<string, unknown>>) => {
  const sent: unknown[] = []
  return { sent, request: async (id: string, request: Record<string, unknown>) => { sent.push([id, request]); const [name] = Object.keys(request); return answers[name!] ?? {} } }
}

test("wfresponsible the picker hands the workflow to the person or an agent, and a refusal is thrown to the control", async () => {
  const done = kernel({ SetWorkflowResponsible: { WorkflowResponsibleSet: { workflow: {} } } })
  const actions = startWorkflowActions(done.request)
  await actions.setResponsible(room, "w1", { kind: "person" })
  assert.deepEqual(done.sent, [["k", { SetWorkflowResponsible: { session_id: "room", workflow_ref: "w1", responsible: { kind: "person" } } }]])
  const silent = kernel({})
  await assert.rejects(startWorkflowActions(silent.request).setResponsible(room, "w1", { kind: "person" }), /did not confirm/)
  const refused = startWorkflowActions(async () => { throw new Error("Pick an agent that exists.") })
  await assert.rejects(refused.setResponsible(room, "w1", { kind: "person" }), /Pick an agent that exists/)
})
