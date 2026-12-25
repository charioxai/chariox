// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Which of the machine's Inbox cards are an App's own requests, and which of them its window already shows.
import type { KernelId, RoomInteraction } from "@chariox/terminal-domain"
import type { WindowTab } from "@chariox/terminal-os-model"
import type { InboxEntry } from "./data/use-person-inbox.js"

/** A file, a folder, a link or a text an App asks about: what its own window shows. Its other questions, such as a sign-in, stand in their Room and in the center. */
export function isAppOwnRequest({ filePick, folderPick, hostAction, fileExport }: RoomInteraction): boolean {
  return Boolean(filePick ?? folderPick ?? hostAction ?? fileExport)
}

/** The open requests of one App, raised in this window's Room or, while the person has the App open, outside any Room. */
export function appRequestsOf(inbox: readonly InboxEntry[] | undefined, kernelId: KernelId, installationId: string, roomId: string | null): readonly InboxEntry[] {
  return (inbox ?? []).filter(({ answerable, kernel, card }) => {
    if (!answerable || kernel.id !== kernelId || card.kind !== "needs_you" || (card.roomId !== "" && card.roomId !== roomId)) return false
    const { filePick, folderPick, hostAction, fileExport } = card.interaction
    return (filePick ?? folderPick ?? hostAction ?? fileExport)?.installationId === installationId
  })
}

/** What may raise a banner: not a request the App's window in front shows already. Once that window is behind or closed, the request counts as new. */
export function bannerEntries(inbox: readonly InboxEntry[], front: WindowTab | null | undefined): readonly InboxEntry[] {
  if (front?.kind !== "app-view" || typeof front.kernel !== "string" || typeof front.installationId !== "string") return inbox
  const shown = new Set(appRequestsOf(inbox, front.kernel as KernelId, front.installationId, typeof front.roomId === "string" ? front.roomId : null))
  return shown.size ? inbox.filter(entry => !shown.has(entry)) : inbox
}
