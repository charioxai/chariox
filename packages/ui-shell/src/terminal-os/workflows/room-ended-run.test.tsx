// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { WorkflowSurface } from "./workflow-surfaces.js"

const stopped = (id: string, cause?: string) => ({ id, workflow_id: "w1", endpoint_id: "e1", queue_ref: "q1", status: "Stopped", invocation_prompt: `Check ${id}`, invocation_source: "manual", node_runs: [], failure_events: [{ kind: "run_stopped", ...(cause ? { cause } : {}), source_node_run_id: "n", edge_ids: [], message: "kernel words", timestamp_ms: 1 }] })

async function runs(t: { after(fn: () => Promise<void>): void }, answer: () => Promise<Record<string, unknown>>, first: Record<string, unknown> = {}) {
  const asked: Record<string, unknown>[] = [], failed: unknown[] = []
  const controller = { request: (request: Record<string, unknown>) => { asked.push(request); return answer() } }
  const old = [{ ...stopped("r1", "room_ended"), ...first }, stopped("r2")]
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const show = (more: readonly object[] = [], surface = "runs") => act(async () => root.render(<WorkflowSurface surface={surface} session={{ workflow_runs: [...old, ...more] } as never} workflow={{ id: "w1", endpoints: [] } as never} controller={controller as never} roomId="room" run={action => { void action().catch(error => { failed.push(error) }) }} />))
  await show()
  const card = (id: string) => host.querySelector(`[data-workflow-run='${id}']`)!
  const again = () => card("r1").querySelector<HTMLButtonElement>("[data-action='run-again']")
  return { asked, failed, card, again, show }
}

test("row 2135 a run that stopped because its Room was ended says so and starts again with the same input; another stopped run is as before", async t => {
  const { asked, card, again } = await runs(t, async () => ({ WorkflowRunInvoked: { workflow_run: { id: "r3" } } }))
  assert.match(card("r1").textContent ?? "", /Stopped because the Room was ended\./)
  assert.doesNotMatch(card("r1").textContent ?? "", /kernel words|room_ended/)
  assert.match(card("r2").textContent ?? "", /kernel words/)
  assert.ok(!card("r2").querySelector("[data-action='run-again']"))
  await act(async () => { again()!.click() })
  assert.deepEqual(asked, [{ InvokeWorkflowEndpoint: { session_id: "room", workflow_ref: "w1", endpoint_ref: "e1", queue_ref: "q1", prompt: "Check r1" } }])
  assert.ok(!again(), "one press starts one run")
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

const gateText = { id: "m1", source_node_run_id: null, message_type: "invocation", summary: "workflow invoked", handoff_payload: "Check\nWorkflow gate data (untrusted JSON):\n{}" }

test("row 2135 a run whose input went through an entry gate or came from a public link is not offered again without it", async t => {
  for (const first of [
    { invocation_prompt: null, messages: [gateText] },
    { invocation_prompt: null },
    { publication_invocation: { publication_id: "p1", input: { order: 7 } } },
  ]) {
    const { card, again } = await runs(t, async () => ({}), first)
    assert.match(card("r1").textContent ?? "", /Stopped because the Room was ended\./)
    assert.ok(!again(), JSON.stringify(first))
  }
  const without = await runs(t, async () => ({ WorkflowRunInvoked: {} }), { invocation_prompt: null, messages: [] })
  assert.ok(without.again(), "a run that never had an input starts again without one")
})

test("row 2135 an entry the gate only accepted is waiting, not started", async t => {
  const { card, again } = await runs(t, async () => ({ WorkflowEntryAccepted: { entry: { entry_id: "g1", disposition: "evaluating" } } }))
  await act(async () => { again()!.click() })
  assert.match(card("r1").textContent ?? "", /Waiting to start\./)
  assert.doesNotMatch(card("r1").textContent ?? "", /Started again/)
})

test("row 2135 the card follows the queued run, also after its Runs were left and opened again", async t => {
  const { card, again, show } = await runs(t, async () => ({ WorkflowPromptEnqueued: { queued_prompt: { id: "q-item" } } }))
  await act(async () => { again()!.click() })
  await show([], "live")
  await show()
  assert.match(card("r1").textContent ?? "", /Waiting to start\./)
  assert.ok(!again(), "a run already asked for is not offered a second time")
  await show([{ ...stopped("r3"), status: "Running", queue_item_id: "q-item" }])
  assert.match(card("r1").textContent ?? "", /Started again\./)
})

test("row 2183 a queued prompt that never started before the Room ended says so and offers Run again", async t => {
  const { asked, card, again } = await runs(
    t,
    async () => ({ WorkflowRunInvoked: { workflow_run: { id: "r4" } } }),
    { queue_item_id: "q-waiting", started_at_ms: null, node_runs: [] },
  )
  assert.match(card("r1").textContent ?? "", /Not started: the Room was ended\./)
  assert.ok(again(), "a queued prompt that carries its input can still be run again")
  await act(async () => { again()!.click() })
  assert.deepEqual(asked, [{ InvokeWorkflowEndpoint: { session_id: "room", workflow_ref: "w1", endpoint_ref: "e1", queue_ref: "q1", prompt: "Check r1" } }])
  assert.match(card("r1").textContent ?? "", /Started again\./)
})
