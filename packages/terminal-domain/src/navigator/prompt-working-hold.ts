// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared working-state hold for prompts that are sending or newly accepted by a kernel:
// keeps both Room agents (`visibleAgents`) and Assistants (`visibleAssistants`) showing as
// working until a newer list or Room state from that machine settles them, the prompt is
// refused, Stop ends it, or the machine goes offline. No fixed timers are used.
import type { AssistantView } from "../assistants/assistants.js"
import type { PublicSnapshot } from "../inventory/public-snapshot.js"
import type { RowsChange } from "../inventory/rows-delta.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { AssistantsResult } from "../requests/assistants.js"

export const agentWorkingKey = (kernelId: KernelId, sessionId: string, agentId: string): string =>
  JSON.stringify([kernelId, sessionId, agentId])

export interface AcceptedWorkingHold {
  readonly key: string
  readonly kernelId: KernelId
  readonly sessionId: string
  readonly agentId: string
  /** Monotonic navigator change order when `SubmitPrompt` returned Started/Queued; full snapshot reads started earlier predate it. */
  readonly acceptedOrder: number
  /** Room-state read order when `SubmitPrompt` returned, so a newer open-Room state showing the turn ended releases the hold. */
  readonly acceptedRoomReadOrder: number | null
  /** Snapshot revision and timestamp held when the prompt was accepted, used to ignore older or replayed lists. */
  readonly baselineInventoryVersion: string | null
  readonly baselineActivityRevision: string | null
  readonly baselineGeneratedAtMs: number | null
}

export type ReportedAgentActivity = "working" | "waiting" | "error" | "idle" | "missing"

function reportedSessionAgentActivity(
  sessions: PublicSnapshot["sessions"],
  sessionId: string,
  agentId: string,
): ReportedAgentActivity | null {
  for (let i = 0; i < sessions.length; i += 1) {
    const session = sessions[i]!
    if (session.id !== sessionId) continue
    const agent = session.agents?.find(entry => entry.id === agentId)
    if (!agent) return "missing"
    const activity = agent.activity
    const working = activity?.working === true || (activity?.active_prompt_count ?? 0) > 0
    if (working) return "working"
    if (activity?.error === true) return "error"
    if (activity?.waiting === true || activity?.waiting_on != null) return "waiting"
    return "idle"
  }
  return null
}

function reportedAssistantActivity(
  assistants: readonly AssistantView[] | undefined,
  sessionId: string,
  agentId: string,
): ReportedAgentActivity | null {
  const assistant = assistants?.find(
    view => view.thread.session_id === sessionId && view.thread.agent_id === agentId,
  )
  if (!assistant) return null
  if (assistant.activity === "working") return "working"
  if (assistant.activity === "waiting") return "waiting"
  return "idle"
}

/** Reads an agent's or Assistant's reported activity from a Room-list snapshot. */
export function reportedSnapshotActivity(
  snapshot: PublicSnapshot,
  sessionId: string,
  agentId: string,
): ReportedAgentActivity {
  return (
    reportedSessionAgentActivity(snapshot.sessions, sessionId, agentId)
    ?? reportedAssistantActivity(snapshot.assistants, sessionId, agentId)
    ?? "missing"
  )
}

const isActiveOrTerminalSignal = (reported: ReportedAgentActivity): boolean =>
  reported === "working" || reported === "waiting" || reported === "error"

/**
 * Whether a full `GetRoomListSnapshot` settles an accepted-prompt hold.
 * - Active/waiting/error always settles immediately so the machine's own state takes over seamlessly.
 * - Idle/missing settles only when the snapshot is causally newer than acceptance (started after acceptance,
 *   not older by `generated_at_ms`), never on an in-flight read that began before acceptance.
 */
export function shouldReleaseOnSnapshot(
  hold: AcceptedWorkingHold,
  snapshot: PublicSnapshot,
  readSentAt: number | null,
): boolean {
  const reported = reportedSnapshotActivity(snapshot, hold.sessionId, hold.agentId)
  if (isActiveOrTerminalSignal(reported)) return true
  if (readSentAt !== null && readSentAt < hold.acceptedOrder) return false
  if (
    typeof snapshot.generated_at_ms === "number"
    && hold.baselineGeneratedAtMs !== null
    && snapshot.generated_at_ms < hold.baselineGeneratedAtMs
  ) {
    return false
  }
  if (readSentAt !== null) return true
  if (
    typeof snapshot.generated_at_ms === "number"
    && hold.baselineGeneratedAtMs !== null
    && snapshot.generated_at_ms > hold.baselineGeneratedAtMs
  ) {
    return true
  }
  const sameInventory = hold.baselineInventoryVersion !== null
    && snapshot.inventory_version === hold.baselineInventoryVersion
  const sameActivity = hold.baselineActivityRevision === null
    || snapshot.activity_revision === hold.baselineActivityRevision
  return !(sameInventory && sameActivity)
}

/**
 * Whether a `room_list_rows_changed` delta settles an accepted-prompt hold.
 * - Unrelated deltas that do not mention this agent's Room or Assistant never clear the hold.
 * - Deltas reporting working/waiting/error settle immediately.
 * - Deltas reporting idle or removal settle only when newer than the pre-accept baseline by timestamp or revision.
 */
export function shouldReleaseOnRowDelta(
  hold: AcceptedWorkingHold,
  change: RowsChange,
  previousSnapshot: PublicSnapshot | null,
): boolean {
  let reported: ReportedAgentActivity | null =
    reportedSessionAgentActivity(change.sessions, hold.sessionId, hold.agentId)
    ?? reportedAssistantActivity(change.assistants, hold.sessionId, hold.agentId)
  if (reported === null) {
    if (change.removedSessionIds.includes(hold.sessionId)) {
      reported = "missing"
    } else if (change.removedAssistantIds.length > 0 && previousSnapshot?.assistants) {
      const removedMatch = previousSnapshot.assistants.some(
        view =>
          change.removedAssistantIds.includes(view.assistant_id)
          && view.thread.session_id === hold.sessionId
          && view.thread.agent_id === hold.agentId,
      )
      if (removedMatch) reported = "missing"
    }
  }
  if (reported === null) return false
  if (isActiveOrTerminalSignal(reported)) return true
  if (typeof change.versions.generated_at_ms === "number" && hold.baselineGeneratedAtMs !== null) {
    if (change.versions.generated_at_ms < hold.baselineGeneratedAtMs) return false
    if (change.versions.generated_at_ms > hold.baselineGeneratedAtMs) return true
  }
  const sameInventory = hold.baselineInventoryVersion !== null
    && change.versions.inventory_version === hold.baselineInventoryVersion
  const sameActivity = hold.baselineActivityRevision === null
    || change.versions.activity_revision === hold.baselineActivityRevision
  return !(sameInventory && sameActivity)
}

/** Whether an open Room session read strictly newer than prompt acceptance proves the turn already ended. */
export function shouldReleaseOnOpenRoomState(
  hold: AcceptedWorkingHold,
  roomStateReadOrder: number,
  agentStatus: string | undefined,
): boolean {
  if (hold.acceptedRoomReadOrder === null || roomStateReadOrder <= hold.acceptedRoomReadOrder) return false
  return agentStatus !== "working"
}

/** Whether a direct `Assistants` RPC result settles an accepted-prompt hold (caught up to working/waiting or deleted). */
export function shouldReleaseOnAssistantResult(
  hold: AcceptedWorkingHold,
  result: AssistantsResult,
  previousAssistants: readonly AssistantView[] | undefined,
): boolean {
  if (result.kind === "deleted") {
    return previousAssistants?.some(
      view =>
        view.assistant_id === result.assistant_id
        && view.thread.session_id === hold.sessionId
        && view.thread.agent_id === hold.agentId,
    ) ?? false
  }
  const views = result.kind === "listed" ? result.assistants : result.assistant ? [result.assistant] : undefined
  const reported = reportedAssistantActivity(views, hold.sessionId, hold.agentId)
  return reported !== null && isActiveOrTerminalSignal(reported)
}

/**
 * Shared projection rule for both `visibleAgents` and `visibleAssistants`:
 * 1. An offline machine never shows an agent or Assistant as working (`markOffline`).
 * 2. On a reachable machine, any agent or Assistant held by an in-flight or newly accepted prompt shows as working (`markWorking`).
 */
export function applyVisibleWorkingAndOffline<T>(
  list: readonly T[],
  kernelOffline: boolean,
  heldKeys: ReadonlySet<string>,
  keyOf: (item: T) => string,
  isWorking: (item: T) => boolean,
  markWorking: (item: T) => T,
  markOffline: (item: T) => T,
): readonly T[] {
  if (kernelOffline) {
    let changed = false
    const next = list.map(item => {
      const updated = markOffline(item)
      if (updated !== item) changed = true
      return updated
    })
    return changed ? next : list
  }
  if (heldKeys.size === 0) return list
  if (!list.some(item => !isWorking(item) && heldKeys.has(keyOf(item)))) return list
  return list.map(item => (isWorking(item) || !heldKeys.has(keyOf(item)) ? item : markWorking(item)))
}
