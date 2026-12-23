// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { cancelWorkflowRunRequest, disableWorkflowPublicationRequest, invokeWorkflowEndpointRequest, pauseWorkflowRunRequest, removeWorkflowScheduleRequest, setWorkflowScheduleEnabledRequest } from "@chariox/terminal-domain"
import { startWorkflowSession } from "../workflows/workflow-session.js"

/** A Room's workflows as last known, over a machine that answers when the test says so. */
function room() {
  const asked: { name: string; refuse: (why: string) => void }[] = []
  const link = {
    status: () => ({ state: "ready" }), onEvent: () => () => {}, onStatus: () => () => {}, close: async () => {}, watchSession: async () => {}, unwatchSession: async () => {},
    send: (request: Record<string, unknown>) => new Promise((_resolve, reject) => { asked.push({ name: Object.keys(request)[0]!, refuse: why => reject(new Error(why)) }) }),
  }
  const session = {
    id: "r", workflows: [{ id: "w", alias: "Garden", revision: 1 }], workflow_runs: [{ id: "run-1", workflow_id: "w", status: "Running" }],
    workflow_schedules: [{ id: "s-1", workflow_id: "w", enabled: true }, { id: "s-2", workflow_id: "w", enabled: true }], workflow_publications: [{ id: "p-1", workflow_id: "w", enabled: true }],
  }
  const saved: unknown[] = []
  const workflows = startWorkflowSession(link as never, "r", undefined, { session: session as never, save: value => { saved.push(value) } }, true)
  const now = () => {
    const { session, starting } = workflows.state.get()
    return { run: session?.workflow_runs?.[0]?.status, schedules: session?.workflow_schedules?.map(row => `${row.id} ${row.enabled ? "on" : "off"}`), trigger: session?.workflow_publications?.[0]?.enabled, starting: [...starting ?? []] }
  }
  const sent = async (name: string) => { for (let i = 0; i < 200; i++) { const found = asked.find(one => one.name === name); if (found) return found; await new Promise(resolve => setTimeout(resolve, 5)) } throw new Error(`${name} was not sent`) }
  return { workflows, now, sent, saved }
}
const rest = { run: "Running", schedules: ["s-1 on", "s-2 on"], trigger: true, starting: [] }

test("a change of a workflow shows with the press and goes back when the machine refuses", async () => {
  for (const [name, request, shown] of [
    ["PauseWorkflowRun", pauseWorkflowRunRequest("r", "run-1"), { ...rest, run: "Paused" }],
    ["CancelWorkflowRun", cancelWorkflowRunRequest("r", "run-1"), { ...rest, run: "Cancelled" }],
    ["SetWorkflowScheduleEnabled", setWorkflowScheduleEnabledRequest("r", "s-1", false), { ...rest, schedules: ["s-1 off", "s-2 on"] }],
    ["RemoveWorkflowSchedule", removeWorkflowScheduleRequest("r", "s-1"), { ...rest, schedules: ["s-2 on"] }],
    ["DisableWorkflowPublication", disableWorkflowPublicationRequest("r", "p-1"), { ...rest, trigger: false }],
    ["InvokeWorkflowEndpoint", invokeWorkflowEndpointRequest("r", "w", "e"), { ...rest, starting: ["w"] }],
  ] as const) {
    const at = room()
    assert.deepEqual(at.now(), rest)
    const change = at.workflows.request(request)
    assert.deepEqual(at.now(), shown, `${name} shows before it is sent`)
    const refused = assert.rejects(change, /in use/)
    ;(await at.sent(name)).refuse("The workflow is in use.")
    await refused
    assert.deepEqual(at.now(), rest, `${name} goes back`)
    assert.deepEqual(at.saved, [], "what is only expected is never remembered")
    void at.workflows.close()
  }
})
