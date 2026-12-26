// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { ActionNoticeProvider } from "../data/data-context.js"
import { workflowStylesPart004 } from "../../styles/workflows/part-004.js"
import { workflowStyles } from "./workflow-styles.js"
import { WorkflowQueues } from "./workflow-queues.js"

/** A refusal in the kernel's own words (`InvalidWorkflowGraphReference`), as its client passes it on. */
const refused = (why: string) => `kernel transport \`UpdateWorkflowPromptQueue\` failed: workflow node reference \`01a2a5271c510001\` is invalid in workflow \`01a2a5271c060001\` for session \`18f3a8e3b40bd4eb\`: ${why} (code=request_failed retryable=false)`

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

test("an emptied queue goes with the press on Delete and comes back when the machine refuses", async t => {
  const at = await list(t)
  await at.press("Clear", '[data-workflow-queue="q-1"]')
  assert.doesNotMatch(at.host.textContent!, /Water the plants/)
  await at.press("Delete night queue")
  assert.deepEqual(at.names(), ["default"])
  assert.equal(at.host.querySelectorAll("button:disabled").length, 1, "only Add, which has no name yet: nothing else waits for the machine")
  await at.answer(() => at.sent[0]!.yes())
  await at.answer(() => at.sent[1]!.no(refused("workflow prompt queue has queued prompts")))
  assert.deepEqual(at.names(), ["default", "q-1"])
  assert.equal(at.said[0], "Couldn’t change this queue: Prompts are waiting in it. Clear them first.")
})

test("a queue with waiting prompts stays until the machine answers, because the machine keeps it", async t => {
  const at = await list(t)
  await at.press("Delete night queue")
  assert.deepEqual(at.names(), ["default", "q-1"])
  assert.match(at.host.textContent!, /Water the plants/)
  await at.answer(() => at.sent[0]!.no(refused("workflow prompt queue has queued prompts")))
  assert.deepEqual(at.names(), ["default", "q-1"])
  assert.equal(at.said[0], "Couldn’t change this queue: Prompts are waiting in it. Clear them first.")
})

test("a refused change is told although another control of the same queue was pressed after it", async t => {
  const at = await list(t), field = () => at.host.querySelector<HTMLInputElement>('[data-workflow-queue="q-1"] input:not([type])')!, on = () => at.host.querySelector<HTMLInputElement>('[data-workflow-queue="q-1"] input[type=checkbox]')!.checked
  await act(async () => { Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(field(), "default"); field().dispatchEvent(new window.Event("input", { bubbles: true })) })
  await at.press("Save", '[data-workflow-queue="q-1"]')
  await act(async () => { at.host.querySelector<HTMLInputElement>('[data-workflow-queue="q-1"] input[type=checkbox]')!.click() })
  assert.deepEqual([field().value, on()], ["default", false])
  await at.answer(() => at.sent[0]!.no(refused("workflow prompt queue alias already exists")))
  assert.deepEqual([field().value, on()], ["night", false], "only the refused name goes back")
  assert.equal(at.said[0], "Couldn’t change this queue: Another queue has this name.")
  await at.answer(() => at.sent[1]!.yes())
  assert.equal(at.said.length, 1)
})

test("a new queue the machine lists in small letters does not stand there twice", async t => {
  const at = await list(t), field = at.host.querySelector<HTMLInputElement>('[aria-label="New queue alias"]')!
  await act(async () => { Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(field, "Day"); field.dispatchEvent(new window.Event("input", { bubbles: true })) })
  await at.press("Add")
  await at.machineSays([{ id: "default", workflow_id: "w", alias: "default", priority: 0, enabled: true }, { id: "q-2", workflow_id: "w", alias: "day", priority: 0, enabled: true }])
  assert.deepEqual(at.names(), ["default", "q-2"])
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

test("WorkflowQueues checks queued prompts per queue in O(Q + P) instead of scanning all prompts per queue", async t => {
  let idReads = 0
  const queues = Array.from({ length: 20 }, (_, i) => {
    const base = { workflow_id: "w", alias: `queue-${i}`, priority: i, enabled: true }
    Object.defineProperty(base, "id", { enumerable: true, get: () => { idReads++; return `q-${i}` } })
    return base
  })
  const prompts = Array.from({ length: 30 }, (_, i) => ({ id: `p-${i}`, queue_id: `q-${i % 20}`, workflow_id: "w", status: "queued", prompt: `Prompt ${i}` }))
  const controller = { request: async () => ({}), refresh: async () => {} } as never
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<ActionNoticeProvider notify={() => {}}>
    <WorkflowQueues session={{ id: "s", workflow_prompt_queues: queues, workflow_queued_prompts: prompts } as never} workflowId="w" controller={controller} run={action => { void action() }} />
  </ActionNoticeProvider>))
  assert.ok(idReads <= 150, `expected <= 150 queue.id reads (O(Q + P)), got ${idReads}`)
})

test("row 2197: workflow queue checkboxes carry zero padding and center their white tick inside the box", () => {
  const boxRule = workflowStyles.match(/\.terminal-os \.workflow-settings input\[type="checkbox"\] \{([^}]*)\}/)?.[1] ?? ""
  assert.match(boxRule, /\bpadding:\s*0\b/, "workflow checkbox resets padding so generic input padding cannot push its tick into the corner")
  const tickRule = workflowStyles.match(/\.terminal-os \.workflow-settings input\[type="checkbox"\]:checked:not\(:indeterminate\)::after \{([^}]*)\}/)?.[1] ?? ""
  assert.match(tickRule, /translate\([^)]+\)\s+rotate\(/, "translate before rotating so the tick stays centered instead of shifting right")
  assert.doesNotMatch(workflowStylesPart004, /\.workflow-queue-row input\s*,/, "legacy workflow-queue-row input rule must not style checkboxes")
})
