// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useMemo, useState } from "react"
import { grantAppFiles, grantAppFolder, personInboxResource, respondToInteractionRequest, setInboxMuteRequest, takeAppFile, takeAppHostAction, type KernelId, type Navigator, type PersonInbox } from "@chariox/terminal-domain"

import { useOptimisticMultiResourceAction } from "./use-action.js"
import type { InboxEntry } from "./use-person-inbox.js"

/** An unlock stays visible until the machine removes it or asks for another attempt. */
export async function answerInboxCard(navigator: Navigator, entry: InboxEntry, choiceId: string, reply?: string, files?: readonly { readonly name: string; readonly contents_base64: string; readonly mime_type?: string }[], username?: string) {
  if (entry.card.kind !== "needs_you") throw new Error("Only a card that needs you takes an answer.")
  const { roomId, interaction } = entry.card
  // What an App asks while the person has it open belongs to no Room, and the machine takes its answer apart from a Room's.
  if (roomId === "" && reply === undefined && username === undefined && (!files || files.length === 0)) {
    const answered = await navigator.requestKernel(entry.kernel.id, { AnswerUserDomainInteraction: { interaction_id: interaction.id, choice_id: choiceId, passkey: null, passkey_remember_minutes: null } })
    if (!answered || typeof answered !== "object" || !("UserDomainInteractionAnswered" in answered)) throw new Error("The machine did not confirm the answer.")
    return
  }
  const { folderPick } = interaction
  if (roomId === "" && reply !== undefined && folderPick?.installationId) {
    await grantAppFolder(request => navigator.requestKernel(entry.kernel.id, request as Parameters<typeof navigator.requestKernel>[1]), { operationId: folderPick.operationId, installationId: folderPick.installationId, mode: folderPick.requestedMode ?? "read_only" }, reply)
    return
  }
  const response = await navigator.requestKernel(entry.kernel.id, respondToInteractionRequest(entry.card.roomId, entry.card.interaction.id, choiceId, reply ?? null, null, files ?? null, username ?? null))
  const acknowledgement = entry.card.roomId === "kernel-access" ? "KernelAccessDecisionResponded" : "InteractionResponded"
  if (!response || typeof response !== "object" || !(acknowledgement in response)) throw new Error("The machine did not confirm the answer.")
}

/** Kernel transport callbacks for app file/host-action offer cards in Notification Center and App windows. */
export function appOfferTransport(navigator: Pick<Navigator, "requestKernel">, kernelId: KernelId, roomId: string) {
  const send = (request: Record<string, unknown>) => navigator.requestKernel(kernelId, request as Parameters<Navigator["requestKernel"]>[1])
  return {
    grant: (operationId: string, files: Parameters<typeof grantAppFiles>[3]) => grantAppFiles(send, roomId, operationId, files),
    take: (operationId: string) => takeAppHostAction(send, roomId, operationId),
    takeFile: (operationId: string) => takeAppFile(send, roomId, operationId),
  }
}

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
    send: (entry, choiceId, reply, files, username) => answerInboxCard(navigator, entry, choiceId, reply, files, username),
    failureMessage: inboxAnswerFailureMessage,
    failureDetails: (_previous, entry) => ({ machineName: entry.kernel.name }),
    ...(options?.onFailure ? { onFailure: options.onFailure } : {}),
  })
}

/** Mutes or unmutes an agent's notices on its machine; applies immediately and rolls back visibly on refusal. */
export function useInboxMute(navigator: Navigator) {
  return useOptimisticMultiResourceAction<PersonInbox, undefined, [InboxEntry, boolean]>("inbox.mute", {
    resource: personInboxResource,
    target: entry => ({ kernel: entry.kernel.id, params: undefined }),
    itemKey: entry => `mute:${entry.card.roomId}:${entry.card.kind === "notice" ? entry.card.notice.agentId : entry.card.cardId}`,
    predict: (previous, entry, muted) => {
      if (!previous || entry.card.kind !== "notice") return undefined
      const origin = { roomId: entry.card.roomId, agentId: entry.card.notice.agentId }
      const without = previous.mutes.filter(item => item.roomId !== origin.roomId || item.agentId !== origin.agentId)
      return { ...previous, mutes: muted ? [...without, origin] : without }
    },
    send: async (entry, muted) => {
      if (entry.card.kind !== "notice") throw new Error("A card that needs you cannot be muted: its agent is waiting.")
      const response = await navigator.requestKernel(entry.kernel.id, setInboxMuteRequest({ roomId: entry.card.roomId, agentId: entry.card.notice.agentId }, muted))
      if (!response || typeof response !== "object" || !("PersonInbox" in response)) throw new Error("The machine did not confirm the change.")
      return (response as { PersonInbox: PersonInbox }).PersonInbox
    },
    failureMessage: (_entry, muted) => muted ? "Couldn’t mute notifications" : "Couldn’t unmute notifications",
    failureDetails: (_previous, entry) => ({ machineName: entry.kernel.name }),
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
