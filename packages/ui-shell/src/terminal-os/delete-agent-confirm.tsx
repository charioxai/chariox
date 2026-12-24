// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Confirmation before deleting an agent whose own work or subtree has running agents.
// Idle agents with no running descendants keep the direct delete-with-Undo flow.
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useLayoutEffect, useMemo, useRef, useSyncExternalStore } from "react"
import {
  agentsOfRoom,
  waitReasonText,
  type AgentRef,
  type AgentStatus,
  type AgentSummary,
  type Navigator,
  type PendingUserPrompt,
  type RoomAgent,
  type RoomBanner,
  type RoomDecision,
  type RoomLiveness,
  type RoomTranscript,
  type RoomWaitEvent,
  type SessionHistoryOutlineTurn,
} from "@chariox/terminal-domain"
import { ensureDeleteAgentConfirmStyles } from "./delete-agent-confirm-styles.js"

ensureDeleteAgentConfirmStyles(typeof document !== "undefined" ? document : null)
import { useKernelUnreachable } from "./kernel-unreachable.js"
import { Overlay } from "./overlay.js"
import { useCompact } from "./use-compact.js"
import { subAgentRows, type SubAgentRow } from "./sub-agent-list.js"
import type { AgentTree } from "./sub-agent-tree.js"
import { useOpenRoomSnapshot } from "./open-room-snapshot.js"
import { useFilteredStore } from "./use-store.js"

export interface RunningAgentEntry {
  readonly id: string
  readonly name: string
  /** Concise description of the agent's active work, when known. */
  readonly work: string | null
  /** 0 for the target agent; 1+ for descendants in its subtree. */
  readonly depth: number
}

export interface DeleteAgentTargetInfo {
  readonly id?: string
  readonly name: string
  readonly status?: AgentStatus
  readonly working?: boolean
  readonly banners?: readonly RoomBanner[]
  readonly liveness?: RoomLiveness
  readonly waitEvents?: readonly RoomWaitEvent[]
  readonly interactions?: readonly RoomDecision[]
}

const summaryLimit = 120

const clean = (value: string): string => {
  const one = value.replace(/\s+/g, " ").trim()
  return one.length > summaryLimit ? `${one.slice(0, summaryLimit - 1)}…` : one
}

const openTurnOf = (transcript: RoomTranscript | undefined): SessionHistoryOutlineTurn | undefined =>
  [...(transcript?.turns ?? [])].reverse().find(turn => turn.lifecycle === "open")

const openTurnPrompt = (transcript: RoomTranscript | undefined): string | null => {
  const open = openTurnOf(transcript)
  if (!open) return null
  const raw = open.user_prompt as { readonly entry?: { readonly text?: unknown } } | null | undefined
  return typeof raw?.entry?.text === "string" && raw.entry.text.trim() ? clean(raw.entry.text) : null
}

const activeGoalOf = (banners: readonly RoomBanner[] | undefined): RoomBanner | undefined =>
  banners?.find(banner =>
    banner.id.startsWith("goal:") &&
    banner.outcome !== "Stopped" &&
    !/\b(?:PAUSED|DONE|COMPLETED|CANCELLED|FAILED|ENDED)\b/i.test(banner.label),
  )

/** Running agents (the target itself and any running descendants) that deleting `target` will stop. */
export function runningAgentsForDelete(options: {
  readonly target: AgentRef
  readonly agent: DeleteAgentTargetInfo
  readonly listed?: AgentSummary
  readonly transcripts?: Readonly<Record<string, RoomTranscript>>
  readonly tree?: AgentTree
  readonly pendingPrompts?: readonly PendingUserPrompt[]
  readonly unreachable?: boolean
  readonly now?: number
}): readonly RunningAgentEntry[] {
  const { target, agent, listed, transcripts, tree, pendingPrompts = [], unreachable = false, now = Date.now() } = options
  if (unreachable) return []
  const entries: RunningAgentEntry[] = []
  const status = agent.status ?? listed?.status ?? "idle"
  if (status !== "unreachable") {
    const working = status === "working" || agent.working === true || listed?.working === true
    const waiting = status === "waiting"
    const goal = activeGoalOf(agent.banners)
    const wake = agent.banners?.find(banner => banner.id.startsWith("wake:"))
    const process = agent.banners?.find(banner => banner.processId !== undefined)
    const openTurn = openTurnOf(transcripts?.[target.agentId])
    const pending = pendingPrompts.find(row =>
      row.agent.kernelId === target.kernelId &&
      row.agent.sessionId === target.sessionId &&
      row.agent.agentId === target.agentId,
    )
    if (working || waiting || goal || openTurn || pending || wake || process) {
      const prompt = openTurnPrompt(transcripts?.[target.agentId]) ?? (pending?.text ? clean(pending.text) : null)
      const wait = waitReasonText(agent.liveness, now) ?? null
      const work = goal
        ? `/goal: ${clean(goal.text)}`
        : prompt && wait
          ? `${prompt} · ${wait}`
          : prompt
          ?? wait
          ?? (wake?.text ? clean(wake.text) : null)
          ?? (process?.text ? clean(process.text) : null)
          ?? (agent.waitEvents?.[0]?.label ? `waiting on ${clean(agent.waitEvents[0].label)}` : null)
          ?? (agent.interactions?.[0] ? clean(agent.interactions[0].title || agent.interactions[0].message) : null)
          ?? (waiting ? "waiting" : "running")
      entries.push({ id: target.agentId, name: agent.name, work, depth: 0 })
    }
  }
  const visit = (rows: readonly SubAgentRow[], depth: number) => {
    for (const row of rows) {
      const active = row.word === "running" || row.word === "waiting" || row.word === "needs you"
      if (active) {
        const prompt = openTurnPrompt(transcripts?.[row.id])
        const wait = waitReasonText(row.liveness, now) ?? null
        const reason = row.reason ? clean(row.reason) : null
        const work = prompt && wait
          ? `${prompt} · ${wait}`
          : prompt
          ?? wait
          ?? reason
          ?? row.status
        const name = row.roomId ? `${row.name} (${row.roomName ?? row.roomId})` : row.name
        entries.push({ id: row.id, name, work: work || null, depth })
      }
      if (row.children.length > 0) visit(row.children, active ? depth + 1 : depth)
    }
  }
  if (tree) visit(subAgentRows(tree, now), 1)
  return entries
}

export function useRunningAgentsForDelete(
  navigator: Navigator,
  target: AgentRef,
  agent: DeleteAgentTargetInfo,
  transcripts?: Readonly<Record<string, RoomTranscript>>,
): readonly RunningAgentEntry[] {
  const unreachable = useKernelUnreachable(navigator, target.kernelId)
  const roomAgents = useSyncExternalStore(
    navigator.agents.subscribe,
    () => agentsOfRoom(navigator.agents.get(), target.kernelId, target.sessionId),
  )
  const pendingPrompts = useFilteredStore(
    navigator.prompts.pending,
    `${target.kernelId}\0${target.sessionId}`,
    row => row.agent.kernelId === target.kernelId && row.agent.sessionId === target.sessionId,
  )
  const openRoom = useOpenRoomSnapshot(target.kernelId, target.sessionId)
  const resolvedAgent = useMemo<DeleteAgentTargetInfo>(() => {
    const roomAgent = openRoom?.agents.find(candidate => candidate.id === target.agentId)
    if (!roomAgent) return agent
    return {
      ...roomAgent,
      ...agent,
      status: agent.banners !== undefined ? agent.status : (roomAgent.status ?? agent.status),
      working: agent.working === true || roomAgent.status === "working",
      banners: agent.banners ?? roomAgent.banners,
      liveness: agent.liveness ?? roomAgent.liveness,
      waitEvents: agent.waitEvents ?? roomAgent.waitEvents,
      interactions: agent.interactions ?? roomAgent.interactions,
    }
  }, [openRoom, target.agentId, agent])
  const resolvedTranscripts = transcripts ?? openRoom?.transcripts
  const listed = useMemo(
    () => roomAgents.find(candidate => candidate.id === target.agentId),
    [roomAgents, target.agentId],
  )
  const tree = useMemo(() => openRoom?.trees.find(candidate => candidate.root === target.agentId), [openRoom, target.agentId])
  return useMemo(
    () => runningAgentsForDelete({ target, agent: resolvedAgent, listed, transcripts: resolvedTranscripts, tree, pendingPrompts, unreachable }),
    [target, resolvedAgent, listed, resolvedTranscripts, tree, pendingPrompts, unreachable],
  )
}

const ConfirmAgentDelete = memo(function ConfirmAgentDelete({ navigator, target, agent, transcripts, host, onCancel, onConfirm }: {
  readonly navigator: Navigator
  readonly target: AgentRef
  readonly agent: DeleteAgentTargetInfo
  readonly transcripts?: Readonly<Record<string, RoomTranscript>>
  readonly host?: HTMLElement
  readonly onCancel: () => void
  readonly onConfirm: () => void
}) {
  const running = useRunningAgentsForDelete(navigator, target, agent, transcripts)
  return <DeleteAgentConfirm agentName={agent.name} targetId={target.agentId} running={running} host={host} onCancel={onCancel} onConfirm={onConfirm} />
})

export const ConfirmAgentSummaryDelete = memo(function ConfirmAgentSummaryDelete({ navigator, agent, host, onClose }: {
  readonly navigator: Navigator
  readonly agent: AgentSummary
  readonly host?: HTMLElement
  readonly onClose: () => void
}) {
  const target = useMemo(() => ({ kernelId: agent.kernelId, sessionId: agent.roomId, agentId: agent.id }), [agent.kernelId, agent.roomId, agent.id])
  return <ConfirmAgentDelete navigator={navigator} target={target} agent={agent} host={host} onCancel={onClose} onConfirm={() => { navigator.prompts.deleteAgentWithUndo(target); onClose() }} />
})

export const DeleteAgentConfirm = memo(function DeleteAgentConfirm({ agentName, targetId, running, host, onCancel, onConfirm }: {
  readonly agentName: string
  readonly targetId: string
  readonly running: readonly RunningAgentEntry[]
  readonly host?: HTMLElement
  readonly onCancel: () => void
  readonly onConfirm: () => void
}) {
  const compact = useCompact()
  const bodyRef = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    ensureDeleteAgentConfirmStyles(bodyRef.current?.ownerDocument ?? host?.ownerDocument ?? (typeof document !== "undefined" ? document : null))
  }, [host])
  const summary = running.length === 0
    ? `Delete ${agentName}?`
    : running.length === 1 && running[0]!.id === targetId
      ? `Deleting ${agentName} will stop its running work.`
      : `Deleting ${agentName} will stop ${running.length} running ${running.length === 1 ? "agent" : "agents"}.`
  return (
    <Overlay label={`Delete ${agentName}`} className="app-popup delete-agent-popup" layer="app-popup-layer delete-agent-popup-layer" host={host} deferFocus={compact ? "after-transition" : false} onClose={onCancel}>
      <div ref={bodyRef} className="app-popup-body" data-delete-agent-confirm={targetId}>
        <p>{summary}</p>
        {running.length > 0 ? (
          <ul className="delete-agent-list">
            {running.map(entry => (
              <li key={entry.id} data-running-agent={entry.id} style={entry.depth > 1 ? { marginLeft: `${(entry.depth - 1) * 12}px` } : undefined}>
                <span>{entry.name}</span>
                {entry.work ? <small data-tooltip={entry.work} data-tooltip-overflow="">{entry.work}</small> : null}
              </li>
            ))}
          </ul>
        ) : null}
        <div className="dialog-actions">
          <ActionButton kind="secondary" data-autofocus data-action="cancel-delete-agent" onClick={onCancel}>Cancel</ActionButton>
          <ActionButton kind="danger" data-solid="true" data-action="confirm-delete-agent" onClick={onConfirm}>Delete</ActionButton>
        </div>
      </div>
    </Overlay>
  )
})
