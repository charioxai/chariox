// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The approval card this page shows and the requests that wait in it, so that on a phone no banner lies over what the person has to read
// before Approve (Row 1912). The card and the banner are two chunks that load on their own; this is all they share.
import { useLayoutEffect, useRef } from "react"
import { createStore, type PasskeyPopupEntry } from "@chariox/terminal-domain"
import type { InboxEntry } from "./data/use-person-inbox.js"

/** How long a phone's banners wait for a card whose code still loads; with a slower one they come, and leave when the card stands. */
export const CARD_OPENING_WAIT_MS = 1_000

export interface CardOnScreen {
  /** The request the card shows. */
  readonly key: string
  /** That request and the others the card leads to ("Request 1 of 2"). */
  readonly requests: readonly { readonly origin?: string; readonly sessionId: string; readonly interactionId: string }[]
  /** The card stands; false while its code still loads. */
  readonly open: boolean
}

export const cardOnScreen = createStore<CardOnScreen | null>(null)

/** Says that the calling component shows the card of `shown` (or is about to, `open: false`) with `waiting` in it, until that changes or it is gone. */
export function useCardOnScreen(shown: PasskeyPopupEntry | undefined, waiting: readonly PasskeyPopupEntry[], open: boolean): void {
  useLayoutEffect(() => {
    if (!shown) return
    const mine: CardOnScreen = { key: shown.key, open, requests: waiting.map(({ origin, prompt }) => ({ origin, sessionId: prompt.sessionId, interactionId: prompt.interactionId })) }
    cardOnScreen.update(() => mine)
    return () => cardOnScreen.update(now => now === mine ? null : now)
  }, [shown?.key, waiting.map(entry => entry.key).join("\n"), open])
}

/** Whether this Inbox entry is a request that card shows or leads to. */
export const isInCard = (card: CardOnScreen, entry: InboxEntry): boolean => {
  if (entry.card.kind !== "needs_you") return false
  const { interaction, roomId } = entry.card
  return card.requests.some(request => request.interactionId === interaction.id && request.sessionId === roomId && (request.origin === undefined || request.origin === entry.kernel.id))
}

const inboxQuestionSets = new Map<symbol, ReadonlySet<string>>()
/** Entry keys of `needs_you` questions currently standing visible with their buttons in an open Inbox window (Row 2602). */
export const inboxQuestionsOnScreen = createStore<ReadonlySet<string>>(new Set())

function publishInboxQuestions(): void {
  const combined = new Set<string>()
  for (const keys of inboxQuestionSets.values()) for (const key of keys) combined.add(key)
  inboxQuestionsOnScreen.update(previous =>
    previous.size === combined.size && [...combined].every(key => previous.has(key)) ? previous : combined,
  )
}

/** Reports which `needs_you` question cards currently stand visible with their buttons in this Inbox view (Row 2602). */
export function useInboxQuestionsOnScreen(keys: readonly string[]): void {
  const owner = useRef<symbol | null>(null)
  const signature = keys.join("\n")
  useLayoutEffect(() => {
    const token = (owner.current ??= Symbol("inbox-questions"))
    if (keys.length === 0) inboxQuestionSets.delete(token)
    else inboxQuestionSets.set(token, new Set(keys))
    publishInboxQuestions()
    return () => {
      inboxQuestionSets.delete(token)
      publishInboxQuestions()
    }
  }, [signature])
}
