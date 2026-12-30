// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type ReactNode } from "react"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import { isStoppedWork, sudoCardContent, type RoomInteraction } from "@chariox/terminal-domain"
import { appInstallNoticeSummary } from "@chariox/terminal-domain/passkeys/app-install"
import { ActionControl } from "../action-control.js"
import type { InteractionActions } from "../interaction-stripes.js"
import { AppConfirmationSummary } from "../app-confirmation-card.js"
import { cardText, ChooseFilesButton, InlineReply, replyWord, sentWords, type InteractionCardRenderContext } from "../interaction-cards.js"
import { formatLocaleDateTime } from "../locale-format.js"
import { formatRecentTimestamp } from "../recent-timestamp.js"
import { compactCardActionLabel, splitCardActions, type CardActionItem } from "./card-actions.js"
import { asksForCommand, parseCommandApproval } from "./command-approval.js"
import { PaneCode } from "../pane-content.js"
import { ScrollableMessage } from "./scrollable-message.js"

interface CenterCardButton extends CardActionItem {
  readonly renderRow: () => ReactNode
  readonly renderMenu: (close: () => void) => ReactNode
}

export interface CenterInteractionCardProps {
  readonly origin?: ReactNode
  readonly roomName?: string
  readonly machineName?: string
  readonly held: boolean
  readonly actions: InteractionActions
  readonly menu: (interaction: RoomInteraction, overflowActions?: readonly ((close: () => void) => ReactNode)[]) => ReactNode
  /** A call banner supplies its own summary in place of the generic heading and Read button. */
  readonly summary?: ReactNode
  /** Choices that stay in their place but cannot be taken now; the card says why. */
  readonly unavailableChoices?: readonly string[]
  /** When true, choices styled as "danger" render with the shared solid .button-danger style (used by call banners). */
  readonly useDangerButton?: boolean
  /** When true, the primary choice renders with the shared solid green .button-success style (used by incoming call banners). */
  readonly useSuccessButton?: boolean
  /** Optional footer slot rendered below the action row (e.g. call banner guidance prompt line). */
  readonly footer?: ReactNode
  /** Store catalog title for an App install card so card and notification match one name. */
  readonly appDisplayName?: string | null
}

const kindHeading = (interaction: RoomInteraction) =>
  isStoppedWork(interaction) ? "Work stopped"
    : interaction.cardType === "incoming_call" ? "Incoming call"
      : interaction.cardType === "kernel_access_grant" ? "Machine access request"
        : interaction.kind === "permission" ? "Approval needed"
          : "Question"

const joined = (title: string, message: string) => `${title}${/[?.!]$/.test(title) ? " " : ": "}${message}`

const leadingChoice = (interaction: RoomInteraction) =>
  (interaction.choices.find(choice => choice.style === "primary")
    ?? (interaction.kind === "permission" || interaction.payment ? interaction.choices.find(choice => choice.style !== "danger") : undefined))?.id

/** Tiled card presentation used in the Notification center (one-row buttons, zero red, lazy-loaded). */
export function renderCenterInteractionCard(ctx: InteractionCardRenderContext, props: CenterInteractionCardProps): ReactNode {
  const { interaction, failed, now, pending } = ctx
  const { origin, roomName, machineName, held, actions, menu, summary, unavailableChoices, useDangerButton = false, useSuccessButton = false, footer, appDisplayName } = props
  const unlock = Boolean(interaction.customChoice?.secret && interaction.choices.some(choice => choice.unlock !== null))
  const tabId = interaction.browserTabId ?? interaction.browserRegion?.tab_id
  const confirming = interaction.appConfirmation
  const appInstallNotice = interaction.appInstall ? appInstallNoticeSummary(interaction.appInstall, appDisplayName) : null
  const sudo = (interaction.cardType === "sudo_task_approval" || interaction.sudoRequest)
    ? sudoCardContent({ title: interaction.title, message: interaction.message, sudoRequest: interaction.sudoRequest, sessionAlias: roomName })
    : null
  const asker = "An agent"
  const confirmTitle = interaction.title
  const trimmedTitle = (interaction.title ?? "").trim()
  const trimmedMessage = (interaction.message ?? "").trim()
  const label = confirming ? confirmTitle : appInstallNotice ? appInstallNotice.heading : interaction.payment ? `${asker} wants to pay` : sudo ? sudo.title : (trimmedTitle || kindHeading(interaction))
  // Words to be sent are someone's own text: they are shown as written, never read as a command to approve.
  const quoted = sentWords(interaction)
  const forCommand = interaction.kind === "permission" && quoted === null && !confirming && !appInstallNotice && !interaction.payment && !sudo && asksForCommand(trimmedMessage)
  const commandApproval = forCommand ? parseCommandApproval(trimmedMessage) : null
  const cardHeading = confirming
    ? confirmTitle
    : appInstallNotice
      ? appInstallNotice.heading
      : interaction.payment
        ? `${asker} wants to pay`
        : trimmedTitle || kindHeading(interaction)
  const cardMessage = confirming
    ? null
    : appInstallNotice
      ? (appInstallNotice.summary && appInstallNotice.summary !== appInstallNotice.heading ? appInstallNotice.summary : null)
      : interaction.payment
        ? `At ${interaction.payment.origin.replace(/^https:\/\//, "")}`
        : commandApproval
          ? null
          : quoted !== null ? quoted
          : trimmedTitle
            ? (trimmedMessage && trimmedMessage !== trimmedTitle ? trimmedMessage : null)
            : (cardText(interaction).trim() || null)
  const sudoLabels = sudo && !origin ? [roomName ?? (machineName !== undefined ? sudo.room : null), machineName].filter((value): value is string => Boolean(value)) : []
  const time = formatRecentTimestamp(interaction.requestedAtMs, now)
  const visibleChoices = interaction.choices.filter(choice => (!unlock || choice.unlock === null) && !(choice.id === "choose_files" && interaction.filePick && actions.grantFiles) && !(choice.id === "files" && interaction.fileRequest))
  const leading = leadingChoice(interaction)

  const buttons: CenterCardButton[] = []
  if (interaction.kind === "choice" && !unlock && tabId && actions.showPage) {
    const disabled = !!interaction.browserRoom && (actions.browser?.room?.roomId !== interaction.browserRoom.session_id || !actions.browser?.host.openRoom)
    const runShowPage = () => actions.showPage!(tabId, interaction.browserRegion?.tab_id === tabId ? { interactionId: interaction.id, generation: interaction.browserRegion.generation } : undefined)
    buttons.push({
      id: "show-page",
      label: "Show page",
      primary: false,
      renderRow: () => <ActionControl key="show-page" action="browser.tab_show"><button type="button" className="work-icon-action work-choice" data-action="show-page" disabled={disabled} onClick={runShowPage}>Show page</button></ActionControl>,
      renderMenu: close => <ActionControl key="show-page" action="browser.tab_show"><button type="button" role="menuitem" className="agent-option-choice" data-action="show-page" disabled={disabled} onClick={() => { close(); runShowPage() }}>Show page</button></ActionControl>,
    })
  }
  for (const choice of visibleChoices) {
    const displayLabel = compactCardActionLabel(choice.label)
    const isPrimary = choice.id === leading
    const isDanger = useDangerButton && choice.style === "danger"
    const isSuccess = useSuccessButton && isPrimary && !isDanger
    const disabled = held || pending || unavailableChoices?.includes(choice.id)
    buttons.push({
      id: choice.id,
      label: displayLabel,
      primary: isPrimary,
      refusal: choice.style === "danger" || choice.id === "cancel",
      renderRow: () => (
        <ActionControl key={choice.id} action="interaction.answer"><button
         
          type="button"
          className={isDanger ? "button-danger" : isSuccess ? "button-success" : `work-icon-action work-choice${isPrimary ? " primary" : ""}`}
          data-solid={isDanger || isSuccess ? "true" : undefined}
          data-choice-id={choice.id}
          title={choice.description && choice.description !== displayLabel ? choice.description : displayLabel !== choice.label ? choice.label : undefined}
          aria-label={displayLabel !== choice.label ? choice.label : undefined}
          aria-description={choice.description}
          disabled={disabled}
          onClick={() => ctx.onSend(choice)}
        >
          {displayLabel}
        </button></ActionControl>
      ),
      renderMenu: close => <ActionControl key={`choice:${choice.id}`} action="interaction.answer"><button type="button" role="menuitem" className="agent-option-choice" data-choice-id={choice.id} disabled={disabled} onClick={() => { close(); ctx.onSend(choice) }}>{choice.label}</button></ActionControl>,
    })
  }
  if (!unlock && !confirming && visibleChoices.length === 0) {
    const disabled = held || pending
    const dismissLabel = runtimeCardCopy.Question.dismiss_label
    buttons.push({
      id: "cancel",
      label: dismissLabel,
      primary: false,
      renderRow: () => <button key="cancel" type="button" className="work-icon-action work-choice" data-choice-id="cancel" disabled={disabled} onClick={() => ctx.onSend({ id: "cancel" })}>{dismissLabel}</button>,
      renderMenu: close => <button key="choice:cancel" type="button" role="menuitem" className="agent-option-choice" data-choice-id="cancel" disabled={disabled} onClick={() => { close(); ctx.onSend({ id: "cancel" }) }}>{dismissLabel}</button>,
    })
  }
  if (interaction.customChoice && (unlock || interaction.customChoice.secret)) {
    const text = unlock ? "Unlock" : interaction.customChoice.label
    const isPrimary = !unlock && leading === undefined
    const disabled = held || pending
    buttons.push({
      id: "reply-interaction",
      label: text,
      primary: isPrimary,
      renderRow: () => <ActionControl key="reply-interaction" action="interaction.answer"><button type="button" className={`work-icon-action work-choice${isPrimary ? " primary" : ""}`} data-action="reply-interaction" title={interaction.customChoice!.description && interaction.customChoice!.description !== text ? interaction.customChoice!.description : undefined} aria-description={interaction.customChoice!.description} disabled={disabled} onClick={ctx.onRead}>{text}</button></ActionControl>,
      renderMenu: close => <ActionControl key="reply-interaction" action="interaction.answer"><button type="button" role="menuitem" className="agent-option-choice" data-action="reply-interaction" disabled={disabled} onClick={() => { close(); ctx.onRead() }}>{text}</button></ActionControl>,
    })
  }
  const split = splitCardActions(buttons)
  // A card with its own summary draws no menu: every button stays in the row.
  const { row, overflow } = summary ? { row: [...split.row, ...split.overflow], overflow: [] } : split
  const hasInlineReply = Boolean(interaction.customChoice && !unlock && !interaction.customChoice.secret)
  const hasChooseFiles = Boolean((interaction.filePick && actions.grantFiles) || interaction.fileRequest)
  const hasFooter = hasInlineReply || hasChooseFiles || row.length > 0 || Boolean(footer)
  return (
    <article key={interaction.id} className="center-card" data-interaction-id={interaction.id} data-interaction-level={interaction.level} data-vault-unlock-card={unlock ? true : undefined} data-vault-payment-card={interaction.payment ? true : undefined} data-app-confirmation-card={confirming ? true : undefined} data-command-approval-card={forCommand ? true : undefined} data-has-inline-reply={hasInlineReply ? true : undefined} aria-label={label} aria-busy={pending}>
      {summary ?? <>
        <div className="center-card-head">
          <div className="center-card-top" data-has-origin-badge={origin ? "true" : undefined}>
            <span className="center-card-kind">
              {origin ? <span className="center-origin">{origin}</span> : null}
            </span>
            <span className="center-card-meta">
              {time ? <time className="work-countdown center-card-time" title={`Asked ${formatLocaleDateTime(interaction.requestedAtMs)}`}>{time}</time> : null}
              {menu(interaction, overflow.map(item => item.renderMenu))}
            </span>
          </div>
          {sudo && sudoLabels.length > 0 ? <div className="center-card-labels" data-sudo-labels>{sudoLabels.map(value => <small key={value} className="center-card-label">{value}</small>)}</div> : null}
        </div>
        {sudo ? <>
          <ActionControl action="interaction.answer"><button type="button" className="center-card-body center-card-title center-card-sudo-body" data-action="read-interaction" aria-label={`${sudo.title}${sudo.request ? `. ${sudo.request}` : ""}. Read it`} onClick={ctx.onRead}>
            <strong className="center-card-sudo-title" data-sudo-title>{sudo.title}</strong>
          </button></ActionControl>
          <ScrollableMessage contentKey={`${failed ?? ""}|${sudo.request ?? ""}|${sudo.policy ?? ""}|${sudo.fullTask ?? ""}`}>
            {failed ? <span role="alert" className="center-card-note">{failed}</span>
              : sudo.request ? <span className="center-card-sudo-request" data-sudo-request>{sudo.request}</span> : null}
            {sudo.policy || sudo.fullTask ? (
              <details className="center-card-details" data-sudo-details>
                <summary>Details</summary>
                {sudo.policy ? <p className="center-card-details-policy" data-sudo-policy>{sudo.policy}</p> : null}
                {sudo.fullTask ? <pre className="center-card-details-task">{sudo.fullTask}</pre> : null}
              </details>
            ) : null}
          </ScrollableMessage>
        </> : <>
          <ActionControl action="interaction.answer"><button type="button" className="center-card-body center-card-title" data-action="read-interaction" aria-label={`${cardMessage ? joined(cardHeading, cardMessage) : commandApproval ? joined(cardHeading, commandApproval.command) : cardHeading}. Read it`} onClick={ctx.onRead}>
            <span>{cardHeading}</span>
          </button></ActionControl>
          <ScrollableMessage contentKey={failed ?? (confirming ? interaction.id : commandApproval ? `${commandApproval.command}|${commandApproval.folder ?? ""}|${commandApproval.reason ?? ""}|${commandApproval.extra ?? ""}` : cardMessage)}>
            {failed ? <span role="alert" className="center-card-note">{failed}</span>
              : confirming ? <AppConfirmationSummary confirmation={confirming} className="center-card-preview" />
                : commandApproval ? (
                  <div className="center-card-command-approval" data-command-approval="true">
                    <div className="center-card-command" data-approval-command>
                      <PaneCode text={commandApproval.command} language="sh" limit={Number.POSITIVE_INFINITY} bare />
                    </div>
                    {commandApproval.folder ? <div className="center-card-approval-meta" data-approval-folder><span className="center-card-approval-label">Folder</span><span className="center-card-approval-value">{commandApproval.folder}</span></div> : null}
                    {commandApproval.reason ? <div className="center-card-approval-meta" data-approval-reason><span className="center-card-approval-label">Reason</span><span className="center-card-approval-value">{commandApproval.reason}</span></div> : null}
                    {commandApproval.extra ? <span className="center-card-note">{commandApproval.extra}</span> : null}
                  </div>
                )
                  : cardMessage ? (quoted !== null ? <blockquote className="card-quote">{cardMessage}</blockquote> : <span className="center-card-note">{cardMessage}</span>)
                    : null}
          </ScrollableMessage>
        </>}
      </>}
      {summary ? (hasFooter ? <div className="center-card-foot">
        {hasInlineReply ? <InlineReply key={interaction.id} custom={interaction.customChoice!} word={replyWord(interaction)} primary={leading === undefined} disabled={held || pending} className="center-card-reply" onSend={reply => ctx.onSend({ id: interaction.customChoice!.id }, reply)} /> : null}
        {hasChooseFiles || row.length > 0 ? <div className="center-card-actions">
          {hasChooseFiles ? <ChooseFilesButton disabled={held || pending} multiple={interaction.fileRequest ? interaction.fileRequest.multiple : true} accept={interaction.fileRequest?.accept} onChosen={ctx.onChooseFiles} /> : null}
          {row.map(item => item.renderRow())}
        </div> : null}
        {footer}
      </div> : null) : <div className={`center-card-foot${hasFooter ? "" : " is-empty"}`}>
        {hasInlineReply ? <InlineReply key={interaction.id} custom={interaction.customChoice!} word={replyWord(interaction)} primary={leading === undefined} disabled={held || pending} className="center-card-reply" onSend={reply => ctx.onSend({ id: interaction.customChoice!.id }, reply)} /> : null}
        {hasChooseFiles || row.length > 0 ? <div className="center-card-actions">
          {hasChooseFiles ? <ChooseFilesButton disabled={held || pending} multiple={interaction.fileRequest ? interaction.fileRequest.multiple : true} accept={interaction.fileRequest?.accept} onChosen={ctx.onChooseFiles} /> : null}
          {row.map(item => item.renderRow())}
        </div> : null}
        {footer}
      </div>}
    </article>
  )
}

export interface CenterCallBannerAction {
  readonly id: string
  readonly label: string
  readonly tone: "primary" | "secondary" | "danger"
  readonly disabled?: boolean
  readonly busy?: boolean
  readonly onClick: () => void
}

export interface CenterCallBannerProps {
  readonly kind: string
  readonly origin?: string
  readonly requestedAtMs: number
  readonly now: number
  readonly ariaLabel: string
  readonly pending?: boolean
  readonly body: ReactNode
  readonly actions: readonly CenterCallBannerAction[]
  readonly footer?: ReactNode
}

/** Shared Notification Centre banner presentation for live non-interaction call status (e.g. Agent call / On call). */
export const CenterCallBanner = memo(function CenterCallBanner({
  kind,
  origin,
  requestedAtMs,
  now,
  ariaLabel,
  pending = false,
  body,
  actions,
  footer,
}: CenterCallBannerProps): ReactNode {
  const time = formatRecentTimestamp(requestedAtMs, now)
  const hasFooter = actions.length > 0 || Boolean(footer)
  return (
    <article className="center-card" aria-label={ariaLabel} aria-busy={pending}>
      <div className="center-card-head">
        <div className="center-card-top">
          <span className="center-card-kind"><span className="work-kind">{kind}</span></span>
          <span className="center-card-meta">
            {time ? <time className="work-countdown center-card-time" title={`Started ${formatLocaleDateTime(requestedAtMs)}`}>{time}</time> : null}
          </span>
        </div>
        {origin ? <span className="center-origin">{origin}</span> : null}
      </div>
      <div className="center-card-body">
        {body}
      </div>
      {hasFooter ? <div className="center-card-foot">
        {actions.length > 0 ? <div className="center-card-actions">
          {actions.map(action => {
            const isDanger = action.tone === "danger"
            const isPrimary = action.tone === "primary"
            return (
              <button
                key={action.id}
                type="button"
                className={isDanger ? "button-danger" : `work-icon-action work-choice${isPrimary ? " primary" : ""}`}
                data-solid={isDanger ? "true" : undefined}
                data-choice-id={action.id}
                aria-busy={action.busy || undefined}
                disabled={pending || action.disabled}
                onClick={action.onClick}
              >
                {action.label}
              </button>
            )
          })}
        </div> : null}
        {footer}
      </div> : null}
    </article>
  )
})
