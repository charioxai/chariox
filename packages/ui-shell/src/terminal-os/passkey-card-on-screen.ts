// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The approval card this page shows and the requests that wait in it, so that on a phone no banner lies over what the person has to read
// before Approve (Row 1912). The card and the banner are two chunks that load on their own; this is all they share.
import { useLayoutEffect } from "react"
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

export interface OpenQuestionRef {
  readonly origin?: string
  readonly sessionId: string
  readonly interactionId: string
}

export const openQuestionCards = createStore<readonly OpenQuestionRef[]>([])

/** Registers inline question cards currently visible on screen (e.g. inside an active Room pane) so duplicate top banners dismiss (Row 2917). */
export function useOpenQuestionCards(origin: string, sessionId: string, interactionIds: readonly string[], visible: boolean): void {
  const sig = visible ? interactionIds.join("\n") : ""
  useLayoutEffect(() => {
    if (!sig) return
    const mine: readonly OpenQuestionRef[] = sig.split("\n").map(interactionId => ({ origin, sessionId, interactionId }))
    openQuestionCards.update(current => [...current, ...mine])
    return () => openQuestionCards.update(current => current.filter(item => !mine.includes(item)))
  }, [origin, sessionId, sig])
}

const sameCardSession = (a: string, b: string): boolean =>
  a === b || ((a === "" || a === "kernel-access") && (b === "" || b === "kernel-access"))

const matchesQuestionRef = (request: OpenQuestionRef, entry: InboxEntry): boolean => {
  if (entry.card.kind !== "needs_you") return false
  const { interaction, roomId } = entry.card
  return request.interactionId === interaction.id
    && sameCardSession(request.sessionId, roomId)
    && (request.origin === undefined || request.origin === entry.kernel.id)
}

/** Whether this Inbox entry is a request that card shows or leads to. */
export const isInCard = (card: CardOnScreen, entry: InboxEntry): boolean =>
  card.requests.some(request => matchesQuestionRef(request, entry))

/** Whether this Inbox entry's question card is already open inline on screen. */
export const isOpenQuestionCard = (open: readonly OpenQuestionRef[], entry: InboxEntry): boolean =>
  open.some(request => matchesQuestionRef(request, entry))

/**
 * Whether this Inbox entry opens its own approval card automatically in `PasskeyPopup`
 * (App installs, passkey approvals, sudo, access grants, and Vault secret requests).
 * Because `person_inbox` and `passkey_prompts_changed` arrive over separate kernel feeds,
 * its banner waits up to `CARD_OPENING_WAIT_MS` for the card instead of flashing before it (Row 2891).
 */
export const opensOwnCard = (entry: InboxEntry): boolean => {
  if (!entry.answerable || entry.card.kind !== "needs_you") return false
  const { interaction } = entry.card
  return Boolean(
    interaction.appInstall
    || interaction.cardType === "app_install"
    || interaction.cardType === "vault_secret_request"
    || interaction.choices.some(choice => choice.requiresPasskey),
  )
}
