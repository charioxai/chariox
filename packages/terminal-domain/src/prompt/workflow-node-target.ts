// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelLink } from "../platform/kernel-link.js"
import type { WorkflowNodeRef } from "../prompt-target.js"
import type { WorkflowPromptNode } from "./prompt-service.js"

const rec = (value: unknown): Record<string, unknown> | null =>
  value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null
const recs = (value: unknown): Record<string, unknown>[] =>
  Array.isArray(value) ? value.map(rec).filter((item): item is Record<string, unknown> => item !== null) : []
const str = (value: unknown): string => typeof value === "string" ? value : ""

/** Workflow definitions of a Room from `ListWorkflows`, because `SessionState` carries only `room_workflows` summaries. */
async function listRoomWorkflows(link: KernelLink, roomId: string): Promise<Record<string, unknown>[]> {
  const reply = await link.send<Record<string, unknown>>({ ListWorkflows: { session_id: roomId } })
  const listed = rec(reply.WorkflowsListed)
  if (!listed || !Array.isArray(listed.workflows)) {
    throw new Error("The machine did not return this Room's workflows. Reopen the Room.")
  }
  return recs(listed.workflows)
}

/** Resolves a selected Workflow canvas node to its current Room agent id. */
export async function nodeAgent(
  link: KernelLink,
  node: WorkflowNodeRef,
  readSession: (link: KernelLink, roomId: string) => Promise<Record<string, unknown>>,
): Promise<string> {
  const [state, workflows] = await Promise.all([readSession(link, node.sessionId), listRoomWorkflows(link, node.sessionId)])
  const matches = workflows
    .filter(workflow => !node.workflowId || workflow.id === node.workflowId)
    .flatMap(workflow => recs(workflow.nodes))
    .filter(candidate => candidate.id === node.nodeId)
  if (matches.length !== 1) throw new Error("This target has no unambiguous node in the Room. Select its Workflow again.")
  const agentId = str(matches[0]?.agent_id)
  if (!agentId || !recs(state.agents).some(agent => agent.id === agentId)) {
    throw new Error("This target has no agent in the Room. Select another target.")
  }
  return agentId
}

/** Lists prompt-selectable nodes of one Workflow using the kernel's public labels. */
export async function workflowNodes(link: KernelLink, roomId: string, workflowId: string): Promise<readonly WorkflowPromptNode[]> {
  const workflow = (await listRoomWorkflows(link, roomId)).find(candidate => candidate.id === workflowId)
  if (!workflow) throw new Error("This Workflow is no longer in the Room.")
  return recs(workflow.nodes).map(node => ({
    id: str(node.id),
    name: str(node.public_label) || str(node.alias) || str(node.name) || str(node.id),
    agentId: str(node.agent_id) || null,
  }))
}
