// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The `agents` store: per kernel and Room, the agents the kernel lists with
// their status. "Unread" is the kernel's finished-and-not-yet-seen mark; the
// only way to clear it is to tell the kernel (`AcknowledgeAgentOutputSeen`).
import { agentStatusState, type AgentStatus } from "../agent-status.js"
import type { AgentSource, InventorySessionSource, PublicSnapshot } from "../inventory/public-snapshot.js"
import { agentLabel } from "../room/room-state.js"
import { readLiveness, type RoomWaitingOn } from "../room/wait-reason.js"
import { listableSessions, sortedByCreation } from "../inventory/session-activity.js"
import type { KernelId } from "../platform/kernel-link.js"

export interface AgentSummary {
  readonly kernelId: KernelId
  readonly roomId: string
  readonly id: string
  /** The kernel's ref used by agent-scoped requests. */
  readonly agentRef: string
  readonly name: string
  readonly provider: string | null
  readonly model: string | null
  /** "meta" for an agent that supervises others. */
  readonly role: string
  readonly status: AgentStatus
  /** The kernel's own mark that a turn is running, whatever the agent's other marks say. */
  readonly working: boolean
  readonly unread: boolean
  /** What the agent waits on when between turns, when the kernel reports it. */
  readonly waitingOn?: RoomWaitingOn | null
  /** Out of the Room's panes by the owner; its work goes on. */
  readonly hidden: boolean
  /** Where the agent works: its worktree branch inside a git repository, else its directory. */
  readonly location: { readonly kind: "branch" | "directory"; readonly label: string } | null
  /** The slice the agent runs in, when it does not run on the kernel itself. */
  readonly slice: string | null
  /** The kernel the agent runs on, when it names one. */
  readonly runsOnKernelId: string | null
  /** When the kernel created the agent; an agent with no turn yet has settled nothing since. */
  readonly createdAtMs: number | null
  /** When the person (or another agent) last prompted it. */
  readonly lastPromptAtMs: number | null
}

export type AgentsState = Readonly<Record<string, Readonly<Record<string, readonly AgentSummary[]>>>>

export const noAgents: AgentsState = {}

const emptyAgents: readonly AgentSummary[] = []

export function agentsOfRoom(state: AgentsState, kernelId: KernelId, roomId: string): readonly AgentSummary[] {
  return state[kernelId]?.[roomId] ?? emptyAgents
}

function agentLocation(session: InventorySessionSource, agent: AgentSource): AgentSummary["location"] {
  const branch = (agent.worktree_label ?? session.worktree_label)?.trim()
  if (session.repository_state === "ready" && branch) return { kind: "branch", label: branch }
  const directory = (agent.directory ?? session.directory)?.trim()
  return directory ? { kind: "directory", label: directory } : null
}

export function applySnapshot(state: AgentsState, kernelId: KernelId, snapshot: PublicSnapshot): AgentsState {
  const rooms: Record<string, readonly AgentSummary[]> = {}
  const sessions = listableSessions(snapshot.sessions)
  for (let i = 0; i < sessions.length; i += 1) {
    const session = sessions[i]!
    const ordered = sortedByCreation(session.agents)
    if (ordered.length === 0) {
      rooms[session.id] = emptyAgents
      continue
    }
    const summaries = new Array<AgentSummary>(ordered.length)
    for (let j = 0; j < ordered.length; j += 1) {
      const agent = ordered[j]!
      const activity = agent.activity
      const unread = activity?.unread_idle_output === true
      const working = activity?.working === true || (activity?.active_prompt_count ?? 0) > 0
      const parsedWaitingOn = !working ? (readLiveness({ waiting_on: activity?.waiting_on })?.waitingOn ?? null) : null
      const waitingOn = parsedWaitingOn && parsedWaitingOn.kind !== "provider" ? parsedWaitingOn : null
      summaries[j] = {
        kernelId,
        roomId: session.id,
        id: agent.id,
        agentRef: agent.agent_ref?.trim() || agent.id,
        name: agentLabel(agent),
        provider: agent.provider ?? null,
        model: agent.model ?? null,
        role: agent.role ?? "regular",
        status: agentStatusState({
          error: activity?.error === true,
          working,
          doneUnread: unread,
          waiting: activity?.waiting === true || waitingOn !== null,
        }),
        working,
        unread,
        waitingOn,
        hidden: agent.hidden === true,
        location: agentLocation(session, agent),
        slice: agent.runtime_placement?.slice_name?.trim() || null,
        runsOnKernelId: agent.runtime_placement?.kernel_id?.trim() || null,
        createdAtMs: agent.created_at_ms ?? null,
        lastPromptAtMs: agent.last_prompt_sent_at_ms ?? null,
      }
    }
    rooms[session.id] = summaries
  }
  return { ...state, [kernelId]: rooms }
}

export function forgetKernelAgents(state: AgentsState, kernelId: KernelId): AgentsState {
  if (!(kernelId in state)) return state
  const { [kernelId]: _forgotten, ...rest } = state
  return rest
}
