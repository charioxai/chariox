// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The kernel's sub-agent projection, `ListDescendants` (design: docs/design/sub-agents.md section 8), as the web
// reads it after sub-agent-tree-reader.ts checked the reply. Nothing else here may depend on more than these fields.
import type { RoomLiveness, RoomUsageLimit, TurnOutcome } from "@chariox/terminal-domain"

export type AgentTreeNodeState = "starting" | "running" | "waiting" | "idle" | "ended" | "error" | "time_limit_ended" | "unreachable"

export interface AgentTreeNode {
  readonly agent_id: string
  readonly parent_agent_id: string
  readonly room_id?: string
  readonly room_alias?: string
  readonly started_by?: string
  readonly kernel_id: string | null
  readonly alias: string
  readonly provider: string
  readonly model: string
  /** The child's mode, permission level and variant as the kernel reports them; absent when it does not (read as a Room agent without overrides). */
  readonly execution_mode?: "build" | "plan"
  readonly permission_level?: "required" | "yolo"
  readonly effort?: string
  /** What the prompt footer shows of the child besides these: its account profile, workspace, worktree and the kernel that runs it when that is not the Room's. */
  readonly account_profile?: string
  readonly workspace_id?: string
  readonly worktree_id?: string
  readonly worker_kernel_id?: string
  readonly depth: number
  /** `waiting`: blocked on a decision held by an ancestor or the user. The node carries no card, holder or path. */
  readonly state: AgentTreeNodeState
  readonly outcome: TurnOutcome["kind"] | null
  readonly reason?: string
  /** True only while the user holds this node's decision; false or absent when an ancestor holds it. No holder identity. */
  readonly needs_user?: boolean
  readonly deadline_ms: number | null
  readonly created_at_ms: number
  /** The turn the child runs now, as the kernel reports it: what the sub-agents row's × cancels, and nothing else. */
  readonly active_prompt_id?: string
  /** Set while a provider usage limit has stopped the child and the person can still decide; the kernel keeps no sub-agent in the Room's agent list, so this is where its stop reaches a client. */
  readonly usageLimit?: RoomUsageLimit
  /** What the child waits on and a stall, from the kernel's report; absent when it names nothing (an idle or plainly running child). */
  readonly liveness?: RoomLiveness
  /** Row 1256: hidden from the parent's sub-agents stripe (never stopped; still openable from the side panel). */
  readonly hidden?: boolean
}

export interface AgentTree {
  /** The room agent the tree hangs under; its panel shows the stripe. */
  readonly root: string
  readonly rev: number
  readonly totals: { readonly live: number; readonly running: number; readonly needs_user: number }
  readonly nodes: readonly AgentTreeNode[]
}
