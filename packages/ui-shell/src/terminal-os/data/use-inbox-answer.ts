// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useMemo, useState } from "react"
import { personInboxResource, type KernelId, type Navigator, type PersonInbox } from "@chariox/terminal-domain"

import { useOptimisticMultiResourceAction } from "./use-action.js"
import type { InboxEntry } from "./use-person-inbox.js"

/** The same question: one its machine raises again (a call it could not decline, or whose agent became unavailable) or puts in other words (a refused passphrase) is new. */
const sameQuestion = (card: PersonInbox["cards"][number], entry: InboxEntry) =>
  card.kind === "needs_you" && entry.card.kind === "needs_you" && card.cardId === entry.card.cardId
  && card.interaction.requestedAtMs === entry.card.interaction.requestedAtMs
  && card.interaction.message === entry.card.interaction.message
  && (card.interaction.call?.agentUnavailable?.reason ?? null) === (entry.card.interaction.call?.agentUnavailable?.reason ?? null)

function inboxAnswerFailureMessage(entry: InboxEntry, choiceId: string): string {
  if (entry.card.kind === "needs_you" && entry.card.interaction.cardType === "incoming_call") {
    if (choiceId === "answer") return "Couldn’t answer the call"
    if (choiceId === "decline") return "Couldn’t decline the call"
    if (choiceId === "agent_answers") return "Couldn’t hand the call to your agent"
  }
  return "Couldn’t send your answer"
}

/** Answers a card on its own machine: leaves the center at once and rolls back visibly if the machine refuses. */
export function useInboxAnswer(
  navigator: Navigator,
  options?: { readonly onFailure?: (message: string, entry: InboxEntry, choiceId: string, reply?: string) => void },
) {
  return useOptimisticMultiResourceAction<PersonInbox, undefined, [InboxEntry, string, string?, (readonly { readonly name: string; readonly contents_base64: string; readonly mime_type?: string }[])?, string?]>("inbox.answer", {
    resource: personInboxResource,
    target: entry => ({ kernel: entry.kernel.id, params: undefined }),
    itemKey: entry => `card:${entry.card.cardId}`,
    predict: (previous, entry) => previous && entry.card.kind === "needs_you"
      ? { ...previous, cards: previous.cards.filter(card => !sameQuestion(card, entry)) }
      : undefined,
    // A card that only got a new title at the tap (a caller's name) is still the answered one.
    reflected: (confirmed, entry) => !confirmed?.cards.some(card => sameQuestion(card, entry)),
    send: (entry, choiceId, reply, files, username) => import("./inbox-answer-send.js").then(m => m.answerInboxCard(navigator, entry, choiceId, reply, files, username)),
    failureMessage: inboxAnswerFailureMessage,
    failureDetails: (_previous, entry) => ({ machineName: entry.kernel.name }),
    ...(options?.onFailure ? { onFailure: options.onFailure } : {}),
  })
}

type RequestedIncomingAgentRecord = {
  readonly phase: "pending" | "revealed"
  readonly kernelId: KernelId
  readonly callId: string | null
}

/**
 * Remembers incoming calls where the person already asked the agent to answer, so a refusal card
 * re-raised after the brief optimistic-dismiss unmount reveals its reason on the first tap.
 */
export function useRequestedIncomingAgentCalls({
  incomingCalls,
  answeringCalls,
  activeAgentCalls,
  answeredCalls,
  orphanDismissMs,
}: {
  readonly incomingCalls: readonly InboxEntry[]
  readonly answeringCalls: ReadonlySet<string>
  readonly activeAgentCalls: readonly { readonly kernel: { readonly id: KernelId }; readonly call: { readonly call_id: string } }[]
  readonly answeredCalls: readonly { readonly kernel: { readonly id: KernelId }; readonly callId: string }[]
  readonly orphanDismissMs: number
}): { readonly keys: ReadonlySet<string>; readonly mark: (entry: InboxEntry) => void } {
  const [records, setRecords] = useState<ReadonlyMap<string, RequestedIncomingAgentRecord>>(() => new Map())
  const mark = useCallback((entry: InboxEntry) => {
    const callId = entry.card.kind === "needs_you"
      ? /^call-ring-(.+)$/.exec(entry.card.interaction.id.trim())?.[1]?.trim() ?? null
      : null
    setRecords(current => {
      const existing = current.get(entry.key)
      if (existing && existing.phase === "pending" && existing.callId === callId) return current
      return new Map(current).set(entry.key, { phase: "pending", kernelId: entry.kernel.id, callId })
    })
  }, [])
  const keys = useMemo<ReadonlySet<string>>(() => new Set(records.keys()), [records])

  useEffect(() => {
    if (records.size === 0) return
    const incomingUnavailable = new Map<string, boolean>()
    for (const entry of incomingCalls) {
      incomingUnavailable.set(entry.key, entry.card.kind === "needs_you" && Boolean(entry.card.interaction.call?.agentUnavailable))
    }
    const liveCallIds = new Set<string>()
    for (const entry of activeAgentCalls) liveCallIds.add(`${entry.kernel.id}\u0000${entry.call.call_id}`)
    for (const entry of answeredCalls) liveCallIds.add(`${entry.kernel.id}\u0000${entry.callId}`)
    let changed = false
    let hasOrphanPending = false
    const next = new Map<string, RequestedIncomingAgentRecord>()
    for (const [key, record] of records) {
      if (record.callId && liveCallIds.has(`${record.kernelId}\u0000${record.callId}`)) {
        changed = true
        continue
      }
      const hasUnavailable = incomingUnavailable.get(key)
      if (hasUnavailable === true) {
        if (record.phase !== "revealed") changed = true
        next.set(key, record.phase === "revealed" ? record : { ...record, phase: "revealed" })
      } else if (hasUnavailable === false) {
        if (record.phase === "revealed" || !answeringCalls.has(key)) {
          changed = true
        } else {
          next.set(key, record)
        }
      } else if (record.phase === "revealed") {
        changed = true
      } else {
        next.set(key, record)
        if (!answeringCalls.has(key)) hasOrphanPending = true
      }
    }
    if (changed) {
      setRecords(next)
      return
    }
    if (!hasOrphanPending) return
    const timer = setTimeout(() => {
      setRecords(current => {
        let pruned = false
        const kept = new Map(current)
        for (const [key, record] of current) {
          if (record.phase === "pending" && !incomingUnavailable.has(key) && !answeringCalls.has(key)) {
            kept.delete(key)
            pruned = true
          }
        }
        return pruned ? kept : current
      })
    }, orphanDismissMs)
    return () => clearTimeout(timer)
  }, [incomingCalls, answeringCalls, activeAgentCalls, answeredCalls, records, orphanDismissMs])

  return { keys, mark }
}
