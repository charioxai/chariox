// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The notices the person asked agents to send, as cards in the pane of the agent that sent them. The kernel owns the one durable
// notice (OSS docs/NOTIFICATION_CENTER_PLAN.md section 5.1); the Notification center and the agent pane share the same Inbox
// state, so dismissing a notice in the pane dismisses its card everywhere atomically, and the pane shows at most the single
// newest unread notice until dismissed so old notices never pile up between the conversation and the prompt.
import { createContext, useCallback, useContext, useMemo, useState } from "react"

import { unreadNotices, type InboxEntry } from "./use-person-inbox.js"

export interface PersonNotices {
  /** The unread notices of every listed machine. */
  readonly unread: readonly InboxEntry[]
  /** Latest notice timestamp dismissed or opened for each agent pane so older unread notices remain in Notification center instead of cascading. */
  readonly dismissedUpToMs?: Readonly<Record<string, number>>
  /** Dismiss the notice everywhere (agent/assistant pane, Notification Center, and badge count). */
  readonly dismiss: (entry: InboxEntry) => void
  /** The person opened what a notice is about: it is read, and its agent's pane shows no older one in its place. */
  readonly opened: (entry: InboxEntry) => void
}

export const PersonNoticesContext = createContext<PersonNotices | null>(null)

export const agentNoticeScopeKey = (kernelId: string, roomId: string, agentId: string): string =>
  `${kernelId}\u0000${roomId}\u0000${agentId}`

/** Picks at most the single newest unread notice for an agent pane, suppressing any notice at or before `dismissedUpToMs` and the
 * one that says the turn `limitedPrompt` failed: the usage limit's line already says it. */
export function selectAgentPaneNotices(
  unread: readonly InboxEntry[],
  kernelId: string,
  roomId: string,
  agentId: string,
  dismissedUpToMs?: number,
  limitedPrompt?: string,
): readonly InboxEntry[] {
  let latest: InboxEntry | null = null
  for (const entry of unread) {
    if (entry.kernel.id !== kernelId || entry.card.roomId !== roomId || entry.card.kind !== "notice" || entry.card.notice.agentId !== agentId) continue
    if (limitedPrompt && entry.card.cardId === `turn_failed_${limitedPrompt}`) continue
    if (!latest) {
      latest = entry
      continue
    }
    const current = latest.card.kind === "notice" ? latest.card.notice : null
    if (!current) {
      latest = entry
      continue
    }
    if (entry.card.notice.createdAtMs > current.createdAtMs || (entry.card.notice.createdAtMs === current.createdAtMs && entry.card.notice.priority === "high" && current.priority !== "high")) {
      latest = entry
    }
  }
  if (!latest || latest.card.kind !== "notice") return []
  if (dismissedUpToMs !== undefined && latest.card.notice.createdAtMs <= dismissedUpToMs) return []
  return [latest]
}

/** Shared unread notices and per-agent pane dismissal watermarks for TerminalOs. */
export function usePersonNotices(inbox: readonly InboxEntry[], dismissCard: (entry: InboxEntry) => Promise<boolean>, readCard: (entry: InboxEntry) => Promise<boolean>): PersonNotices {
  const [dismissedUpToMs, setDismissedUpToMs] = useState<Readonly<Record<string, number>>>({})
  const hideUpTo = useCallback((entry: InboxEntry) => {
    if (entry.card.kind !== "notice") return
    const key = agentNoticeScopeKey(entry.kernel.id, entry.card.roomId, entry.card.notice.agentId)
    const at = entry.card.notice.createdAtMs
    setDismissedUpToMs(current => (current[key] ?? Number.NEGATIVE_INFINITY) >= at ? current : { ...current, [key]: at })
  }, [])
  const dismiss = useCallback((entry: InboxEntry) => {
    void dismissCard(entry).then(confirmed => { if (confirmed) hideUpTo(entry) })
  }, [dismissCard, hideUpTo])
  // At once, not after the machine's answer: the Room opens meanwhile and would show the next older notice.
  const opened = useCallback((entry: InboxEntry) => {
    hideUpTo(entry)
    if (entry.card.kind === "notice" && !entry.card.notice.read && entry.answerable) void readCard(entry)
  }, [readCard, hideUpTo])
  const unread = useMemo(() => unreadNotices(inbox), [inbox])
  return useMemo(() => ({ unread, dismissedUpToMs, dismiss, opened }), [unread, dismissedUpToMs, dismiss, opened])
}

/** At most the single current unread notice an agent sent; `limitedPrompt` is the turn a usage limit stopped while its line stands. */
export function useAgentNotices(kernelId: string, roomId: string, agentId: string, limitedPrompt?: string): { readonly entries: readonly InboxEntry[]; readonly dismiss: (entry: InboxEntry) => void } {
  const notices = useContext(PersonNoticesContext)
  const key = agentNoticeScopeKey(kernelId, roomId, agentId)
  const entries = selectAgentPaneNotices(notices?.unread ?? [], kernelId, roomId, agentId, notices?.dismissedUpToMs?.[key], limitedPrompt)
  return { entries, dismiss: notices?.dismiss ?? (() => {}) }
}
