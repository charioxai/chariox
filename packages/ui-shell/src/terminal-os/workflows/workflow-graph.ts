// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The prototype's Flow canvas, projected from kernel ids and positions rather than sample members.
import { MarkerType, type Edge, type Node } from "@xyflow/react"
import type { WorkflowPromptNode } from "@chariox/terminal-domain"
import { readAgentExtensionGrants } from "@chariox/terminal-domain/extensions"
import type { RuntimeSessionSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { workflowNodeAgentName, workflowNodeCustomAlias, workflowNodeDisplayName } from "./workflow-node-name.js"

export type GraphData = {
  inspectorType: "node" | "endpoint" | "exit"
  label: string
  detail: string
  provider?: string
  agentId?: string | null
  ownerNodeId?: string
  working?: boolean
  extensions?: readonly { readonly kind: string; readonly name: string }[]
  extensionsActive?: boolean
  sourceSides?: readonly ("top" | "right" | "bottom" | "left")[]
  targetSides?: readonly ("top" | "right" | "bottom" | "left")[]
}
export type GraphNode = Node<GraphData, "agent" | "port">

/** The fixed size of an agent node on the canvas. */
const agentNodeSize = { width: 186, height: 108 } as const

type HandleSide = "top" | "right" | "bottom" | "left"

export function projectWorkflowGraph(session: RuntimeSessionSummary, workflow: RuntimeWorkflowSummary, promptNodes: readonly WorkflowPromptNode[], selectedNodeId: string | null, extensionsNodeId: string | null = null, workingAgents: ReadonlySet<string> = new Set()): { nodes: GraphNode[]; edges: Edge[] } {
  const layout = workflow.canvas_layout
  const definitions = workflow.nodes ?? []
  const rawEdges = workflow.edges ?? []
  const rawEndpoints = workflow.endpoints ?? []

  const agentById = new Map<string, NonNullable<RuntimeSessionSummary["agents"]>[number]>()
  for (const agent of session.agents ?? []) {
    const id = agent.id
    if (!agentById.has(id)) agentById.set(id, agent)
  }
  const promptById = new Map<string, WorkflowPromptNode>()
  for (const candidate of promptNodes) {
    if (!promptById.has(candidate.id)) promptById.set(candidate.id, candidate)
  }
  const runningNodeIds = new Set<string>()
  for (const run of session.workflow_runs ?? []) {
    if (run.workflow_id !== workflow.id || run.status?.toLowerCase() !== "running") continue
    for (const nodeRun of run.node_runs ?? []) {
      if (nodeRun.node_id && nodeRun.status?.toLowerCase() === "running") runningNodeIds.add(nodeRun.node_id)
    }
  }
  const sourceSidesByNode = new Map<string, Set<HandleSide>>()
  const targetSidesByNode = new Map<string, Set<HandleSide>>()
  const nodeIdSet = new Set<string>()
  for (const node of definitions) nodeIdSet.add(node.id)
  const edges: Edge[] = []
  for (const edge of rawEdges) {
    const fromId = edge.from_node_id
    const toId = edge.to_node_id
    if (fromId) {
      let sides = sourceSidesByNode.get(fromId)
      if (!sides) { sides = new Set(); sourceSidesByNode.set(fromId, sides) }
      sides.add((edge.source_side ?? "right") as HandleSide)
    }
    if (toId) {
      let sides = targetSidesByNode.get(toId)
      if (!sides) { sides = new Set(); targetSidesByNode.set(toId, sides) }
      sides.add((edge.target_side ?? "left") as HandleSide)
    }
    if (fromId && toId && nodeIdSet.has(fromId) && nodeIdSet.has(toId)) {
      edges.push({ id: edge.id, source: fromId, target: toId, sourceHandle: `${edge.source_side ?? "right"}-source`, targetHandle: `${edge.target_side ?? "left"}-target`, type: "bezier", markerEnd: { type: MarkerType.ArrowClosed, width: 12, height: 12 } })
    }
  }
  const entryNodeIds = new Set<string>()
  for (const endpoint of rawEndpoints) {
    if (endpoint.entry_node_id) entryNodeIds.add(endpoint.entry_node_id)
  }

  const nodes: GraphNode[] = definitions.map((node, index) => {
    const agent = node.agent_id ? agentById.get(node.agent_id) : undefined
    const prompt = promptById.get(node.id)
    const working = node.agent_id ? workingAgents.has(node.agent_id) || runningNodeIds.has(node.id) : false
    const sourceSet = sourceSidesByNode.get(node.id)
    const sourceSides = node.can_complete_workflow_run
      ? (sourceSet ? (sourceSet.has("right") ? [...sourceSet] : [...sourceSet, "right" as const]) : ["right" as const])
      : (sourceSet ? [...sourceSet] : [])
    const targetSet = targetSidesByNode.get(node.id)
    const targetSides = entryNodeIds.has(node.id)
      ? (targetSet ? (targetSet.has("left") ? [...targetSet] : [...targetSet, "left" as const]) : ["left" as const])
      : (targetSet ? [...targetSet] : [])
    const nameSource = { id: node.id, public_label: node.public_label || prompt?.name, agent_id: node.agent_id ?? prompt?.agentId }
    const label = workflowNodeDisplayName(nameSource, agent?.alias, "Agent")
    const customAlias = workflowNodeCustomAlias(nameSource)
    const agentName = workflowNodeAgentName(agent?.alias, node.agent_id ?? prompt?.agentId)
    const detail = customAlias && agentName && customAlias !== agentName ? agentName : ""
    return {
      id: node.id, type: "agent", position: layout?.nodes?.[node.id] ?? { x: 295 + index * 245, y: index % 2 ? 255 : 105 },
      // Its size is known: the node is drawn on the canvas's first frame instead of hidden until React Flow has measured it.
      selected: node.id === selectedNodeId, style: { width: agentNodeSize.width, height: agentNodeSize.height }, initialWidth: agentNodeSize.width, initialHeight: agentNodeSize.height,
      data: { sourceSides, targetSides, inspectorType: "node", label, agentId: node.agent_id ?? prompt?.agentId, provider: [agent?.provider, agent?.variant].filter(Boolean).join(" · "), detail, working, extensions: readAgentExtensionGrants(agent), extensionsActive: extensionsNodeId === node.id },
    }
  })
  for (const [index, endpoint] of rawEndpoints.entries()) {
    const id = `endpoint:${endpoint.id}`
    nodes.push({ id, type: "port", position: layout?.endpoints?.[endpoint.id] ?? { x: 70, y: 185 + index * 120 }, data: { inspectorType: "endpoint", ownerNodeId: endpoint.entry_node_id ?? undefined, label: endpoint.alias || endpoint.id, detail: "Entry point" } })
    nodeIdSet.add(id)
    if (endpoint.entry_node_id && nodeIdSet.has(endpoint.entry_node_id)) edges.push({ id: `endpoint-edge:${endpoint.id}`, source: id, target: endpoint.entry_node_id, targetHandle: "left-target", type: "bezier", label: endpoint.alias ?? undefined, markerEnd: { type: MarkerType.ArrowClosed, width: 12, height: 12 }, selectable: false })
  }
  let exitIndex = 0
  for (const node of definitions) {
    if (!node.can_complete_workflow_run) continue
    const id = `exit:${node.id}`
    nodes.push({ id, type: "port", position: layout?.exits?.[node.id] ?? { x: 350 + definitions.length * 245, y: 185 + exitIndex * 120 }, data: { inspectorType: "exit", ownerNodeId: node.id, label: "Final output", detail: workflow.run_output_schema_ref || "No output schema" } })
    edges.push({ id: `exit-edge:${node.id}`, source: node.id, target: id, sourceHandle: "right-source", type: "bezier", markerEnd: { type: MarkerType.ArrowClosed, width: 12, height: 12 }, selectable: false })
    exitIndex += 1
  }
  return { nodes, edges }
}
