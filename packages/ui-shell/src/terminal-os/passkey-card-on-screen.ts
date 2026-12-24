// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The request whose approval card this page shows, so that nothing else announces it again (Row 1912). The card and the banner are two
// chunks that load on their own; this is all they share.
import { useLayoutEffect } from "react"
import { createStore, type PasskeyPopupEntry } from "@chariox/terminal-domain"
import type { InboxEntry } from "./data/use-person-inbox.js"

/** How long a phone's banner waits for its request's card whose code still loads; a slower one gets its banner until the card stands. */
export const CARD_OPENING_WAIT_MS = 1_000

/** `open`: the card stands; false while its code still loads. */
export interface CardOnScreen { readonly key: string; readonly origin?: string; readonly sessionId: string; readonly interactionId: string; readonly open: boolean }

export const cardOnScreen = createStore<CardOnScreen | null>(null)

/** Says that the calling component shows this request's card (or is about to, `open: false`), until it shows another, none, or is gone. */
export function useCardOnScreen(entry: PasskeyPopupEntry | undefined, open: boolean): void {
  useLayoutEffect(() => {
    if (!entry) return
    const mine: CardOnScreen = { key: entry.key, origin: entry.origin, sessionId: entry.prompt.sessionId, interactionId: entry.prompt.interactionId, open }
    cardOnScreen.update(() => mine)
    return () => cardOnScreen.update(now => now === mine ? null : now)
  }, [entry?.key, open])
}

/** Whether this Inbox entry is the request that card shows. */
export const isCardOf = (card: CardOnScreen, entry: InboxEntry): boolean =>
  entry.card.kind === "needs_you" && entry.card.interaction.id === card.interactionId && entry.card.roomId === card.sessionId
  && (card.origin === undefined || entry.kernel.id === card.origin)
