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
import { sendWorkflowCommand } from "./workflow-commands.js"
import { workflowInspectorTitle } from "./workflow-inspector-title.js"
import type { WorkflowSession } from "../data/workflow-session.js"
import { workflowViewports } from "./workflow-viewports.js"
import WorkflowWorkbench from "./workflow-workbench.js"

const AGENT_A = "agent-f2809215cea135fd5ec59018955632c6"
const AGENT_B = "agent-99887766554433221100aabbccddeeff"
const NODE_A = "01a2afe2-1111-4222-8333-112233445566"
const NODE_B = "01a2afe2-2222-4333-8444-887766554433"
const EDGE_ID = "01a2afe2-3333-4444-8555-abcdef012345"
const ENDPOINT_ID = "01a2afe2-4444-4555-8666-fedcba987654"
const ENDPOINT_RAW_ID = "01a2afe2-5555-4666-8777-001122334455"

const workflow: RuntimeWorkflowSummary = {
  id: "wf-1",
  alias: "review-flow",
  revision: 1,
  nodes: [
    { id: NODE_A, agent_id: AGENT_A, public_label: AGENT_A, can_complete_workflow_run: false },
    { id: NODE_B, agent_id: AGENT_B, public_label: null, can_complete_workflow_run: true },
  ],
  edges: [{ id: EDGE_ID, from_node_id: NODE_A, to_node_id: NODE_B }],
  endpoints: [
    { id: ENDPOINT_ID, alias: "intake", entry_node_id: NODE_A },
    { id: ENDPOINT_RAW_ID, alias: "", entry_node_id: NODE_A },
  ],
}

const session: RuntimeSessionSummary = {
  id: "room-1",
  agents: [
    { id: AGENT_A, alias: "agent-1" },
    { id: AGENT_B, alias: "agent-2" },
  ],
  workflows: [workflow],
  workflow_prompt_queues: [],
  workflow_queued_prompts: [],
  workflow_runs: [],
} as unknown as RuntimeSessionSummary

async function mountWorkbench(t: TestContext) {
  const shell = await mount(t)
  const previous = globalThis.ResizeObserver
  const observer = class { observe() {} unobserve() {} disconnect() {} }
  Object.assign(globalThis, { ResizeObserver: observer })
  Object.assign(shell.doc.defaultView!, { ResizeObserver: observer })
  const store = createStore({
    phase: "ready" as const,
    session,
    error: null,
    providerRuns: new Map(),
    starting: new Set<string>(),
    kernelLogs: [],
    schemas: [],
    schemasError: null,
    listeners: [],
    triggers: [],
  })
  const controller = {
    state: store,
    refresh: async () => {},
    design: async () => {},
    move: async () => {},
    request: async () => ({}),
    query: async () => ({}),
  } as unknown as WorkflowSession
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
  return host
}

function inspectorHeading(host: HTMLElement): [string, string] {
  const head = host.querySelector(".workflow-inspector-head")
  assert.ok(head, "inspector header should be rendered")
  return [
    head.querySelector("small")?.textContent?.trim() ?? "",
    head.querySelector("strong")?.textContent?.trim() ?? "",
  ]
}

test("WorkflowWorkbench inspector headings show human names for Edge, Entry point, and Exit instead of raw IDs", async t => {
  const host = await mountWorkbench(t)

  let answer!: ReturnType<typeof sendWorkflowCommand>
  await act(async () => { answer = sendWorkflowCommand(host, { kind: "inspect", target: "edge", id: EDGE_ID }) })
  assert.equal((await answer).ok, true)
  assert.deepEqual(inspectorHeading(host), ["Edge", "agent-1 → agent-2"])

  await act(async () => { answer = sendWorkflowCommand(host, { kind: "inspect", target: "endpoint", id: ENDPOINT_ID }) })
  assert.equal((await answer).ok, true)
  assert.deepEqual(inspectorHeading(host), ["Entry point", "intake"])

  await act(async () => { answer = sendWorkflowCommand(host, { kind: "inspect", target: "endpoint", id: ENDPOINT_RAW_ID }) })
  assert.equal((await answer).ok, true)
  assert.deepEqual(inspectorHeading(host), ["Entry point", "agent-1"])

  await act(async () => { answer = sendWorkflowCommand(host, { kind: "inspect", target: "exit", id: NODE_B }) })
  assert.equal((await answer).ok, true)
  assert.deepEqual(inspectorHeading(host), ["Exit", "agent-2"])

  const headingText = host.querySelector(".workflow-inspector-head")?.textContent ?? ""
  assert.doesNotMatch(headingText, /01a2afe2|f2809215|99887766/)
})

test("workflowInspectorTitle uses custom step labels and never leaks raw UUIDs for missing targets", () => {
  const labeledWorkflow: RuntimeWorkflowSummary = {
    ...workflow,
    nodes: [
      { id: NODE_A, agent_id: AGENT_A, public_label: "Planner", can_complete_workflow_run: false },
      { id: NODE_B, agent_id: AGENT_B, public_label: "Reviewer", can_complete_workflow_run: true },
    ],
    endpoints: [{ id: ENDPOINT_RAW_ID, alias: ENDPOINT_RAW_ID, entry_node_id: NODE_A }],
  }
  assert.deepEqual(workflowInspectorTitle({ type: "edge", id: EDGE_ID }, labeledWorkflow, session), ["Edge", "Planner → Reviewer"])
  assert.deepEqual(workflowInspectorTitle({ type: "endpoint", id: `endpoint:${ENDPOINT_RAW_ID}` }, labeledWorkflow, session), ["Entry point", "Planner"])
  assert.deepEqual(workflowInspectorTitle({ type: "exit", id: `exit:${NODE_B}` }, labeledWorkflow, session), ["Exit", "Reviewer"])
  assert.deepEqual(workflowInspectorTitle({ type: "edge", id: "01a2afe2-9999-4000-8000-000000000000" }, labeledWorkflow, session), ["Edge", "Edge"])
  assert.deepEqual(workflowInspectorTitle({ type: "endpoint", id: "endpoint:01a2afe2-9999-4000-8000-000000000000" }, labeledWorkflow, session), ["Entry point", "Entry point"])
  assert.deepEqual(workflowInspectorTitle({ type: "exit", id: "exit:01a2afe2-9999-4000-8000-000000000000" }, labeledWorkflow, session), ["Exit", "Agent"])
})
