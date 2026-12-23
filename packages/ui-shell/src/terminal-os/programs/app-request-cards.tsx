// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What an App asks of the person (files, a link, a text to copy, a file to save), on its own window: the cards of the machine's Inbox.
import { grantAppFiles, takeAppFile, takeAppHostAction, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { memo, useContext, useMemo, useState } from "react"
import type { OfferNotice } from "../app-offers.js"
import { answerInboxCard } from "../data/use-inbox-answer.js"
import type { InboxEntry } from "../data/use-person-inbox.js"
import { InteractionCards } from "../interaction-cards.js"
import type { InteractionActions } from "../interaction-stripes.js"
import { keepNotice, offerActions } from "../offer-actions.js"
import { OfferNotices } from "../offer-notices.js"
import { KioskLinkContext } from "../shell-link.js"

/** The open requests of one App, raised in this window's Room or, while the person has the App open, outside any Room. */
export function appRequestsOf(inbox: readonly InboxEntry[] | undefined, kernelId: KernelId, installationId: string, roomId: string | null): readonly InboxEntry[] {
  return (inbox ?? []).filter(({ answerable, kernel, card }) => {
    if (!answerable || kernel.id !== kernelId || card.kind !== "needs_you" || (card.roomId !== "" && card.roomId !== roomId)) return false
    const { filePick, hostAction, fileExport } = card.interaction
    return (filePick ?? hostAction ?? fileExport)?.installationId === installationId
  })
}

const AppRequestCard = memo(function AppRequestCard({ navigator, entry, keep }: { readonly navigator: Navigator; readonly entry: InboxEntry; readonly keep: (notice: OfferNotice) => void }) {
  const kioskLink = useContext(KioskLinkContext)
  const { card, kernel } = entry
  const actions = useMemo<InteractionActions>(() => {
    const send = (request: Record<string, unknown>) => navigator.requestKernel(kernel.id, request as Parameters<typeof navigator.requestKernel>[1])
    return {
      passkey: () => false,
      sudo: async () => {},
      answer: (_interaction, choiceId, reply) => answerInboxCard(navigator, entry, choiceId, reply),
      ...offerActions({
        kioskLink,
        grant: (operationId, files) => grantAppFiles(send, card.roomId, operationId, files),
        take: operationId => takeAppHostAction(send, card.roomId, operationId),
        takeFile: operationId => takeAppFile(send, card.roomId, operationId),
        keep,
      }),
    }
  }, [navigator, entry, kernel.id, card.roomId, kioskLink, keep])
  return card.kind === "needs_you" ? <InteractionCards roomId={card.roomId} interactions={[card.interaction]} actions={actions} /> : null
})

export const AppRequestCards = memo(function AppRequestCards({ navigator, inbox, kernelId, installationId, roomId }: {
  readonly navigator: Navigator
  readonly inbox: readonly InboxEntry[] | undefined
  readonly kernelId: KernelId
  readonly installationId: string
  readonly roomId: string | null
}) {
  const [notices, setNotices] = useState<readonly OfferNotice[]>([])
  const keep = useMemo(() => (notice: OfferNotice) => setNotices(keepNotice(notice)), [])
  const requests = appRequestsOf(inbox, kernelId, installationId, roomId)
  if (!requests.length && !notices.length) return null
  return (
    <div className="app-view-requests" data-app-requests={installationId}>
      {requests.map(entry => <AppRequestCard key={entry.key} navigator={navigator} entry={entry} keep={keep} />)}
      <OfferNotices notices={notices} onDismiss={id => setNotices(current => current.filter(item => item.id !== id))} copy={text => { void window.navigator.clipboard?.writeText(text) }} />
    </div>
  )
})
