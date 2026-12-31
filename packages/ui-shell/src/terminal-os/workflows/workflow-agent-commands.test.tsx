// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 883: what an agent's workflow.endpoint and workflow.code calls do in a mounted workbench (review P2s @ bbc37e5fa4).
import "../test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createStore, type RoomSession } from "@chariox/terminal-domain"

import { id, mount } from "../shell-test-support.js"
import { ActionNoticeProvider } from "../data/data-context.js"
import { sendWorkflowCommand } from "./workflow-commands.js"
import WorkflowWorkbench from "./workflow-workbench.js"
import { workflowViewports } from "./workflow-viewports.js"
import type { WorkflowSession } from "../data/workflow-session.js"

const session = {
  id: "r",
  agents: [],
  workflow_prompt_queues: [{ id: "q1", workflow_id: "w", alias: "first" }, { id: "q2", workflow_id: "w", alias: "second" }],
  workflows: [{ id: "w", alias: "review-flow", revision: 5, nodes: [{ id: "n", public_label: "Review" }], endpoints: [{ id: "e1", alias: "request", entry_node_id: "n" }, { id: "e2", alias: "intake", entry_node_id: "n" }] }],
}

async function workbench(t: TestContext, controller: Partial<WorkflowSession> = {}, notify: (message: string) => void = () => {}) {
  const shell = await mount(t)
  const previous = globalThis.ResizeObserver
  const observer = class { observe() {} unobserve() {} disconnect() {} }
  Object.assign(globalThis, { ResizeObserver: observer })
  Object.assign(shell.doc.defaultView!, { ResizeObserver: observer })
  const room = { state: createStore({ agents: [] }) } as unknown as RoomSession
  const host = shell.doc.createElement("div"); shell.doc.body.append(host)
  const root = createRoot(host), noop = () => {}
  const full = { state: createStore({ phase: "ready", error: null, providerRuns: new Map(), session }), ...controller } as unknown as WorkflowSession
  await act(async () => root.render(<ActionNoticeProvider notify={notify}><WorkflowWorkbench viewports={workflowViewports(null, null)} deskActive controller={full} room={room} navigator={shell.navigator} kernelId={id("k1")} roomId="r" tab={{ id: "t", kind: "workflow", workflowId: "w" }} actions={{ workflow: noop, node: noop, openWorkflow: noop, surface: noop }} /></ActionNoticeProvider>))
  t.after(async () => { await act(async () => root.unmount()); host.remove(); Object.assign(globalThis, { ResizeObserver: previous }) })
  // Started inside act so the shell draws what the command changes; the answer may wait for that drawing.
  const send = async (command: Parameters<typeof sendWorkflowCommand>[1]) => {
    let answer!: ReturnType<typeof sendWorkflowCommand>
    await act(async () => { answer = sendWorkflowCommand(host, command) })
    return answer
  }
  // The entry point whose inspector shows, and the queue its Queue row shows.
  const shown = () => {
    const settings = host.querySelector<HTMLElement>("[data-workflow-endpoint-settings]")
    const alias = settings?.querySelector<HTMLInputElement>(".workflow-inspector-text input")?.value ?? null
    const queue = [...settings?.querySelectorAll<HTMLElement>(".workflow-endpoint-field") ?? []].find(field => field.firstElementChild?.textContent === "Queue")?.querySelector("summary span")?.textContent ?? null
    return { alias, queue }
  }
  return { host, send, shown }
}

test("workflow.endpoint select_queue with the inspector closed opens the entry point on the queue it names, and answers once it shows", async t => {
  const { send, shown } = await workbench(t)
  assert.deepEqual(shown(), { alias: null, queue: null }, "no inspector is open")
  const result = await send({ kind: "endpoint", action: "select_queue", endpoint: "request", queue: "second" })
  assert.deepEqual(result, { ok: true, detail: { workflow: "w", endpoint: "e1", queue: "q2" } })
  assert.deepEqual(shown(), { alias: "request", queue: "second" }, "the inspector shows the queue the agent chose, not the first one")
})

test("workflow.endpoint select_queue for another entry point than the one shown opens that one on the queue it names", async t => {
  const { send, shown } = await workbench(t)
  assert.equal((await send({ kind: "endpoint", action: "select_queue", endpoint: "request", queue: "first" })).ok, true)
  assert.deepEqual(shown(), { alias: "request", queue: "first" })
  const result = await send({ kind: "endpoint", action: "select_queue", endpoint: "intake", queue: "second" })
  assert.deepEqual(result, { ok: true, detail: { workflow: "w", endpoint: "e2", queue: "q2" } })
  assert.deepEqual(shown(), { alias: "intake", queue: "second" })
  // The open entry point's own inspector still selects its queue in place.
  assert.deepEqual(await send({ kind: "endpoint", action: "select_queue", endpoint: "intake", queue: "first" }), { ok: true, detail: { endpoint: "e2", queue: "q1" } })
  assert.deepEqual(shown(), { alias: "intake", queue: "first" })
})

test("workflow.code download starts the browser download the Code surface's Download button starts", async t => {
  const source = "export default workflow\n"
  const { send } = await workbench(t, { code: async () => source })
  const downloads: { name: string; href: string }[] = []
  const blobs = new Map<string, Blob>()
  const anchor = document.defaultView!.HTMLAnchorElement.prototype
  const click = anchor.click, create = URL.createObjectURL, revoke = URL.revokeObjectURL
  anchor.click = function (this: HTMLAnchorElement) { if (this.download) downloads.push({ name: this.download, href: this.href }) }
  URL.createObjectURL = (blob: Blob) => { const url = `blob:test/${blobs.size}`; blobs.set(url, blob); return url }
  URL.revokeObjectURL = () => {}
  t.after(() => { anchor.click = click; URL.createObjectURL = create; URL.revokeObjectURL = revoke })
  const result = await send({ kind: "code", action: "download" })
  assert.equal(result.ok, true)
  assert.deepEqual(downloads, [{ name: "review-flow.js", href: "blob:test/0" }], "the browser was handed the file")
  assert.equal(await blobs.get("blob:test/0")!.text(), source)
})

test("a refused Stop says why: the run was shown as stopped for a moment", async t => {
  const said: string[] = [], state = createStore({ phase: "ready", error: null, providerRuns: new Map(), session: { ...session, workflow_runs: [{ id: "run-1", workflow_id: "w", status: "Running", created_at_ms: 1 }] } })
  const { host } = await workbench(t, { state, request: async () => { throw new Error("workflow run `ae0d0bcdb7ac92e441d2fee807d495ae` cannot perform `cancel workflow run` while Completed") } } as unknown as Partial<WorkflowSession>, message => { said.push(message) })
  const stop = host.querySelector<HTMLButtonElement>('[aria-label="Stop workflow"]')!
  assert.equal(stop.disabled, false)
  await act(async () => { stop.click(); await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.deepEqual(said, ["Couldn’t change this workflow: The run is already completed."])
})
