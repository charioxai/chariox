// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the sub-agents stripe and its list card show, selected from the kernel's projection: plain counts, one state
// word per agent, the hierarchy ordered working -> waiting -> rest at every level with creation order as tie-breaker.
// Status only; a decision is never read here.
import { agentStatusLine, turnOutcomeExplanation, type PromptAgentConfiguration, type RoomLiveness, type RoomUsageLimit } from "@chariox/terminal-domain"
import type { AgentTree, AgentTreeNode } from "./sub-agent-tree.js"

export type SubAgentWord = "running" | "waiting" | "needs you" | "idle" | "done" | "cancelled" | "error" | "unreachable"
export type SubAgentIconState = "working" | "waiting" | "idle" | "error" | "unreachable"

/** Activity ordering tier across every agent hierarchy: working first, then waiting, then the rest. */
export const agentActivityTier = (status: string): 0 | 1 | 2 =>
  status === "working" || status === "running" || status === "starting" ? 0
    : status === "waiting" || status === "needs you" ? 1
    : 2

/** Maps a sub-agent's word to its dot/spinner icon state (never blue `unread`). */
export const subAgentIconState = (word: SubAgentWord, unreachable = false): SubAgentIconState => {
  if (unreachable) return "unreachable"
  switch (word) {
    case "running": return "working"
    case "waiting": case "needs you": return "waiting"
    case "error": return "error"
    case "unreachable": return "unreachable"
    case "idle": case "done": case "cancelled": return "idle"
  }
}

/** Orders sibling agents working -> waiting -> rest, tie-broken by creation time then original order then id. */
export function orderAgentsByActivity<T extends { readonly id: string; readonly status?: string; readonly word?: string }>(
  agents: readonly T[],
  createdAtOf?: (agent: T) => number | null | undefined,
  waitingOf?: (agent: T) => boolean,
): readonly T[] {
  const indexOf = new Map(agents.map((agent, index) => [agent.id, index]))
  const tierOf = (agent: T): 0 | 1 | 2 => {
    const base = agentActivityTier(agent.status ?? agent.word ?? "")
    return base === 0 ? 0 : base === 1 || waitingOf?.(agent) ? 1 : 2
  }
  return [...agents].sort((a, b) => {
    const tier = tierOf(a) - tierOf(b)
    if (tier !== 0) return tier
    const ca = createdAtOf?.(a), cb = createdAtOf?.(b)
    if (typeof ca === "number" && typeof cb === "number" && ca !== cb) return ca - cb
    const ia = indexOf.get(a.id) ?? 0, ib = indexOf.get(b.id) ?? 0
    return ia - ib || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0)
  })
}

/** What a child's panel shows of its settings: provider and model, and the variant, mode and permission level only when the kernel reports them. A setting the kernel does not report is never guessed. */
export interface SubAgentSettings {
  readonly provider: string
  readonly model: string
  readonly effort?: string
  readonly mode?: "build" | "plan"
  readonly permission?: "required" | "yolo"
}

export interface SubAgentRow {
  readonly id: string
  readonly name: string
  readonly roomId?: string
  readonly roomName?: string
  readonly startedBy?: string
  readonly word: SubAgentWord
  /** What the row shows at its right edge: the wait reason and its age, "stalled: …", or its completion/state word. */
  readonly status: string
  /** The kernel's report of what the child waits on, for its pane's wait line. */
  readonly liveness?: RoomLiveness
  readonly usageLimit?: RoomUsageLimit
  readonly reason?: string
  readonly settings: SubAgentSettings
  /** What the prompt footer shows of the child, from the kernel's tree. */
  readonly config: PromptAgentConfiguration
  /** Finished: shown dimmed until the parent's task ends and the kernel drops it. */
  readonly dimmed: boolean
  /** Row 1256: hidden from the parent pane's sub-agents stripe; stays openable from the side panel. */
  readonly hidden?: boolean
  readonly children: readonly SubAgentRow[]
}

export interface SubAgentStripe {
  readonly text: string
  readonly needsYou: boolean
  /** The sub-agents in a turn now, each with that turn and the Room it runs in when it is not the room agent's: what the
   * stripe's × stops, turn by turn. A child the kernel names no turn for has nothing the × could stop exactly. */
  readonly running: readonly { readonly agentId: string; readonly promptId: string; readonly roomId?: string }[]
}

const isFailureOutcome = (outcome: AgentTreeNode["outcome"]): outcome is Exclude<NonNullable<AgentTreeNode["outcome"]>, "completed" | "cancelled"> =>
  outcome !== null && outcome !== "completed" && outcome !== "cancelled"

const settledWordOf = (outcome: AgentTreeNode["outcome"], fallback: "idle" | "done"): Exclude<SubAgentWord, "needs you"> => {
  if (outcome === "cancelled") return "cancelled"
  if (isFailureOutcome(outcome)) return "error"
  if (outcome === "completed") return "done"
  return fallback
}

const usageLimitWordOf = (node: AgentTreeNode): Exclude<SubAgentWord, "needs you"> | null => {
  if (!node.usageLimit || (node.outcome !== null && node.outcome !== "usage_limit")) return null
  switch (node.usageLimit.decision.state) {
    case "armed": case "asking": return "waiting"
    case "declined": return "idle"
  }
}

const wordOf = (node: AgentTreeNode, allowRunning: boolean): Exclude<SubAgentWord, "needs you"> => {
  switch (node.state) {
    case "starting": case "running": return allowRunning ? "running" : settledWordOf(node.outcome, "idle")
    case "waiting": return "waiting"
    case "unreachable": return "unreachable"
    // An idle child with no outcome has not started (or sits between turns), never running (row 564).
    // A stopped or failed outcome shows its real state; "done" never stands for cancelled or failed (rows 816, 564).
    // A child with an active usage-limit stop waits or rests on its Limit stripe rather than counting as an error.
    case "idle": return usageLimitWordOf(node) ?? settledWordOf(node.outcome, "idle")
    case "ended": return usageLimitWordOf(node) ?? settledWordOf(node.outcome, "done")
    case "time_limit_ended": return "done"
    case "error": return usageLimitWordOf(node) ?? "error"
  }
}

const byCreation = (a: AgentTreeNode, b: AgentTreeNode) => a.created_at_ms - b.created_at_ms || (a.agent_id < b.agent_id ? -1 : a.agent_id > b.agent_id ? 1 : 0)
const byActivityThenCreation = (allowRunning: boolean) => (a: AgentTreeNode, b: AgentTreeNode) =>
  agentActivityTier(wordOf(a, allowRunning)) - agentActivityTier(wordOf(b, allowRunning)) || byCreation(a, b)

/** Public failure wording for a failed node: the kernel's public reason when supplied, else the outcome's plain headline. */
const reasonOf = (node: AgentTreeNode, base: Exclude<SubAgentWord, "needs you">): string | undefined => {
  if (node.usageLimit && base !== "error") return undefined
  const explicit = node.reason?.trim()
  if (explicit) return explicit
  if (base === "error" && isFailureOutcome(node.outcome)) {
    const { headline } = turnOutcomeExplanation({ kind: node.outcome, retryable: false, reason: "" })
    if (headline) return headline
  }
  return undefined
}

/** A node held on the person's decision with no named card still reads "needs you"; an idle or failed node never reads "running". */
const statusOf = (node: AgentTreeNode, now: number, base: Exclude<SubAgentWord, "needs you">): string => {
  if (node.usageLimit && base !== "error") {
    if (node.usageLimit.decision.state === "armed" || node.usageLimit.decision.state === "asking") return "waiting"
    return "paused"
  }
  if (base === "unreachable") return "Not reachable"
  if (base === "error") return "failed"
  if (base === "cancelled") return "cancelled"
  if (base === "idle") return "idle"
  if (base === "done") return node.state === "time_limit_ended" || node.state === "ended" ? agentStatusLine(node, now) : "done"
  const line = agentStatusLine(node, now)
  if (node.state === "starting" && line === "starting") return "running"
  return node.needs_user === true && node.state === "waiting" && line === "waiting" ? "needs you" : line
}

export function subAgentRows(tree: AgentTree, now: number = Date.now()): readonly SubAgentRow[] {
  const allowRunning = tree.totals.running > 0
  const nodes = [...tree.nodes].sort(byActivityThenCreation(allowRunning))
  const ids = new Set<string>()
  const childrenByParent = new Map<string, AgentTreeNode[]>()
  for (const node of nodes) {
    ids.add(node.agent_id)
    const siblings = childrenByParent.get(node.parent_agent_id)
    if (siblings) siblings.push(node)
    else childrenByParent.set(node.parent_agent_id, [node])
  }
  const seen = new Set<string>()
  const build = (node: AgentTreeNode): SubAgentRow => {
    seen.add(node.agent_id)
    const base = wordOf(node, allowRunning)
    const reason = reasonOf(node, base)
    const children: SubAgentRow[] = []
    for (const child of childrenByParent.get(node.agent_id) ?? []) {
      if (!seen.has(child.agent_id)) children.push(build(child))
    }
    return {
      id: node.agent_id,
      name: node.alias,
      ...(node.room_id ? { roomId: node.room_id, roomName: node.room_alias } : {}),
      ...(node.started_by ? { startedBy: node.started_by } : {}),
      word: base === "waiting" && node.needs_user === true ? "needs you" : base,
      status: statusOf(node, now, base),
      ...(node.liveness ? { liveness: node.liveness } : {}),
      ...(node.usageLimit ? { usageLimit: node.usageLimit } : {}),
      settings: { provider: node.provider, model: node.model, ...(node.effort ? { effort: node.effort } : {}), ...(node.execution_mode ? { mode: node.execution_mode } : {}), ...(node.permission_level ? { permission: node.permission_level } : {}) },
      config: { provider: node.provider, model: node.model, effort: node.effort ?? "", mode: node.execution_mode ?? "build", permission: node.permission_level ?? "required", accountProfile: node.account_profile ?? "default", worktree: node.worktree_id ?? "", ...(node.workspace_id ? { workspaceId: node.workspace_id } : {}), ...(node.worker_kernel_id ? { workerKernelId: node.worker_kernel_id } : {}) },
      ...(reason ? { reason } : {}),
      dimmed: base === "done" || base === "cancelled" || node.hidden === true,
      ...(node.hidden ? { hidden: true } : {}),
      children,
    }
  }
  const top: SubAgentRow[] = []
  for (const node of nodes) {
    if (node.parent_agent_id === tree.root || !ids.has(node.parent_agent_id)) top.push(build(node))
  }
  // A bad report with a loop of parents still lists every agent.
  for (const node of nodes) {
    if (!seen.has(node.agent_id)) top.push(build(node))
  }
  return top
}

/** "6 sub-agents running"; with waits, "1 sub-agent needs you · 2 running · 1 waiting · 1 done".
 *  Row 1256: hidden sub-agents leave the parent pane's stripe (returns `null` when all are hidden)
 *  while staying openable from the side panel. */
export function subAgentStripe(tree: AgentTree | null): SubAgentStripe | null {
  if (!tree || tree.nodes.length === 0) return null
  const visible = tree.nodes.filter(node => node.hidden !== true)
  if (visible.length === 0) return null
  const allowRunning = tree.totals.running > 0
  let runningCount = 0, waitingCount = 0, idleCount = 0, doneCount = 0, cancelledCount = 0, errorCount = 0, unreachableCount = 0
  let explicitNeedsUser = 0
  const running: { readonly agentId: string; readonly promptId: string; readonly roomId?: string }[] = []
  for (const node of visible) {
    const word = wordOf(node, allowRunning)
    switch (word) {
      case "running":
        runningCount++
        if (allowRunning && node.active_prompt_id) {
          running.push({ agentId: node.agent_id, promptId: node.active_prompt_id, ...(node.room_id ? { roomId: node.room_id } : {}) })
        }
        break
      case "waiting":
        waitingCount++
        if (node.needs_user === true) explicitNeedsUser++
        break
      case "idle": idleCount++; break
      case "done": doneCount++; break
      case "cancelled": cancelledCount++; break
      case "error": errorCount++; break
      case "unreachable": unreachableCount++; break
    }
  }
  const needsYou = Math.min(tree.totals.needs_user, explicitNeedsUser || waitingCount)
  const parts: readonly (readonly [number, string])[] = [
    [needsYou, "needs you"],
    [Math.min(tree.totals.running, runningCount), "running"],
    [waitingCount - needsYou, "waiting"],
    [idleCount, "idle"],
    [doneCount, "done"],
    [cancelledCount, "cancelled"],
    [errorCount, "with errors"],
    [unreachableCount, "not reachable"],
  ]
  const shown = parts.filter(([n]) => n > 0)
  const text = shown.map(([n, word], index) => index === 0 ? `${n} ${n === 1 ? "sub-agent" : "sub-agents"} ${word === "needs you" && n > 1 ? "need you" : word}` : `${n} ${word}`).join(" · ")

  return { text, needsYou: needsYou > 0, running }
}

const flatten = (rows: readonly SubAgentRow[]): readonly SubAgentRow[] => rows.flatMap(row => [row, ...flatten(row.children)])

/** The panes of every tree, oldest first within a tree, children after their parent. */
export const subAgentPanelRows = (trees: readonly AgentTree[], now: number = Date.now()): readonly SubAgentRow[] => trees.flatMap(tree => flatten(subAgentRows(tree, now)))
