// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { WorkflowSurface } from "./workflow-surfaces.js"

const stopped = (id: string, cause?: string) => ({ id, workflow_id: "w1", endpoint_id: "e1", queue_ref: "q1", status: "Stopped", invocation_prompt: `Check ${id}`, invocation_source: "manual", node_runs: [], failure_events: [{ kind: "run_stopped", ...(cause ? { cause } : {}), source_node_run_id: "n", edge_ids: [], message: "kernel words", timestamp_ms: 1 }] })

async function runs(t: { after(fn: () => Promise<void>): void }, answer: () => Promise<Record<string, unknown>>) {
  const asked: Record<string, unknown>[] = [], failed: unknown[] = []
  const controller = { request: (request: Record<string, unknown>) => { asked.push(request); return answer() } }
  const session = { workflow_runs: [stopped("r1", "room_ended"), stopped("r2")] }
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<WorkflowSurface surface="runs" session={session as never} workflow={{ id: "w1", endpoints: [] } as never} controller={controller as never} roomId="room" run={action => { void action().catch(error => { failed.push(error) }) }} />))
  const card = (id: string) => host.querySelector(`[data-workflow-run='${id}']`)!
  const again = () => card("r1").querySelector<HTMLButtonElement>("[data-action='run-again']")
  return { asked, failed, card, again }
}

test("row 2135 a run that stopped because its Room was ended says so and starts again with the same input; another stopped run is as before", async t => {
  const { asked, card, again } = await runs(t, async () => ({ WorkflowRunInvoked: { workflow_run: { id: "r3" } } }))
  assert.match(card("r1").textContent ?? "", /Stopped because the Room was ended\./)
  assert.doesNotMatch(card("r1").textContent ?? "", /kernel words|room_ended/)
  assert.match(card("r2").textContent ?? "", /kernel words/)
  assert.equal(card("r2").querySelector("[data-action='run-again']"), null)
  await act(async () => { again()!.click() })
  assert.deepEqual(asked, [{ InvokeWorkflowEndpoint: { session_id: "room", workflow_ref: "w1", endpoint_ref: "e1", queue_ref: "q1", prompt: "Check r1" } }])
  assert.equal(again(), null, "one press starts one run")
  assert.match(card("r1").textContent ?? "", /Started again\./)
})

test("row 2135 a run that waits its turn is waiting, not an error; a refused one can be pressed again", async t => {
  const queued = await runs(t, async () => ({ WorkflowPromptEnqueued: { queued_prompt: { id: "p1" } } }))
  await act(async () => { queued.again()!.click() })
  assert.match(queued.card("r1").textContent ?? "", /Waiting to start\./)
  assert.deepEqual(queued.failed, [])
  const refused = await runs(t, async () => { throw new Error("no") })
  await act(async () => { refused.again()!.click() })
  assert.equal(refused.failed.length, 1)
  assert.equal(refused.again()?.disabled, false)
})
