// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The ancestry of a sub-agent for its pane's header: the Room agent first, the sub-agent last, one step per parent edge of the kernel's tree.
import type { AgentTree } from "./sub-agent-tree.js"

export interface AgentPathStep { readonly id: string; readonly name: string }

/** `null` when no tree holds `agentId`. A bad report with a loop of parents ends the path at the loop. */
export function subAgentPath(trees: readonly AgentTree[], agentId: string, nameOf: (agentId: string) => string): readonly AgentPathStep[] | null {
  for (const tree of trees) {
    const nodes = new Map(tree.nodes.map(node => [node.agent_id, node]))
    if (!nodes.has(agentId)) continue
    const path: AgentPathStep[] = []
    const seen = new Set<string>()
    for (let id: string | undefined = agentId; id !== undefined && !seen.has(id); ) {
      seen.add(id)
      const node = nodes.get(id)
      path.unshift({ id, name: node?.alias ?? nameOf(id) })
      id = node ? (nodes.has(node.parent_agent_id) ? node.parent_agent_id : undefined) : undefined
    }
    return [{ id: tree.root, name: nameOf(tree.root) }, ...path]
  }
  return null
}
