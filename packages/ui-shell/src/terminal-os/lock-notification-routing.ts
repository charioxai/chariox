// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy-loaded post-unlock routing for tapped lock-screen notification cards (Row 1386).
// Matches the kernel's opaque lock card hash (`sha256("lock-card:" + card_id)[..16]` hex) against
// unlocked Inbox entries so unlocking opens the exact target (Room, Assistant, Phone Recents,
// Messages thread, App item) or focuses that specific card in Notifications.
import type { KernelId } from "@chariox/terminal-domain"
import type { InboxEntry } from "./data/use-person-inbox.js"
import { openInboxTarget, type OpenInboxTargetHandlers } from "./notification-center/open-inbox-target.js"

/** Mirrors OSS `apps/kernel/state/src/runtime/shell_notifications.rs::opaque_lock_card_id`. */
export async function opaqueLockCardId(rawCardId: string): Promise<string> {
  const bytes = new TextEncoder().encode(`lock-card:${rawCardId}`)
  const digest = await globalThis.crypto.subtle.digest("SHA-256", bytes)
  const slice = new Uint8Array(digest, 0, 16)
  let out = ""
  for (let i = 0; i < slice.length; i += 1) {
    out += slice[i]!.toString(16).padStart(2, "0")
  }
  return out
}

function entryCardIds(entry: InboxEntry): readonly string[] {
  return entry.duplicateCardIds?.length ? [entry.card.cardId, ...entry.duplicateCardIds] : [entry.card.cardId]
}

/** Finds the unlocked Inbox entry on `kernelId` corresponding to a tapped `LockScreenCard.card_id`. */
export async function findLockCardInboxEntry(
  entries: readonly InboxEntry[],
  kernelId: KernelId,
  lockCardId: string,
): Promise<InboxEntry | null> {
  const candidates = entries.filter(entry => entry.kernel.id === kernelId || entry.alsoOn?.includes(kernelId))
  for (const entry of candidates) {
    if (entryCardIds(entry).includes(lockCardId)) return entry
  }
  if (!globalThis.crypto?.subtle) return null
  for (const entry of candidates) {
    for (const candidateId of entryCardIds(entry)) {
      if (await opaqueLockCardId(candidateId) === lockCardId) return entry
    }
  }
  return null
}

export interface UnlockedLockCardHandlers extends OpenInboxTargetHandlers {
  readonly openNotifications: (focusCardId?: string) => void
  readonly onMarkRead?: ((entry: InboxEntry) => void) | undefined
}

/** Routes an unlocked lock-screen card straight to its originating surface, or focuses it in Notifications. */
export function openUnlockedLockCard(entry: InboxEntry, handlers: UnlockedLockCardHandlers): boolean {
  const opened = openInboxTarget(entry, handlers)
  if (opened) {
    handlers.onMarkRead?.(entry)
    return true
  }
  handlers.openNotifications(entry.card.cardId)
  return false
}
