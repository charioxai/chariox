// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Reads the kernel's `AgentTree` reply once at the wire boundary (local protocol 1000): the rest of the web trusts the
// typed tree. A reply that is not a tree for the asked agent is refused, so the view keeps what it last showed.
import { readLiveness, readUsageLimit } from "@chariox/terminal-domain"
import type { AgentTree, AgentTreeNode, AgentTreeNodeState } from "./sub-agent-tree.js"

const states: readonly AgentTreeNodeState[] = ["starting", "running", "waiting", "idle", "ended", "error", "time_limit_ended", "unreachable"]
const outcomes: readonly NonNullable<AgentTreeNode["outcome"]>[] = ["completed", "cancelled", "interrupted_by_restart", "overloaded", "usage_limit", "sign_in_required", "provider_crashed", "model_refused", "network", "stream_ended", "other", "unknown"]

const record = (value: unknown): Record<string, unknown> | null => typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : null
const count = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= 0
const malformed = () => new Error("The machine returned a malformed sub-agent tree.")

function readNode(value: unknown, root: string): AgentTreeNode {
  const node = record(value)
  if (!node || typeof node.agent_id !== "string" || typeof node.provider !== "string" || !states.includes(node.state as AgentTreeNodeState) || !count(node.depth) || !count(node.created_at_ms)) throw malformed()
  const text = (field: string) => { const item = node[field]; if (item === null || item === undefined) return null; if (typeof item !== "string") throw malformed(); return item }
  const mode = text("execution_mode"), permission = text("permission_level"), effort = text("effort")
  const account = text("account_profile"), workspace = text("workspace_id"), worktree = text("worktree_id"), worker = text("worker_kernel_id")
  if ((mode !== null && mode !== "build" && mode !== "plan") || (permission !== null && permission !== "required" && permission !== "yolo")) throw malformed()
  const room = text("room_id"), roomAlias = text("room_alias"), startedBy = text("started_by"), activePrompt = text("active_prompt_id")
  const deadline = node.deadline_ms ?? null
  if (deadline !== null && !count(deadline)) throw malformed()
  // A kind a newer kernel added is read as `unknown`, as for turn outcomes.
  const outcome = text("outcome")
  const reason = text("reason")
  const usageLimit = readUsageLimit(node.usage_limit_stop)
  const liveness = readLiveness(node.liveness)
  return {
    agent_id: node.agent_id,
    parent_agent_id: text("parent_agent_id") ?? root,
    ...(room ? { room_id: room } : {}),
    ...(roomAlias ? { room_alias: roomAlias } : {}),
    ...(startedBy ? { started_by: startedBy } : {}),
    kernel_id: text("kernel_id"),
    alias: text("alias") ?? node.agent_id,
    provider: node.provider,
    model: text("model") ?? "",
    ...(mode ? { execution_mode: mode } : {}),
    ...(permission ? { permission_level: permission } : {}),
    ...(effort ? { effort } : {}),
    ...(account ? { account_profile: account } : {}),
    ...(workspace ? { workspace_id: workspace } : {}),
    ...(worktree ? { worktree_id: worktree } : {}),
    ...(worker ? { worker_kernel_id: worker } : {}),
    depth: node.depth,
    state: node.state as AgentTreeNodeState,
    outcome: outcome === null ? null : outcomes.includes(outcome as never) ? outcome as AgentTreeNode["outcome"] : "unknown",
    ...(reason ? { reason } : {}),
    needs_user: node.needs_user === true,
    deadline_ms: deadline,
    created_at_ms: node.created_at_ms,
    ...(activePrompt ? { active_prompt_id: activePrompt } : {}),
    ...(usageLimit ? { usageLimit } : {}),
    ...(liveness ? { liveness } : {}),
    ...(node.hidden === true ? { hidden: true } : {}),
  }
}

/** The tree below `root` from a `ListDescendants` reply; throws when the reply is not one. */
export function readAgentTree(response: unknown, root: string): AgentTree {
  const tree = record(record(response)?.AgentTree && record(record(response)!.AgentTree)?.tree)
  const totals = record(tree?.totals)
  if (!tree || tree.root !== root || !count(tree.rev) || !totals || !count(totals.live) || !count(totals.running) || !count(totals.needs_user) || !Array.isArray(tree.nodes)) throw malformed()
  return { root, rev: tree.rev, totals: { live: totals.live, running: totals.running, needs_user: totals.needs_user }, nodes: tree.nodes.map(node => readNode(node, root)) }
}
