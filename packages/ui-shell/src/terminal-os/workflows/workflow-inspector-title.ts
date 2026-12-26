// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { RuntimeSessionSummary, RuntimeWorkflowNodeSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { isInternalWorkflowName, workflowNodeAgentName, workflowNodeDisplayName } from "./workflow-node-name.js"

const rawUuidPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

export type WorkflowInspectorTarget = {
  readonly type: "workflow" | "node" | "node_extensions" | "edge" | "endpoint" | "exit"
  readonly id: string
}

function isRawIdentifier(value: string | null | undefined, knownIds: readonly (string | null | undefined)[] = []): boolean {
  const trimmed = value?.trim() ?? ""
  return isInternalWorkflowName(trimmed, knownIds) || rawUuidPattern.test(trimmed)
}

function nodeLabel(session: RuntimeSessionSummary, node: RuntimeWorkflowNodeSummary | undefined, fallback = "Agent"): string {
  const agent = node ? session.agents?.find(item => item.id === node.agent_id) : undefined
  return workflowNodeDisplayName(node, agent?.alias, fallback)
}

/** Human-readable `[kind, title]` heading for every workflow inspector panel, never surfacing raw internal IDs. */
export function workflowInspectorTitle(
  inspector: WorkflowInspectorTarget | null,
  workflow: RuntimeWorkflowSummary,
  session: RuntimeSessionSummary,
): readonly [string, string] {
  if (!inspector) return ["", ""]
  if (inspector.type === "node_extensions") {
    const node = workflow.nodes?.find(item => item.id === inspector.id)
    const agent = node ? session.agents?.find(item => item.id === node.agent_id) : undefined
    return ["Node extensions", `for ${workflowNodeAgentName(agent?.alias, agent?.id) || "Agent"}`]
  }
  if (inspector.type === "node") {
    const node = workflow.nodes?.find(item => item.id === inspector.id)
    return ["Node", nodeLabel(session, node)]
  }
  if (inspector.type === "workflow") {
    const alias = workflow.alias?.trim()
    if (alias && !isRawIdentifier(alias, [workflow.id])) return ["Workflow", alias]
    return ["Workflow", !isRawIdentifier(workflow.id) ? workflow.id : "Workflow"]
  }
  if (inspector.type === "edge") {
    const edge = workflow.edges?.find(item => item.id === inspector.id)
    if (!edge) return ["Edge", "Edge"]
    const fromNode = workflow.nodes?.find(item => item.id === edge.from_node_id)
    const toNode = workflow.nodes?.find(item => item.id === edge.to_node_id)
    return ["Edge", `${nodeLabel(session, fromNode)} → ${nodeLabel(session, toNode)}`]
  }
  if (inspector.type === "endpoint") {
    const endpointId = inspector.id.slice("endpoint:".length)
    const endpoint = workflow.endpoints?.find(item => item.id === endpointId)
    const alias = endpoint?.alias?.trim()
    if (alias && !isRawIdentifier(alias, [endpoint?.id])) return ["Entry point", alias]
    const entryNode = endpoint ? workflow.nodes?.find(item => item.id === endpoint.entry_node_id) : undefined
    return ["Entry point", entryNode ? nodeLabel(session, entryNode, "Entry point") : "Entry point"]
  }
  const exitNodeId = inspector.id.slice("exit:".length)
  const exitNode = workflow.nodes?.find(item => item.id === exitNodeId)
  return ["Exit", nodeLabel(session, exitNode)]
}
