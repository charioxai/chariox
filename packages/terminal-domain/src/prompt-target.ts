// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Where a prompt typed in the Prompt bar goes. Focus is client-private and is
// sent only with the prompt: every prompt names its target agent, and the
// kernel's shared focused agent is never consulted, so a collaborator can
// never move the agent you are talking to.
import type { KernelId } from "./platform/kernel-link.js"

export interface RoomRef {
  readonly kernelId: KernelId
  readonly sessionId: string
}

export interface AgentRef extends RoomRef {
  readonly agentId: string
}

export interface WorkflowNodeRef extends RoomRef {
  readonly workflowId?: string
  readonly nodeId: string
}

/** A target the person chose on purpose, for instance in the target chip. */
export type ExplicitPromptTarget =
  | { readonly kind: "agent"; readonly agent: AgentRef }
  | { readonly kind: "workflowNode"; readonly node: WorkflowNodeRef }
  | { readonly kind: "newRoom"; readonly kernelId: KernelId | null }

/** What the focused window shows, as this client sees it. */
export type PromptWindow =
  | { readonly kind: "room"; readonly room: RoomRef; readonly activeAgentId: string | null }
  | { readonly kind: "workflow"; readonly room: RoomRef; readonly selectedNodeId: string | null; readonly workflowId?: string }
  /** A program window (Settings, Notification center, Vault, ...): sending starts a new Room. */
  | { readonly kind: "program"; readonly name: string }

export interface PromptContext {
  readonly explicit: ExplicitPromptTarget | null
  /** The carried agent: an agent pane that follows the Prompt bar across windows. */
  readonly carried: AgentRef | null
  /** The focused window; null on an empty Desk. */
  readonly window: PromptWindow | null
  /** The agent this browser last focused: the Desktop keeps it, like the focus of any desktop. */
  readonly remembered?: AgentRef | null
}

/** The agents of a Room as the kernel last reported them; "hidden" when it has agents and every one is hidden ("one hidden" when that is a single agent), "loading" while its kernel is still sending them, "gone" when the kernel listed its Rooms and this one is no longer among them (deleted or archived), undefined when not loaded or unreachable. */
export type RoomAgents = (room: RoomRef) => readonly string[] | "hidden" | "one hidden" | "loading" | "gone" | undefined

export type PromptTarget =
  | { readonly kind: "agent"; readonly agent: AgentRef; readonly source: "explicit" | "carried" | "window" | "remembered" }
  /** No agent chosen in this Room yet: the first agent in the Room's own order. */
  | { readonly kind: "roomDefault"; readonly agent: AgentRef }
  | { readonly kind: "workflowNode"; readonly node: WorkflowNodeRef }
  /** No Room to talk to: the prompt opens the New Room flow with the draft. */
  | { readonly kind: "newRoom"; readonly kernelId: KernelId | null }
  /** Nowhere to send; the reason is the Prompt bar's placeholder. */
  | { readonly kind: "none"; readonly reason: string }

const roomLoading = { kind: "none", reason: "This Room is loading." } as const
// The phone shows only the first words of a reason.
const roomHidden = { kind: "none", reason: "Agents hidden. Unhide one to write to it." } as const
const roomOneHidden = { kind: "none", reason: "Agent hidden. Unhide it to write to it." } as const
const roomGone = { kind: "none", reason: "This Room no longer exists." } as const
const roomNotLoaded = { kind: "none", reason: "This Room is not loaded. Its machine may be offline." } as const

function rememberedTarget(agent: AgentRef, roomAgents: RoomAgents): PromptTarget {
  const listed = roomAgents(agent)
  if (listed === "loading") return roomLoading
  if (listed === "gone" || listed === "hidden" || listed === "one hidden") return { kind: "newRoom", kernelId: null }
  if (!listed) return roomNotLoaded
  return listed.includes(agent.agentId) ? { kind: "agent", agent, source: "remembered" } : { kind: "newRoom", kernelId: null }
}

export function resolvePromptTarget(context: PromptContext, roomAgents: RoomAgents): PromptTarget {
  const { explicit, carried, window, remembered } = context
  if (explicit) {
    return explicit.kind === "agent" ? { kind: "agent", agent: explicit.agent, source: "explicit" } : explicit
  }
  const carriedAgents = carried ? roomAgents(carried) : undefined
  if (carried && Array.isArray(carriedAgents) && carriedAgents.includes(carried.agentId)) return { kind: "agent", agent: carried, source: "carried" }
  // The Desktop keeps the agent last focused here; New Room is the composer only when there is none (or it is gone).
  if (!window) return remembered ? rememberedTarget(remembered, roomAgents) : { kind: "newRoom", kernelId: null }
  switch (window.kind) {
    case "program":
      return { kind: "newRoom", kernelId: null }
    case "workflow":
      return window.selectedNodeId === null
        ? { kind: "none", reason: "Select a node of the Workflow to steer it." }
        : { kind: "workflowNode", node: { ...window.room, nodeId: window.selectedNodeId, ...(window.workflowId ? { workflowId: window.workflowId } : {}) } }
    case "room": {
      const agents = roomAgents(window.room)
      if (agents === "loading") return roomLoading
      if (agents === "gone") return roomGone
      if (!agents) return roomNotLoaded
      // The pane can know a new agent before the Navigator catalog. A stale selection must never send a draft to somebody else.
      if (window.activeAgentId !== null) {
        return { kind: "agent", agent: { ...window.room, agentId: window.activeAgentId }, source: "window" }
      }
      if (agents === "hidden") return roomHidden
      if (agents === "one hidden") return roomOneHidden
      const first = agents[0]
      return first === undefined
        ? { kind: "none", reason: "This Room has no agent yet. Add one to start." }
        : { kind: "roomDefault", agent: { ...window.room, agentId: first } }
    }
  }
}

/** The kernel a prompt to this target reaches; null where it reaches none. */
export function promptTargetKernel(target: PromptTarget): KernelId | null {
  switch (target.kind) {
    case "agent": case "roomDefault": return target.agent.kernelId
    case "workflowNode": return target.node.kernelId
    case "newRoom": return target.kernelId
    case "none": return null
  }
}
