// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Deferred RPC senders for Inbox card answers and app offers so cold Room first paint never loads them.
import { respondToInteractionRequest, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { grantAppFiles, grantAppFolder, takeAppFile, takeAppHostAction } from "@chariox/terminal-domain/app-actions"
import type { InboxEntry } from "./use-person-inbox.js"

/** An unlock stays visible until the machine removes it or asks for another attempt. */
export async function answerInboxCard(
  navigator: Navigator,
  entry: InboxEntry,
  choiceId: string,
  reply?: string,
  files?: readonly { readonly name: string; readonly contents_base64: string; readonly mime_type?: string }[],
  username?: string,
) {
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
