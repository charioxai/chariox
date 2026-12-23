// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type ReactNode } from "react"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import { isStoppedWork, sudoCardContent, type RoomInteraction } from "@chariox/terminal-domain"
import { ActionControl } from "../action-control.js"
import type { InteractionActions } from "../interaction-stripes.js"
import { AppConfirmationPreviewRows, appConfirmationTitle, hasInlineAppConfirmationPreview, isAppConfirmationCancelChoice } from "../app-confirmation-card.js"
import { cardText, ChooseFilesButton, InlineReply, type InteractionCardRenderContext } from "../interaction-cards.js"
import { formatLocaleDateTime } from "../locale-format.js"
import { formatRecentTimestamp } from "../recent-timestamp.js"
import { compactCardActionLabel, splitCardActions, type CardActionItem } from "./card-actions.js"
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
  /** When true, choices styled as "danger" render with the shared solid .button-danger style (used by call banners). */
  readonly useDangerButton?: boolean
  /** When true, the primary choice renders with the shared solid green .button-success style (used by incoming call banners). */
  readonly useSuccessButton?: boolean
  /** Optional footer slot rendered below the action row (e.g. call banner guidance prompt line). */
  readonly footer?: ReactNode
}

const kindHeading = (interaction: RoomInteraction) =>
  isStoppedWork(interaction) ? "Work stopped"
    : interaction.cardType === "incoming_call" ? "Incoming call"
      : interaction.cardType === "kernel_access_grant" ? "Machine access request"
        : interaction.kind === "permission" ? "Approval needed"
          : "Question"

const joined = (title: string, message: string) => `${title}${/[?.!]$/.test(title) ? " " : ": "}${message}`

export interface ParsedCommandApproval {
  readonly command: string
  readonly folder: string | null
  readonly reason: string | null
  readonly extra: string | null
}

/**
 * Extracts command, working folder, and reason from provider command-approval bodies
 * (Codex `Approve command execution?\n\n<cmd>\n\ncwd: ...\n\nreason: ...`,
 * OpenCode `command: ...\n\ncwd: ...\n\nreason: ...`, and generic `Command:\n<cmd>`).
 */
export function parseCommandApproval(message: string): ParsedCommandApproval | null {
  const trimmed = message.trim()
  if (!trimmed) return null

  const blocks = trimmed.split(/\n{2,}/).map(block => block.trim()).filter(Boolean)
  let command: string | null = null
  let folder: string | null = null
  let reason: string | null = null
  const extra: string[] = []

  const consumeFieldLines = (block: string): boolean => {
    const lines = block.split("\n")
    let matched = false
    const leftover: string[] = []
    for (const rawLine of lines) {
      const line = rawLine.trim()
      if (!line) continue
      const cwdMatch = /^(?:cwd|working directory|folder|directory):\s*(.+)$/i.exec(line)
      if (cwdMatch && folder === null) {
        folder = cwdMatch[1]!.trim()
        matched = true
        continue
      }
      const reasonMatch = /^reason:\s*(.+)$/i.exec(line)
      if (reasonMatch && reason === null) {
        reason = reasonMatch[1]!.trim()
        matched = true
        continue
      }
      const cmdLineMatch = /^command:\s*(.+)$/i.exec(line)
      if (cmdLineMatch && command === null) {
        command = cmdLineMatch[1]!.trim()
        matched = true
        continue
      }
      leftover.push(rawLine)
    }
    if (matched) {
      if (leftover.length > 0) extra.push(leftover.join("\n").trim())
      return true
    }
    return false
  }

  const isCommandStopLine = (line: string) =>
    /^(?:cwd|working directory|folder|directory|reason|patterns|parsed):/i.test(line.trim()) ||
    /^allow for this session grants:/i.test(line.trim())
  const isCommandStopBlock = (block: string) => isCommandStopLine(block.split("\n")[0] ?? "")

  const consumeCommandText = (raw: string): { text: string; stopped: boolean } => {
    const cmdLines: string[] = []
    const trailingLines: string[] = []
    let stopped = false
    for (const line of raw.split("\n")) {
      if (!stopped && isCommandStopLine(line)) stopped = true
      if (stopped) trailingLines.push(line)
      else cmdLines.push(line)
    }
    if (trailingLines.length > 0) {
      const trailing = trailingLines.join("\n").trim()
      if (trailing && !consumeFieldLines(trailing)) extra.push(trailing)
    }
    return { text: cmdLines.join("\n").trim(), stopped }
  }

  // Pattern 1: Codex "Approve command execution?\n\n<command>..."
  if (/^approve command execution\??$/i.test(blocks[0] ?? "") && blocks.length >= 2) {
    const first = consumeCommandText(blocks[1]!)
    const cmdBlocks: string[] = first.text ? [first.text] : []
    let i = 2
    let stopped = first.stopped
    while (!stopped && i < blocks.length && !isCommandStopBlock(blocks[i]!)) {
      const part = consumeCommandText(blocks[i]!)
      if (part.text) cmdBlocks.push(part.text)
      stopped = part.stopped
      i += 1
    }
    command = cmdBlocks.join("\n\n") || null
    for (; i < blocks.length; i++) {
      if (!consumeFieldLines(blocks[i]!)) extra.push(blocks[i]!)
    }
  } else {
    // Pattern 2: OpenCode "command: <cmd>", watched-process "Command: ...", or "Command:\n<command>"
    for (let i = 0; i < blocks.length; i++) {
      const block = blocks[i]!
      const cmdBlock = /^command:\s*([\s\S]*)$/i.exec(block)
      if (cmdBlock && command === null) {
        const cmdBlocks: string[] = []
        const first = consumeCommandText(cmdBlock[1]!)
        let stopped = first.stopped
        if (first.text) cmdBlocks.push(first.text)
        else if (!stopped && i + 1 < blocks.length && !isCommandStopBlock(blocks[i + 1]!)) {
          const next = consumeCommandText(blocks[++i]!)
          if (next.text) cmdBlocks.push(next.text)
          stopped = next.stopped
        }
        while (!stopped && i + 1 < blocks.length && !isCommandStopBlock(blocks[i + 1]!)) {
          const next = consumeCommandText(blocks[++i]!)
          if (next.text) cmdBlocks.push(next.text)
          stopped = next.stopped
        }
        command = cmdBlocks.join("\n\n") || null
        continue
      }
      if (!consumeFieldLines(block)) extra.push(block)
    }
  }

  if (!command) return null
  return {
    command,
    folder,
    reason,
    extra: extra.length > 0 ? extra.join("\n\n") : null,
  }
}

const leadingChoice = (interaction: RoomInteraction) =>
  (interaction.choices.find(choice => choice.style === "primary")
    ?? (interaction.kind === "permission" || interaction.payment ? interaction.choices.find(choice => choice.style !== "danger") : undefined))?.id

/** Tiled card presentation used in the Notification center (one-row buttons, zero red, lazy-loaded). */
export function renderCenterInteractionCard(ctx: InteractionCardRenderContext, props: CenterInteractionCardProps): ReactNode {
  const { interaction, failed, now, pending } = ctx
  const { origin, roomName, machineName, held, actions, menu, summary, useDangerButton = false, useSuccessButton = false, footer } = props
  const unlock = Boolean(interaction.customChoice?.secret && interaction.choices.some(choice => choice.unlock !== null))
  const tabId = interaction.browserTabId ?? interaction.browserRegion?.tab_id
  const confirming = interaction.appConfirmation
  const sudo = (interaction.cardType === "sudo_task_approval" || interaction.sudoRequest)
    ? sudoCardContent({ title: interaction.title, message: interaction.message, sudoRequest: interaction.sudoRequest, sessionAlias: roomName })
    : null
  const inlineConfirm = hasInlineAppConfirmationPreview(interaction)
  const asker = "An agent"
  const confirmTitle = confirming ? appConfirmationTitle(interaction, asker) : ""
  const trimmedTitle = (interaction.title ?? "").trim()
  const trimmedMessage = (interaction.message ?? "").trim()
  const label = confirming ? confirmTitle : interaction.payment ? `${asker} wants to pay` : sudo ? sudo.title : (trimmedTitle || kindHeading(interaction))
  const commandApproval = interaction.kind === "permission" && !confirming && !interaction.payment && !sudo ? parseCommandApproval(trimmedMessage) : null
  const cardHeading = confirming
    ? confirmTitle
    : interaction.payment
      ? `${asker} wants to pay`
      : trimmedTitle || kindHeading(interaction)
  const cardMessage = confirming
    ? (inlineConfirm ? null : (trimmedMessage && trimmedMessage !== confirmTitle ? trimmedMessage : null))
    : interaction.payment
      ? `At ${interaction.payment.origin.replace(/^https:\/\//, "")}`
      : commandApproval
        ? null
        : trimmedTitle
          ? (trimmedMessage && trimmedMessage !== trimmedTitle ? trimmedMessage : null)
          : (cardText(interaction).trim() || null)
  const sudoLabels = sudo && !origin ? [roomName ?? (machineName !== undefined ? sudo.room : null), machineName].filter((value): value is string => Boolean(value)) : []
  const time = formatRecentTimestamp(interaction.requestedAtMs, now)
  const visibleChoices = interaction.choices.filter(choice => (!unlock || choice.unlock === null) && (!confirming || inlineConfirm || isAppConfirmationCancelChoice(choice)) && !(choice.id === "choose_files" && interaction.filePick && actions.grantFiles))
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
  if (confirming && !inlineConfirm) {
    buttons.push({
      id: "review-interaction",
      label: "Review",
      primary: false,
      renderRow: () => <ActionControl key="review-interaction" action="interaction.answer"><button type="button" className="work-icon-action work-choice" data-action="review-interaction" onClick={ctx.onRead}>Review</button></ActionControl>,
      renderMenu: close => <ActionControl key="review-interaction" action="interaction.answer"><button type="button" role="menuitem" className="agent-option-choice" data-action="review-interaction" onClick={() => { close(); ctx.onRead() }}>Review</button></ActionControl>,
    })
  }
  for (const choice of visibleChoices) {
    const displayLabel = compactCardActionLabel(choice.label)
    const isPrimary = choice.id === leading
    const isDanger = useDangerButton && choice.style === "danger"
    const isSuccess = useSuccessButton && isPrimary && !isDanger
    const disabled = held || pending
    buttons.push({
      id: choice.id,
      label: displayLabel,
      primary: isPrimary,
      refusal: choice.style === "danger" || isAppConfirmationCancelChoice(choice),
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
  const { row, overflow } = splitCardActions(buttons)
  const hasInlineReply = Boolean(interaction.customChoice && !unlock && !interaction.customChoice.secret)
  const hasChooseFiles = Boolean(interaction.filePick && actions.grantFiles)
  const hasFooter = hasInlineReply || hasChooseFiles || row.length > 0 || Boolean(footer)
  return (
    <article key={interaction.id} className="center-card" data-interaction-id={interaction.id} data-interaction-level={interaction.level} data-vault-unlock-card={unlock ? true : undefined} data-vault-payment-card={interaction.payment ? true : undefined} data-app-confirmation-card={confirming ? true : undefined} data-command-approval-card={commandApproval ? true : undefined} aria-label={label} aria-busy={pending}>
      {summary ?? <>
        <div className="center-card-head">
          <div className="center-card-top">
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
          <ScrollableMessage contentKey={failed ?? (inlineConfirm ? interaction.id : commandApproval ? `${commandApproval.command}|${commandApproval.folder ?? ""}|${commandApproval.reason ?? ""}|${commandApproval.extra ?? ""}` : cardMessage)}>
            {failed ? <span role="alert" className="center-card-note">{failed}</span>
              : inlineConfirm ? <AppConfirmationPreviewRows preview={confirming!.preview!} className="center-card-preview" />
                : commandApproval ? (
                  <div className="center-card-command-approval" data-command-approval="true">
                    <pre className="center-card-command" data-approval-command>{commandApproval.command}</pre>
                    {commandApproval.folder ? <div className="center-card-approval-meta" data-approval-folder><span className="center-card-approval-label">Folder</span><span className="center-card-approval-value">{commandApproval.folder}</span></div> : null}
                    {commandApproval.reason ? <div className="center-card-approval-meta" data-approval-reason><span className="center-card-approval-label">Reason</span><span className="center-card-approval-value">{commandApproval.reason}</span></div> : null}
                    {commandApproval.extra ? <span className="center-card-note">{commandApproval.extra}</span> : null}
                  </div>
                )
                  : cardMessage ? <span className="center-card-note">{cardMessage}</span>
                    : null}
          </ScrollableMessage>
        </>}
      </>}
      {summary ? (hasFooter ? <div className="center-card-foot">
        {hasInlineReply ? <InlineReply key={interaction.id} custom={interaction.customChoice!} primary={leading === undefined} disabled={held || pending} className="center-card-reply" onSend={reply => ctx.onSend({ id: interaction.customChoice!.id }, reply)} /> : null}
        {hasChooseFiles || row.length > 0 ? <div className="center-card-actions">
          {hasChooseFiles ? <ChooseFilesButton disabled={held || pending} onChosen={ctx.onChooseFiles} /> : null}
          {row.map(item => item.renderRow())}
        </div> : null}
        {footer}
      </div> : null) : <div className={`center-card-foot${hasFooter ? "" : " is-empty"}`}>
        {hasInlineReply ? <InlineReply key={interaction.id} custom={interaction.customChoice!} primary={leading === undefined} disabled={held || pending} className="center-card-reply" onSend={reply => ctx.onSend({ id: interaction.customChoice!.id }, reply)} /> : null}
        {hasChooseFiles || row.length > 0 ? <div className="center-card-actions">
          {hasChooseFiles ? <ChooseFilesButton disabled={held || pending} onChosen={ctx.onChooseFiles} /> : null}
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
