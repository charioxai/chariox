// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The approval card this page shows and the requests that wait in it, so that on a phone no banner lies over what the person has to read
// before Approve (Row 1912). The card and the banner are two chunks that load on their own; this is all they share.
import { useLayoutEffect, useRef, type RefObject } from "react"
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

export interface InboxQuestionItem {
  readonly key: string
  readonly interactionId: string
}

interface BoxRect {
  readonly left: number
  readonly top: number
  readonly right: number
  readonly bottom: number
}

const hasBox = (rect: DOMRect): boolean => rect.width > 0 || rect.height > 0

const isClippingOverflow = (value: string): boolean =>
  value === "auto" || value === "scroll" || value === "hidden" || value === "clip"

function intersectBox(a: BoxRect | null, b: BoxRect): BoxRect {
  if (!a) return b
  return {
    left: Math.max(a.left, b.left),
    top: Math.max(a.top, b.top),
    right: Math.min(a.right, b.right),
    bottom: Math.min(a.bottom, b.bottom),
  }
}

function visibleScrollClip(card: HTMLElement, root: HTMLElement): BoxRect | null {
  const view = root.ownerDocument.defaultView
  let clip: BoxRect | null = view && view.innerWidth > 0 && view.innerHeight > 0
    ? { left: 0, top: 0, right: view.innerWidth, bottom: view.innerHeight }
    : null
  for (let node: HTMLElement | null = card.parentElement; node; node = node.parentElement) {
    if (node === root.ownerDocument.documentElement) break
    const isRoot = node === root
    let clips = isRoot
    if (!clips && view) {
      const style = view.getComputedStyle(node)
      clips = isClippingOverflow(style.overflow)
        || isClippingOverflow(style.overflowX)
        || isClippingOverflow(style.overflowY)
    }
    if (!clips) continue
    const rect = node.getBoundingClientRect()
    if (!hasBox(rect)) {
      if (isRoot) return { left: 0, top: 0, right: 0, bottom: 0 }
      continue
    }
    clip = intersectBox(clip, { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom })
  }
  return clip
}

function answerControlElements(card: HTMLElement): readonly HTMLElement[] {
  const controls: HTMLElement[] = []
  const actions = card.querySelector<HTMLElement>(".center-card-actions")
  if (actions) controls.push(actions)
  const reply = card.querySelector<HTMLElement>(".center-card-reply")
  if (reply) controls.push(reply)
  if (controls.length > 0) return controls
  const fallback =
    card.querySelector<HTMLElement>(".center-card-foot:not(.is-empty)")
    ?? card.querySelector<HTMLElement>(".work-actions")
    ?? card
  return [fallback]
}

function isCardAnswerAreaVisible(card: HTMLElement, root: HTMLElement, layoutActive: boolean): boolean {
  if (card.closest("[hidden], [inert]") !== null) return false
  if (!layoutActive) return true
  const clip = visibleScrollClip(card, root)
  if (!clip || clip.right <= clip.left || clip.bottom <= clip.top) return false
  const cardRect = card.getBoundingClientRect()
  if (cardRect.width <= 0 || cardRect.height <= 0) return false
  if (
    Math.min(cardRect.bottom, clip.bottom) <= Math.max(cardRect.top, clip.top)
    || Math.min(cardRect.right, clip.right) <= Math.max(cardRect.left, clip.left)
  ) {
    return false
  }
  for (const control of answerControlElements(card)) {
    const rect = control.getBoundingClientRect()
    if (rect.width <= 0 || rect.height <= 0) return false
    if (
      rect.top < clip.top - 1
      || rect.bottom > clip.bottom + 1
      || rect.left < clip.left - 1
      || rect.right > clip.right + 1
    ) {
      return false
    }
  }
  return true
}

/** Reports which `needs_you` question cards currently stand visible with their answer buttons in the visible scroll area of this Inbox view (Row 2602). */
export function useInboxQuestionsOnScreen(
  containerRef: RefObject<HTMLElement | null>,
  items: readonly InboxQuestionItem[],
): void {
  const owner = useRef<symbol | null>(null)
  const signature = items.map(item => `${item.key}\0${item.interactionId}`).join("\n")
  useLayoutEffect(() => () => {
    const token = owner.current
    if (!token) return
    inboxQuestionSets.delete(token)
    publishInboxQuestions()
  }, [])
  useLayoutEffect(() => {
    const token = (owner.current ??= Symbol("inbox-questions"))
    const root = containerRef.current
    if (items.length === 0 || !root || !root.isConnected || root.closest("[hidden], [inert]") !== null) {
      inboxQuestionSets.delete(token)
      publishInboxQuestions()
      return
    }
    const measure = () => {
      if (!root.isConnected || root.closest("[hidden], [inert]") !== null) {
        inboxQuestionSets.delete(token)
        publishInboxQuestions()
        return
      }
      const cards = [...root.querySelectorAll<HTMLElement>("[data-interaction-id]")]
      const docRect = root.ownerDocument.documentElement?.getBoundingClientRect()
      const rootRect = root.getBoundingClientRect()
      const layoutActive = (docRect ? hasBox(docRect) : false)
        || hasBox(rootRect)
        || cards.some(card => hasBox(card.getBoundingClientRect()))
      const rendered = new Set<string>()
      for (const card of cards) {
        if (!isCardAnswerAreaVisible(card, root, layoutActive)) continue
        const id = card.getAttribute("data-interaction-id")
        if (id) rendered.add(id)
      }
      const visible = items.filter(item => rendered.has(item.interactionId)).map(item => item.key)
      if (visible.length === 0) inboxQuestionSets.delete(token)
      else inboxQuestionSets.set(token, new Set(visible))
      publishInboxQuestions()
    }

    measure()
    const doc = root.ownerDocument
    const view = doc.defaultView
    const onScroll = (event: Event) => {
      const target = event.target
      const NodeCtor = view?.Node
      if (
        target === root
        || target === doc
        || target === view
        || (NodeCtor && target instanceof NodeCtor && (target.contains(root) || root.contains(target)))
      ) {
        measure()
      }
    }
    doc.addEventListener("scroll", onScroll, { capture: true, passive: true })
    view?.addEventListener("resize", measure, { passive: true })
    let resizeObserver: ResizeObserver | null = null
    if (typeof view?.ResizeObserver === "function") {
      resizeObserver = new view.ResizeObserver(measure)
      resizeObserver.observe(root)
      const windowBody = root.closest<HTMLElement>(".window-body")
      if (windowBody && windowBody !== root) resizeObserver.observe(windowBody)
      for (const card of root.querySelectorAll<HTMLElement>("[data-interaction-id]")) {
        resizeObserver.observe(card)
      }
    }
    return () => {
      doc.removeEventListener("scroll", onScroll, { capture: true })
      view?.removeEventListener("resize", measure)
      resizeObserver?.disconnect()
    }
  }, [signature])
}
