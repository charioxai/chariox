// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createStore, type KernelId, type Navigator, type RoomSession } from "@chariox/terminal-domain"
import type { RuntimeAgentSummary, RuntimeSessionSummary, RuntimeWorkflowNodeSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { projectWorkflowGraph } from "./workflow-graph.js"
import { NodeSettings } from "./node-settings.js"
import { isInternalWorkflowName, workflowNodeAgentName, workflowNodeCustomAlias, workflowNodeDisplayName } from "./workflow-node-name.js"
import type { WorkflowSession } from "../data/workflow-session.js"

const rawAgentId = "agent-5a5e5fd123456789abcdef0123456789"
const rawNodeId = "01a2af94784d0001"

test("Row 2491: workflowNodeDisplayName prefers custom alias, else agent name, never internal IDs", () => {
  assert.equal(isInternalWorkflowName(rawAgentId), true)
  assert.equal(isInternalWorkflowName(rawNodeId), true)
  assert.equal(isInternalWorkflowName("node-01a1cf196da00002"), true)
  assert.equal(isInternalWorkflowName("agent-1"), false)

  assert.equal(
    workflowNodeCustomAlias({ id: rawNodeId, public_label: rawAgentId, agent_id: rawAgentId }),
    "",
  )
  assert.equal(
    workflowNodeCustomAlias({ id: rawNodeId, public_label: rawNodeId, agent_id: rawAgentId }),
    "",
  )
  assert.equal(
    workflowNodeCustomAlias({ id: rawNodeId, public_label: "Reviewer", agent_id: rawAgentId }),
    "Reviewer",
  )

  assert.equal(
    workflowNodeDisplayName({ id: rawNodeId, public_label: rawAgentId, agent_id: rawAgentId }, "agent-1"),
    "agent-1",
  )
  assert.equal(
    workflowNodeDisplayName({ id: rawNodeId, public_label: "Reviewer", agent_id: rawAgentId }, "agent-1"),
    "Reviewer",
  )
  assert.equal(
    workflowNodeDisplayName({ id: rawNodeId, public_label: rawNodeId, agent_id: rawAgentId }, rawAgentId, "selected node"),
    "selected node",
  )
  assert.equal(workflowNodeAgentName("agent-1", rawAgentId), "agent-1")
  assert.equal(workflowNodeAgentName(rawAgentId, rawAgentId), "")
})

test("Row 2491: projectWorkflowGraph never puts raw internal IDs on canvas cards", () => {
  const session = {
    id: "room-1",
    agents: [{ id: rawAgentId, alias: "agent-1", provider: "dev-stub" }],
  } as unknown as RuntimeSessionSummary
  const workflow = {
    id: "wf-1",
    alias: "daily_brief",
    nodes: [
      { id: rawNodeId, agent_id: rawAgentId, public_label: rawAgentId },
      { id: "01a2af94784d0002", agent_id: rawAgentId, public_label: "Reviewer" },
    ],
    edges: [],
    endpoints: [],
  } as unknown as RuntimeWorkflowSummary

  const graph = projectWorkflowGraph(session, workflow, [], null)
  assert.equal(graph.nodes[0]!.data.label, "agent-1")
  assert.equal(graph.nodes[0]!.data.detail, "")
  assert.equal(graph.nodes[1]!.data.label, "Reviewer")
  assert.equal(graph.nodes[1]!.data.detail, "agent-1")
})

test("Row 2491: NodeSettings Alias field is empty with agent name placeholder when no custom alias was set", async t => {
  const node = {
    id: rawNodeId,
    agent_id: rawAgentId,
    public_label: rawAgentId,
    instructions: "",
    max_turns: null,
  } as unknown as RuntimeWorkflowNodeSummary
  const workflow = { id: "wf-1", alias: "daily_brief", nodes: [node], endpoints: [] } as unknown as RuntimeWorkflowSummary
  const agent = { id: rawAgentId, alias: "agent-1", provider: "dev-stub" } as unknown as RuntimeAgentSummary
  const controller = {
    state: createStore({ providerRuns: new Map() }),
    design: async () => {},
  } as unknown as WorkflowSession
  const room = {
    state: createStore({ agents: [], transcripts: {} }),
  } as unknown as RoomSession
  const emptyArr = { get: () => [] as const, subscribe: () => () => {} }
  const navigator = {
    kernels: { get: () => ({ byId: { k1: { name: "studio" } } }), subscribe: () => () => {} },
    launch: { get: () => ({ byKernel: {} }), subscribe: () => () => {} },
    stops: { turns: emptyArr, ends: emptyArr, stop: async () => {} },
    prompts: {
      configuration: async () => null,
      failures: emptyArr,
      submit: async () => {},
    },
    warmLaunch: () => {},
  } as unknown as Navigator

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => {
    root.render(
      <NodeSettings
        node={node}
        workflow={workflow}
        agent={agent}
        controller={controller}
        room={room}
        navigator={navigator}
        kernelId={"k1" as KernelId}
        roomId="room-1"
      />,
    )
  })
  const aliasInput = host.querySelector<HTMLInputElement>('[data-node-field="aliasDraft"]')
  assert.ok(aliasInput, "Alias input renders")
  assert.equal(aliasInput.value, "", "Alias input must be empty when only raw internal ID is present")
  assert.equal(aliasInput.placeholder, "agent-1", "Alias input must show agent name as pale placeholder")

  // Explicit custom alias still populates value directly
  const customNode = { ...node, public_label: "Reviewer" } as RuntimeWorkflowNodeSummary
  await act(async () => {
    root.render(
      <NodeSettings
        node={customNode}
        workflow={workflow}
        agent={agent}
        controller={controller}
        room={room}
        navigator={navigator}
        kernelId={"k1" as KernelId}
        roomId="room-1"
      />,
    )
  })
  assert.equal(aliasInput.value, "Reviewer")
  assert.equal(aliasInput.placeholder, "agent-1")
})
