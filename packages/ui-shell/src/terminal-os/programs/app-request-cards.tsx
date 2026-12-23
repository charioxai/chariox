// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What an App asks of the person (files, a folder, a link, a text to copy, a file to save), on its own window: the cards of the machine's Inbox.
// They lie over the App's page, which never moves for them; on the phone each is a sheet, one after the other.
import { customReplyProblem, grantAppFiles, takeAppFile, takeAppHostAction, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { memo, useContext, useMemo, useState } from "react"
import { ActionControl } from "../action-control.js"
import type { OfferNotice } from "../app-offers.js"
import { appRequestsOf } from "../app-requests.js"
import { answerInboxCard } from "../data/use-inbox-answer.js"
import type { InboxEntry } from "../data/use-person-inbox.js"
import { ChooseFilesButton, InteractionCards, type InteractionCardRenderContext } from "../interaction-cards.js"
import type { InteractionActions } from "../interaction-stripes.js"
import { keepNotice, offerActions } from "../offer-actions.js"
import { OfferNotices } from "../offer-notices.js"
import { Overlay } from "../overlay.js"
import { cancelPhoneField } from "../phone-sheet.js"
import { KioskLinkContext } from "../shell-link.js"
import { useCompact } from "../use-compact.js"

const AppRequestSheet = memo(function AppRequestSheet({ context, onClose }: { readonly context: InteractionCardRenderContext; readonly onClose: () => void }) {
  const { interaction, failed, pending, onSend, onChooseFiles } = context
  const decline = interaction.choices.find(choice => choice.id === "decline")
  const close = () => {
    if (decline && !pending) onSend(decline)
    onClose()
  }
  // A folder is named by its path on the machine: the one answer that is typed.
  const [reply, setReply] = useState(""), custom = interaction.customChoice
  const unready = custom !== null && (reply.trim().length === 0 || customReplyProblem(custom, reply) !== null)
  const choices = interaction.choices.filter(choice => !(choice.id === "choose_files" && interaction.filePick))
  return (
    <Overlay label={interaction.title || interaction.message} className="app-popup short-sheet" layer="app-popup-layer" deferFocus="after-transition" onClose={close}>
      <div className="app-popup-body" data-interaction-detail={interaction.id}>
        {interaction.title ? <strong>{interaction.title}</strong> : null}
        <p className="interaction-message">{interaction.message}</p>
        {custom ? <label className="work-editor-field"><span>{custom.description || custom.label}</span>
          <input className="ui-input" type="text" data-dictation-own="" autoComplete="off" autoCapitalize="none" spellCheck={false} value={reply} placeholder={custom.placeholder} disabled={pending} onInput={event => setReply(event.currentTarget.value)} onKeyDown={event => { if (cancelPhoneField(event, () => setReply(""))) return; if (event.key === "Enter" && !event.nativeEvent.isComposing && !unready && !pending) { event.preventDefault(); onSend({ id: custom.id }, reply) } }} />
        </label> : null}
        {failed ? <p role="alert">{failed}</p> : null}
        <div className="dialog-actions">
          {choices.filter(choice => choice.style !== "primary").map(choice => <ActionControl key={choice.id} action="interaction.answer"><button type="button" className="button-secondary" data-autofocus data-choice-id={choice.id} disabled={pending} onClick={() => onSend(choice)}>{choice.label}</button></ActionControl>)}
          {interaction.filePick ? <ChooseFilesButton compact={false} disabled={pending} onChosen={onChooseFiles} /> : null}
          {choices.filter(choice => choice.style === "primary").map(choice => <ActionControl key={choice.id} action="interaction.answer"><button type="button" className="button-inverted" data-choice-id={choice.id} disabled={pending} onClick={() => onSend(choice)}>{choice.label}</button></ActionControl>)}
          {custom ? <ActionControl action="interaction.answer"><button type="button" className="button-inverted" data-choice-id={custom.id} disabled={pending || unready} onClick={() => onSend({ id: custom.id }, reply)}>{custom.label}</button></ActionControl> : null}
        </div>
      </div>
    </Overlay>
  )
})

const AppRequestCard = memo(function AppRequestCard({ navigator, entry, phone, keep, putAside }: { readonly navigator: Navigator; readonly entry: InboxEntry; readonly phone: boolean; readonly keep: (notice: OfferNotice) => void; readonly putAside: (key: string) => void }) {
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
  return card.kind === "needs_you" ? <InteractionCards roomId={card.roomId} interactions={[card.interaction]} actions={actions} {...(phone ? { renderCard: context => <AppRequestSheet key={entry.key} context={context} onClose={() => putAside(entry.key)} /> } : {})} /> : null
})

export const AppRequestCards = memo(function AppRequestCards({ navigator, inbox, kernelId, installationId, roomId, visible }: {
  readonly navigator: Navigator
  readonly inbox: readonly InboxEntry[] | undefined
  readonly kernelId: KernelId
  readonly installationId: string
  readonly roomId: string | null
  /** The person sees this window. A sheet leaves the window for the whole screen, so a kept window behind another must not raise one. */
  readonly visible: boolean
}) {
  const [notices, setNotices] = useState<readonly OfferNotice[]>([])
  const keep = useMemo(() => (notice: OfferNotice) => setNotices(keepNotice(notice)), [])
  // Closing a sheet declines: an App asks one thing at a time, so a request left open would hold back its next one unseen.
  const [aside, setAside] = useState<ReadonlySet<string>>(() => new Set())
  const putAside = useMemo(() => (key: string) => setAside(keys => new Set([...keys, key])), [])
  const phone = useCompact()
  const open = appRequestsOf(inbox, kernelId, installationId, roomId)
  const requests = phone ? (visible ? open : []).filter(entry => !aside.has(entry.key)).slice(0, 1) : open
  if (!requests.length && !notices.length) return null
  const cards = requests.map(entry => <AppRequestCard key={entry.key} navigator={navigator} entry={entry} phone={phone} keep={keep} putAside={putAside} />)
  return (
    <>
      {phone ? cards : null}
      {phone && !notices.length ? null : (
        <div className="app-view-requests" data-app-requests={installationId}>
          {phone ? null : cards}
          <OfferNotices notices={notices} onDismiss={id => setNotices(current => current.filter(item => item.id !== id))} copy={text => { void window.navigator.clipboard?.writeText(text) }} />
        </div>
      )}
    </>
  )
})
