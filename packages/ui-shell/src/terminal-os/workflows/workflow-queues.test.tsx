// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { ActionNoticeProvider } from "../data/data-context.js"
import { WorkflowQueues } from "./workflow-queues.js"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

/** The queue list over a machine that answers when the test says so. */
async function list(t: TestContext) {
  const said: string[] = [], sent: { request: Record<string, unknown>; yes: () => void; no: (why: string) => void }[] = []
  const controller = { request: (request: Record<string, unknown>) => new Promise((resolve, reject) => { sent.push({ request, yes: () => resolve({}), no: why => reject(new Error(why)) }) }), refresh: async () => {} } as never
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  let queues = [{ id: "default", workflow_id: "w", alias: "default", priority: 0, enabled: true }, { id: "q-1", workflow_id: "w", alias: "night", priority: 2, enabled: true }]
  const show = () => act(async () => root.render(<ActionNoticeProvider notify={message => { said.push(message) }}>
    <WorkflowQueues session={{ id: "s", workflow_prompt_queues: queues, workflow_queued_prompts: [{ id: "p", queue_id: "q-1", workflow_id: "w", status: "queued", prompt: "Water the plants" }] } as never} workflowId="w" controller={controller} run={action => { void action() }} />
  </ActionNoticeProvider>))
  await show()
  const press = (label: string, row = "") => act(async () => { [...host.querySelectorAll<HTMLElement>(`${row} button, ${row} input[type=checkbox]`)].find(node => (node.getAttribute("aria-label") ?? node.textContent?.trim()) === label)!.click() })
  return { host, said, sent, press, answer: (run: () => void) => act(async () => { run() }), machineSays: (next: typeof queues) => { queues = next; return show() }, names: () => [...host.querySelectorAll("[data-workflow-queue]")].map(row => row.getAttribute("data-workflow-queue")) }
}

test("a removed queue and its waiting prompts go with the press and come back when the machine refuses", async t => {
  const at = await list(t)
  await at.press("Delete night queue")
  assert.deepEqual(at.names(), ["default"])
  assert.doesNotMatch(at.host.textContent!, /Water the plants/)
  assert.equal(at.host.querySelectorAll("button:disabled").length, 1, "only Add, which has no name yet: nothing else waits for the machine")
  await at.answer(() => at.sent[0]!.no("The queue is in use."))
  assert.deepEqual(at.names(), ["default", "q-1"])
  assert.match(at.said[0]!, /in use/)
})

test("a switched queue shows its new state at once, also when it is switched twice before the machine answers", async t => {
  const at = await list(t), on = () => at.host.querySelector<HTMLInputElement>('[aria-label="Enable night queue"]')!.checked
  await at.press("Enable night queue"); assert.equal(on(), false)
  await at.press("Enable night queue"); assert.equal(on(), true)
  await at.answer(() => at.sent[0]!.yes()); assert.equal(on(), true, "the answer to the first press does not undo the second")
  await at.answer(() => at.sent[1]!.yes()); assert.equal(on(), true)
  assert.deepEqual(at.said, [])
})

test("a new queue stands in the list with the press and is there once when the machine lists it", async t => {
  const at = await list(t), field = at.host.querySelector<HTMLInputElement>('[aria-label="New queue alias"]')!
  await act(async () => { Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(field, "day"); field.dispatchEvent(new window.Event("input", { bubbles: true })) })
  await at.press("Add")
  assert.deepEqual(at.names(), ["default", "q-1", "adding:day"])
  await at.machineSays([{ id: "default", workflow_id: "w", alias: "default", priority: 0, enabled: true }, { id: "q-2", workflow_id: "w", alias: "day", priority: 0, enabled: true }])
  assert.deepEqual(at.names(), ["default", "q-2"])
  await at.answer(() => at.sent[0]!.yes())
  assert.deepEqual(at.names(), ["default", "q-2"])
})
