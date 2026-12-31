// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createStore, type RoomSession } from "@chariox/terminal-domain"
import type { RuntimeSessionSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { ActionNoticeProvider } from "../data/data-context.js"
import { id, mount } from "../shell-test-support.js"
import { EdgeSettings } from "./edge-settings.js"
import { EndpointSettings } from "./endpoint-settings.js"
import { ExitSettings } from "./exit-settings.js"
import { sendWorkflowCommand } from "./workflow-commands.js"
import type { WorkflowSession } from "../data/workflow-session.js"
import { workflowViewports } from "./workflow-viewports.js"
import WorkflowWorkbench from "./workflow-workbench.js"

const INTERNAL_A = "agent-f2809215cea135fd5ec59018955632c6"
const INTERNAL_B = "agent-99887766554433221100aabbccddeeff"
const NODE_A = "node-1122334455667788"
const NODE_B = "node-8877665544332211"

const baseWorkflow: RuntimeWorkflowSummary = {
  id: "wf-1",
  alias: "review-flow",
  revision: 1,
  nodes: [
    { id: NODE_A, agent_id: INTERNAL_A, public_label: INTERNAL_A, can_complete_workflow_run: false },
    { id: NODE_B, agent_id: INTERNAL_B, public_label: null, can_complete_workflow_run: true },
    { id: "node-aabbccddeeff0011", agent_id: "agent-00112233445566778899aabbccddeeff", public_label: "Reviewer", can_complete_workflow_run: false },
  ],
  edges: [{ id: "edge-1", from_node_id: NODE_A, to_node_id: NODE_B }],
  endpoints: [{ id: "ep-1", alias: "intake", entry_node_id: NODE_A }],
}

const baseSession: RuntimeSessionSummary = {
  id: "room-1",
  agents: [
    { id: INTERNAL_A, alias: "agent-1" },
    { id: INTERNAL_B, alias: "agent-2" },
    { id: "agent-00112233445566778899aabbccddeeff", alias: "agent-3" },
  ],
  workflows: [baseWorkflow],
  workflow_prompt_queues: [],
  workflow_queued_prompts: [],
  workflow_runs: [],
} as unknown as RuntimeSessionSummary

function fakeController(designCalls: unknown[] = []): WorkflowSession {
  const store = createStore({
    phase: "ready" as const,
    session: baseSession,
    error: null,
    providerRuns: new Map(),
    starting: new Set<string>(),
    kernelLogs: [],
    schemas: [],
    schemasError: null,
    listeners: [],
    triggers: [],
  })
  return {
    state: store,
    refresh: async () => {},
    design: async (op: unknown) => { designCalls.push(op) },
    move: async () => {},
    request: async () => ({}),
    query: async () => ({}),
  } as unknown as WorkflowSession
}

async function render(t: TestContext, element: React.ReactNode) {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(element))
  return host
}

test("EdgeSettings shows bound agent names instead of internal IDs in From/To details", async t => {
  const host = await render(
    t,
    <EdgeSettings workflow={baseWorkflow} edge={baseWorkflow.edges![0]!} session={baseSession} controller={fakeController()} run={() => {}} />,
  )
  const values = [...host.querySelectorAll("dl[aria-label='Edge details'] dd")].map(el => el.textContent)
  assert.deepEqual(values, ["agent-1", "agent-2"])
  assert.doesNotMatch(host.textContent ?? "", /f2809215|99887766|11223344|88776655/)
})

test("EndpointSettings shows human node names without internal IDs in summary and dropdown", async t => {
  const host = await render(
    t,
    <EndpointSettings workflow={baseWorkflow} endpoint={baseWorkflow.endpoints![0]!} session={baseSession} roomId="room-1" controller={fakeController()} run={() => {}} />,
  )
  const entryField = host.querySelector(".workflow-endpoint-field")
  const summary = entryField?.querySelector("summary")?.textContent?.trim()
  assert.equal(summary, "agent-1")
  const options = [...(entryField?.querySelectorAll(".agent-option-choice") ?? [])].map(el => el.textContent?.trim())
  assert.deepEqual(options, ["agent-1", "agent-2", "Reviewer"])
  assert.doesNotMatch(host.textContent ?? "", /f2809215|99887766|11223344|88776655/)
})

test("ExitSettings shows bound agent name instead of internal ID in Node detail", async t => {
  const host = await render(
    t,
    <ExitSettings workflow={baseWorkflow} node={baseWorkflow.nodes![1]!} session={baseSession} kernelId="k1" controller={fakeController()} run={() => {}} />,
  )
  const dts = [...host.querySelectorAll("dl[aria-label='Exit details'] dt")]
  const dds = [...host.querySelectorAll("dl[aria-label='Exit details'] dd")]
  const nodeIdx = dts.findIndex(el => el.textContent === "Node")
  assert.equal(dds[nodeIdx]?.textContent, "agent-2")
  assert.doesNotMatch(host.textContent ?? "", /99887766|88776655/)
})

test("WorkflowWorkbench endpoint add command derives default alias from bound agent name, never raw internal ID", async t => {
  const shell = await mount(t)
  const previous = globalThis.ResizeObserver
  const observer = class { observe() {} unobserve() {} disconnect() {} }
  Object.assign(globalThis, { ResizeObserver: observer })
  Object.assign(shell.doc.defaultView!, { ResizeObserver: observer })
  const designCalls: Array<{ kind: string; endpoint?: { alias?: string } }> = []
  const controller = fakeController(designCalls)
  const room = { state: createStore({ agents: [] }) } as unknown as RoomSession
  const host = shell.doc.createElement("div")
  shell.doc.body.append(host)
  const root = createRoot(host)
  const noop = () => {}
  t.after(async () => { await act(async () => root.unmount()); host.remove(); Object.assign(globalThis, { ResizeObserver: previous }) })
  await act(async () => root.render(
    <ActionNoticeProvider notify={noop}>
      <WorkflowWorkbench
        viewports={workflowViewports(null, null)}
        deskActive
        controller={controller}
        room={room}
        navigator={shell.navigator}
        kernelId={id("k1")}
        roomId="room-1"
        tab={{ id: "t1", kind: "workflow", workflowId: "wf-1" }}
        actions={{ workflow: noop, node: noop, openWorkflow: noop, surface: noop }}
      />
    </ActionNoticeProvider>,
  ))
  let answer!: ReturnType<typeof sendWorkflowCommand>
  await act(async () => { answer = sendWorkflowCommand(host, { kind: "endpoint", action: "add", node: NODE_A }) })
  const result = await answer
  assert.equal(result.ok, true)
  const added = designCalls.find(op => op.kind === "endpoint_add")
  assert.ok(added?.endpoint?.alias)
  assert.equal(added!.endpoint!.alias, "agent-1-input-1")
  assert.doesNotMatch(added!.endpoint!.alias!, /f2809215|11223344/)
})
