// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the kernel's session list says about activity, read the way every client
// reads it: which Rooms and agents are working, queued or done and not yet seen.
// The wide wire types stay with the classic UI; these are the fields the domain
// reads, so the classic types satisfy them structurally.

export interface ItemActivitySource {
  readonly working?: boolean | null
  readonly active_prompt_count?: number | null
  readonly queued_prompt_count?: number | null
  readonly error?: boolean | null
  /** The kernel's "finished, not yet seen" mark; cleared by `AcknowledgeAgentOutputSeen`. */
  readonly unread_idle_output?: boolean | null
  /** The kernel's "has armed waits or events" mark. */
  readonly waiting?: boolean | null
  /** What the agent waits on when `waiting` is true (kernel `AgentWaitingOn`). */
  readonly waiting_on?: unknown
}

export interface SessionActivitySource {
  readonly pending_interaction_count?: number | null
  readonly working_agent_count?: number | null
  readonly active_prompt_count?: number | null
  readonly queued_prompt_count?: number | null
  readonly unread_idle_agent_count?: number | null
}

export interface ActivityItemSource {
  readonly id: string
  readonly created_at_ms?: number | null
  readonly activity?: ItemActivitySource | null
}

export interface SessionSource {
  readonly pinned_at_ms?: number | null
  readonly pinned?: boolean
  readonly id: string
  readonly hidden?: boolean | null
  readonly is_hidden?: boolean | null
  readonly status?: string | null
  readonly created_at_ms?: number | null
  readonly last_used_at_ms?: number | null
  readonly last_prompt_sent_at_ms?: number | null
  readonly last_activity_at_ms?: number | null
  readonly activity?: SessionActivitySource | null
}

export type ActivityBadgeState =
  | "none"
  | "queued"
  | "working"
  | "done"
  | "mixedQueuedDone"
  | "mixedWorkingDone"

export function activityBadgeGlyph(state: ActivityBadgeState): string {
  if (state === "working") return "W"
  if (state === "queued") return "Q"
  if (state === "done") return "D"
  return ""
}

export function activityBadgeHasWorking(state: ActivityBadgeState): boolean {
  return state === "working" || state === "mixedWorkingDone"
}

export function activityBadgeHasDone(state: ActivityBadgeState): boolean {
  return state === "done" || state === "mixedQueuedDone" || state === "mixedWorkingDone"
}

/** Rooms a person can open: not ended, not hidden, most recently active first. */
export function listableSessions<S extends SessionSource>(sessions: readonly S[] | null | undefined): S[] {
  if (!sessions || sessions.length === 0) return []
  const result: S[] = []
  for (let i = 0; i < sessions.length; i += 1) {
    const session = sessions[i]!
    if (session.status !== "Ended" && !sessionHidden(session)) result.push(session)
  }
  if (result.length <= 1) return result
  return result.sort((left, right) => Number(right.pinned === true) - Number(left.pinned === true)
    || (left.pinned && right.pinned ? (left.pinned_at_ms ?? Number.MAX_SAFE_INTEGER) - (right.pinned_at_ms ?? Number.MAX_SAFE_INTEGER) : sessionLastActiveMs(right) - sessionLastActiveMs(left))
    || sessionCreatedMs(left) - sessionCreatedMs(right) || left.id.localeCompare(right.id))
}

export function sessionHasActiveWork(session: SessionSource | null | undefined): boolean {
  const activity = session?.activity
  if (!activity) return false
  return (activity.working_agent_count ?? 0) > 0
    || (activity.active_prompt_count ?? 0) > 0
    || (activity.queued_prompt_count ?? 0) > 0
}

export function sessionActivityBadgeState(session: SessionSource | null | undefined): ActivityBadgeState {
  return badgeState(
    sessionHasActiveTurnWork(session),
    (session?.activity?.queued_prompt_count ?? 0) > 0,
    (session?.activity?.unread_idle_agent_count ?? 0) > 0,
  )
}

export function itemHasActiveWork(item: ActivityItemSource): boolean {
  return activitySummaryHasActiveWork(item.activity)
}

export function activitySummaryHasActiveWork(activity: ItemActivitySource | null | undefined): boolean {
  return activity?.working === true
    || (activity?.active_prompt_count ?? 0) > 0
    || (activity?.queued_prompt_count ?? 0) > 0
}

export function activitySummaryHasActiveTurnWork(activity: ItemActivitySource | null | undefined): boolean {
  return activity?.working === true
    || (activity?.active_prompt_count ?? 0) > 0
}

export function activitySummaryWorkLabel(activity: ItemActivitySource | null | undefined, fallback = "active work"): string {
  const active = activity?.active_prompt_count ?? 0
  const queued = activity?.queued_prompt_count ?? 0
  let label = activity?.working === true ? "working" : ""
  if (active > 0) {
    const part = `${active} active prompt${active === 1 ? "" : "s"}`
    label = label ? `${label}, ${part}` : part
  }
  if (queued > 0) {
    const part = `${queued} queued prompt${queued === 1 ? "" : "s"}`
    label = label ? `${label}, ${part}` : part
  }
  return label || fallback
}

export function itemActivityBadgeState(item: ActivityItemSource): ActivityBadgeState {
  return badgeState(
    activitySummaryHasActiveTurnWork(item.activity),
    (item.activity?.queued_prompt_count ?? 0) > 0,
    item.activity?.unread_idle_output === true,
  )
}

function badgeState(working: boolean, queued: boolean, done: boolean): ActivityBadgeState {
  if (working && done) return "mixedWorkingDone"
  if (working) return "working"
  if (queued && done) return "mixedQueuedDone"
  if (queued) return "queued"
  return done ? "done" : "none"
}

/** Oldest first, so an agent keeps its place as others are added. */
export function sortedByCreation<T extends ActivityItemSource>(items: readonly T[] | null | undefined): T[] {
  if (!items || items.length === 0) return []
  if (items.length === 1) return [items[0]!]
  return [...items].sort((left, right) => {
    const leftCreated = typeof left.created_at_ms === "number" ? left.created_at_ms : 0
    const rightCreated = typeof right.created_at_ms === "number" ? right.created_at_ms : 0
    return leftCreated - rightCreated || left.id.localeCompare(right.id)
  })
}

export function sessionHidden(session: SessionSource): boolean {
  return session.hidden === true || session.is_hidden === true
}

function sessionHasActiveTurnWork(session: SessionSource | null | undefined): boolean {
  const activity = session?.activity
  if (!activity) return false
  return (activity.working_agent_count ?? 0) > 0
    || (activity.active_prompt_count ?? 0) > 0
}

export function sessionLastActiveMs(session: SessionSource): number {
  return typeof session.last_activity_at_ms === "number" ? session.last_activity_at_ms : session.created_at_ms ?? 0
}

export function sessionCreatedMs(session: SessionSource): number {
  return typeof session.created_at_ms === "number" ? session.created_at_ms : 0
}
