// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Notification-center mute toggle, used only by the lazy NotificationCenterWindow.
import { personInboxResource, setInboxMuteRequest, type Navigator, type PersonInbox } from "@chariox/terminal-domain"
import { useOptimisticMultiResourceAction } from "./use-action.js"
import type { InboxEntry } from "./use-person-inbox.js"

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
