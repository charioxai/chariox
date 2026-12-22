// What the sub-agents stripe, list card and sub-view show, selected from the kernel's `AgentTree`: plain counts,
// one state word per agent, the hierarchy in creation order. Status only; a decision is never read here.
import { cancelActivePromptRequest } from "./ipc-terminal-runtime-requests.js"
import type { AgentTree, AgentTreeNode } from "./kernel-types-runtime.js"
import { agentStatusLine } from "./wait-reason.js"

export type SubAgentWord = "running" | "waiting" | "needs you" | "idle" | "done"

export interface SubAgentRow {
  readonly id: string
  readonly name: string
  readonly roomId?: string
  readonly roomName?: string
  readonly startedBy?: string
  readonly word: SubAgentWord
  /** What the row shows at its right edge: the wait reason and its age, "stalled: …", or the state in a word ("idle"). */
  readonly status: string
  /** Finished: shown dimmed until the parent's task ends and the kernel drops it. */
  readonly dimmed: boolean
  readonly depth: number
  readonly children: readonly SubAgentRow[]
}

/** One sub-view panel: the card row without its children. */
export type SubAgentPanel = Omit<SubAgentRow, "children">

export interface SubAgentStripe {
  readonly text: string
  readonly needsYou: boolean
  /** The sub-agents in a turn now, each with that turn and the Room it runs in when it is not the room agent's: what the
   * stripe's × stops, turn by turn. A child the kernel names no turn for has nothing the × could stop exactly. */
  readonly running: readonly { readonly agentId: string; readonly promptId: string; readonly roomId?: string }[]
}

const wordOf = (node: AgentTreeNode): Exclude<SubAgentWord, "needs you"> => {
  switch (node.state) {
    case "starting": case "running": return "running"
    case "waiting": case "unreachable": return "waiting"
    // Idle is between turns or not yet started: it takes the next message, so it is not finished.
    case "idle": return "idle"
    case "ended": case "error": case "time_limit_ended": return "done"
  }
}

/** A node held on the user's decision with no named card still reads "needs you". */
const statusOf = (node: AgentTreeNode, now: number): string => {
  const line = agentStatusLine(node, now)
  return node.needs_user === true && node.state === "waiting" && line === "waiting" ? "needs you" : line
}

const byCreation = (a: AgentTreeNode, b: AgentTreeNode) => {
  const af = Number.isFinite(a.created_at_ms)
  const bf = Number.isFinite(b.created_at_ms)
  const delta = af && bf ? a.created_at_ms - b.created_at_ms : af ? -1 : bf ? 1 : 0
  return delta || (a.agent_id < b.agent_id ? -1 : a.agent_id > b.agent_id ? 1 : 0)
}

/** The hierarchy under the room agent, in creation order at every level. */
export function subAgentRows(tree: AgentTree, now: number = Date.now()): readonly SubAgentRow[] {
  const nodes = [...tree.nodes].sort(byCreation)
  const ids = new Set(nodes.map(node => node.agent_id))
  const seen = new Set<string>()
  const build = (node: AgentTreeNode, depth: number): SubAgentRow => {
    seen.add(node.agent_id)
    const base = wordOf(node)
    return {
      id: node.agent_id,
      name: node.alias ?? node.agent_id,
      ...(node.room_id ? { roomId: node.room_id, roomName: node.room_alias } : {}),
      ...(node.started_by ? { startedBy: node.started_by } : {}),
      word: base === "waiting" && node.needs_user === true ? "needs you" : base,
      status: statusOf(node, now),
      dimmed: base === "done",
      depth,
      children: nodes.filter(child => child.parent_agent_id === node.agent_id && !seen.has(child.agent_id)).map(child => build(child, depth + 1)),
    }
  }
  const top = nodes.filter(node => node.parent_agent_id === tree.root || !ids.has(node.parent_agent_id ?? "")).map(node => build(node, 0))
  // A report with a loop of parents still lists every agent.
  const lost = nodes.flatMap(node => seen.has(node.agent_id) ? [] : [build(node, 0)])
  return [...top, ...lost]
}

/** The card's lines: depth first, without the descendants of a collapsed row. */
export function visibleSubAgentRows(rows: readonly SubAgentRow[], collapsed: ReadonlySet<string>): SubAgentRow[] {
  return rows.flatMap(row => [row, ...(collapsed.has(row.id) ? [] : visibleSubAgentRows(row.children, collapsed))])
}

/** The sub-view's panels: every sub-agent once, in card order. A held decision reads "waiting" there. */
export function subAgentPanels(tree: AgentTree, now: number = Date.now()): SubAgentPanel[] {
  const all = (rows: readonly SubAgentRow[]): SubAgentRow[] => rows.flatMap(row => [row, ...all(row.children)])
  return all(subAgentRows(tree, now)).map(({ children: _children, word, status, ...row }) => ({ ...row, word: word === "needs you" ? "waiting" : word, status: status === "needs you" ? "waiting" : status }))
}

/** "6 sub-agents running"; with waits, "1 sub-agent needs you · 2 running · 1 waiting · 1 idle · 1 done". */
export function subAgentStripe(tree: AgentTree | null): SubAgentStripe | null {
  if (!tree || tree.nodes.length === 0) return null
  const words = tree.nodes.map(wordOf)
  const waiting = words.filter(word => word === "waiting").length
  // The projection's total says who needs the user, never negative or more than what waits.
  const reportedNeedsUser = Number.isFinite(tree.totals.needs_user) ? Math.max(0, Math.trunc(tree.totals.needs_user)) : 0
  const needsYou = Math.min(reportedNeedsUser, waiting)
  const parts: readonly (readonly [number, string])[] = [
    [needsYou, "needs you"],
    [words.filter(word => word === "running").length, "running"],
    [waiting - needsYou, "waiting"],
    [words.filter(word => word === "idle").length, "idle"],
    [words.filter(word => word === "done").length, "done"],
  ]
  const text = parts.filter(([n]) => n > 0)
    .map(([n, word], index) => index === 0 ? `${n} ${n === 1 ? "sub-agent" : "sub-agents"} ${word === "needs you" && n > 1 ? "need you" : word}` : `${n} ${word}`)
    .join(" · ")
  const running = tree.nodes.flatMap(node => wordOf(node) === "running" && node.active_prompt_id
    ? [{ agentId: node.agent_id, promptId: node.active_prompt_id, ...node.room_id ? { roomId: node.room_id } : {} }] : [])
  return { text, needsYou: needsYou > 0, running }
}

/** The stripe's ×: one Stop per counted turn, the same `CancelActivePrompt` a Stop of that agent sends, fenced on that turn
 * (`expected_prompt_id`): a turn that ended before the click never cancels its successor or the sub-agent's parked work.
 * Each Stop goes through an attachment of the Room the sub-agent runs in; `attachmentFor` gives the caller's attachment of
 * a Room, and a sub-agent in a Room the caller is not attached to is returned in `unreachable`, never sent another Room's. */
export function cancelRunningSubAgentsRequests(stripe: SubAgentStripe, sessionId: string, attachmentFor: (roomId: string) => string | null) {
  const requests: ReturnType<typeof cancelActivePromptRequest>[] = []
  const unreachable: string[] = []
  for (const node of stripe.running) {
    const room = node.roomId ?? sessionId
    const attachment = attachmentFor(room)
    if (attachment) requests.push(cancelActivePromptRequest(room, attachment, node.agentId, node.promptId))
    else unreachable.push(node.agentId)
  }
  return { requests, unreachable }
}
