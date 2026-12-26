// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { grantAppFiles, grantAppFolder, personInboxResource, respondToInteractionRequest, setInboxMuteRequest, takeAppFile, takeAppHostAction, type KernelId, type Navigator, type PersonInbox } from "@chariox/terminal-domain"

import { useOptimisticMultiResourceAction } from "./use-action.js"
import type { InboxEntry } from "./use-person-inbox.js"

/** An unlock stays visible until the machine removes it or asks for another attempt. */
export async function answerInboxCard(navigator: Navigator, entry: InboxEntry, choiceId: string, reply?: string, files?: readonly { readonly name: string; readonly contents_base64: string; readonly mime_type?: string }[]) {
  if (entry.card.kind !== "needs_you") throw new Error("Only a card that needs you takes an answer.")
  const { roomId, interaction } = entry.card
  // What an App asks while the person has it open belongs to no Room, and the machine takes its answer apart from a Room's.
  if (roomId === "" && reply === undefined && (!files || files.length === 0)) {
    const answered = await navigator.requestKernel(entry.kernel.id, { AnswerUserDomainInteraction: { interaction_id: interaction.id, choice_id: choiceId, passkey: null, passkey_remember_minutes: null } })
    if (!answered || typeof answered !== "object" || !("UserDomainInteractionAnswered" in answered)) throw new Error("The machine did not confirm the answer.")
    return
  }
  const { folderPick } = interaction
  if (roomId === "" && reply !== undefined && folderPick?.installationId) {
    await grantAppFolder(request => navigator.requestKernel(entry.kernel.id, request as Parameters<typeof navigator.requestKernel>[1]), { operationId: folderPick.operationId, installationId: folderPick.installationId, mode: folderPick.requestedMode ?? "read_only" }, reply)
    return
  }
  const response = await navigator.requestKernel(entry.kernel.id, respondToInteractionRequest(entry.card.roomId, entry.card.interaction.id, choiceId, reply ?? null, null, files ?? null))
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

/** The same question: one its machine raises again (a call it could not decline) or puts in other words (a refused passphrase) is new. */
const sameQuestion = (card: PersonInbox["cards"][number], entry: InboxEntry) =>
  card.kind === "needs_you" && entry.card.kind === "needs_you" && card.cardId === entry.card.cardId
  && card.interaction.requestedAtMs === entry.card.interaction.requestedAtMs && card.interaction.message === entry.card.interaction.message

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
  return useOptimisticMultiResourceAction<PersonInbox, undefined, [InboxEntry, string, string?, (readonly { readonly name: string; readonly contents_base64: string; readonly mime_type?: string }[])?]>("inbox.answer", {
    resource: personInboxResource,
    target: entry => ({ kernel: entry.kernel.id, params: undefined }),
    itemKey: entry => `card:${entry.card.cardId}`,
    predict: (previous, entry) => previous && entry.card.kind === "needs_you"
      ? { ...previous, cards: previous.cards.filter(card => !sameQuestion(card, entry)) }
      : undefined,
    // A card that only got a new title at the tap (a caller's name) is still the answered one.
    reflected: (confirmed, entry) => !confirmed?.cards.some(card => sameQuestion(card, entry)),
    send: (entry, choiceId, reply, files) => answerInboxCard(navigator, entry, choiceId, reply, files),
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
