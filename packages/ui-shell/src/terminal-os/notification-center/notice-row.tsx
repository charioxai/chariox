// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ShellLink } from "../shell-link.js"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import { runtimeCardClass } from "@chariox/kernel-client/runtime-card-types"
// A for-your-information or App notification card (OSS docs/NOTIFICATION_CENTER_PLAN.md sections 5.1 & 17).
import { useRef, useState, memo, useMemo, type ReactNode } from "react"
import type { PersonInboxNotice } from "@chariox/terminal-domain"

import { formatLocaleDateTime } from "../locale-format.js"
import { useMinuteNow } from "../minute-tick.js"
import { ActionControl } from "../action-control.js"
import { Overlay } from "../overlay.js"
import { formatRecentTimestamp } from "../recent-timestamp.js"
import { useCompact } from "../use-compact.js"
import { ScrollableMessage } from "./scrollable-message.js"
import { useSettingsCommands } from "../ui-actions/settings-commands.js"

const webLink = (link: string | null): string | null => link && /^https?:\/\//i.test(link) ? link : null

function stripInternalTypePrefix(title: string): string {
  const match = /^(?:agent[_\s]+notice|notice)\s*:\s+(.+)$/i.exec(title.trim())
  return match?.[1]?.trim() ? match[1].trim() : title
}

function stripRedundantNotifiedPrefix(title: string, agentName: string | null): string {
  const trimmed = stripInternalTypePrefix(title).trim()
  const candidates = [agentName?.trim(), "An agent"].filter((value): value is string => Boolean(value))
  for (const name of candidates) {
    const prefix = `${name} notified you:`
    if (trimmed.toLowerCase().startsWith(prefix.toLowerCase())) {
      const rest = trimmed.slice(prefix.length).trim()
      if (rest) return rest
    }
  }
  return trimmed || title
}

export const NoticeRow = memo(function NoticeRow({ cardId, notice, origin, originBadge, detailOriginBadge, kindLabel, held, menu, standingAction, onOpenLink, onDismiss, onMarkRead, onAction, onOpenTarget }: {
  readonly cardId: string
  readonly notice: PersonInboxNotice
  /** Where it comes from, in the center; null for the card in its own agent pane. */
  readonly origin: string | null
  /** Optional rich origin badge (icon + name + status dot + machine) for Notification Center cards (Row 1225). */
  readonly originBadge?: ReactNode
  /** Origin badge for the opened notice detail overlay; defaults to originBadge when omitted. */
  readonly detailOriginBadge?: ReactNode
  /** Optional category label for App notices (e.g. "Mail" instead of generic "App"). */
  readonly kindLabel?: string
  readonly held: boolean
  readonly menu?: ReactNode
  /** The one press of a state that lasts; such a notice cannot be read away or dismissed, so it offers nothing else. */
  readonly standingAction?: string
  /** Dismisses the notice across clients (or marks read in the agent pane). */
  readonly onDismiss?: () => void
  /** Marks an unread notice read in the center. */
  readonly onMarkRead?: () => void
  /** Runs the notice's primary open/action target (App item, Phone, Messages, Accounts). */
  readonly onAction?: () => void
  /** Opens the originating App or Assistant directly when tapping the Notification Center card body. */
  readonly onOpenTarget?: () => void
  readonly onOpenLink: () => void
}) {
  const compact = useCompact()
  // An age reads in minutes at the finest, so a shared minute clock keeps every notice row true.
  const cardType = notice.cardType ?? ""
  const registered = runtimeCardClass(cardType) !== undefined
  const now = useMinuteNow(registered)
  const [reading, setReading] = useState(false)
  const root = useRef<HTMLElement>(null)
  useSettingsCommands(root, envelope => {
    if (envelope.command.kind !== "notificationsCard") return
    const { action, cardId: target } = envelope.command
    if (target && target !== cardId) return
    if (action === "read_detail" && notice.body) { envelope.handled = true; setReading(true); envelope.detail = { card_id: cardId, reading: true } }
    else if (action === "close_detail" && reading) { envelope.handled = true; setReading(false); envelope.detail = { card_id: cardId, reading: false } }
    else if (action === "mark_read" && onDismiss && !held) { envelope.handled = true; onDismiss(); envelope.detail = { card_id: cardId, dismissed: true } }
  })
  const sentTitle = useMemo(() => `Sent ${formatLocaleDateTime(notice.createdAtMs)}`, [notice.createdAtMs])
  if (!registered) return null
  const noisy = notice.folded > 0
  const fromKernel = notice.origin === "kernel"
  const cleanTitle = stripInternalTypePrefix(notice.title)
  const paneWords = noisy || fromKernel ? cleanTitle : `${notice.agentName ?? "An agent"} notified you: ${cleanTitle}`
  // In Notification Center, the card header already displays the source + status dot + machine, so omit the redundant "<source> notified you:" prefix.
  const centerWords = noisy || fromKernel ? cleanTitle : stripRedundantNotifiedPrefix(notice.title, notice.agentName)
  const time = formatRecentTimestamp(notice.createdAtMs, now)
  const link = webLink(notice.link)
  const paneKind = noisy ? "Repeated"
    : notice.action?.kind === "open_phone" ? "Missed call"
      : notice.action?.kind === "open_messages" ? "Message"
        : notice.action?.kind === "open_app" ? (kindLabel ?? "App")
          : notice.action?.kind === "turn_on_battery_saving" ? "Battery"
            : notice.action?.kind === "provider_sign_in" ? "Sign in"
              : "Update"
  const standing = standingAction !== undefined
  const actionLabel = standingAction ?? (notice.action?.kind === "open_phone"
    ? runtimeCardCopy.missed_call_notice_origin_app.call_back_label
    : notice.action?.label)
  // The page behind is dimmed and on the phone covered, so the opened notice says itself who sent it, from which machine, and when.
  const inCenter = origin !== null || Boolean(originBadge)
  const source = detailOriginBadge ?? originBadge ?? (origin || (fromKernel ? null : notice.agentName))
  const dismissLabel = notice.action?.kind === "turn_on_battery_saving" ? notice.action.dismissLabel : "Dismiss"
  const detail = reading && notice.body ? <Overlay label={cleanTitle} className="app-popup work-editor-popup" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={() => setReading(false)}>
    <div data-notice-detail={cardId}><div className="app-popup-body">
      <div className="notice-detail-head">
        {source ? <span className="notice-detail-source">{source}</span> : null}
        {time ? <time className="work-countdown notice-detail-time" title={sentTitle}>{time}</time> : null}
      </div>
      <h2 className="notice-detail-title">{inCenter ? centerWords : cleanTitle}</h2>
      <p className="interaction-message">{notice.body}</p>
      {compact ? null : <div className="dialog-actions"><button type="button" className="button-secondary" data-action="close-notice" onClick={() => setReading(false)}>Close</button></div>}
    </div></div>
  </Overlay> : null

  if (!inCenter) {
    return <article ref={root} className={`agent-work-item${notice.read ? "" : " unread"}`} data-notice-card={noisy ? "noisy" : ""} data-notice-card-id={cardId} aria-label={paneWords}>
      <span className="work-kind">{paneKind}</span>
      {notice.body ? <ActionControl action="notifications.card"><button type="button" className="work-copy" data-action="read-notice" data-tooltip={paneWords} data-tooltip-overflow="span" aria-label={`${paneWords}. Read it`} onClick={() => setReading(true)}><span>{paneWords}</span></button></ActionControl>
        : <span className="work-copy" data-tooltip={paneWords} data-tooltip-overflow="span"><span>{paneWords}</span></span>}
      <span className="work-actions">
        {time ? <time className="work-countdown" title={sentTitle}>{time}</time> : null}
        {link && !held ? <ShellLink className="button-secondary button-compact" data-action="open-link" href={link} target="_blank" rel="noopener noreferrer" onClick={onOpenLink}>Open link</ShellLink> : null}
        {notice.action && onAction ? <ActionControl action="settings.open"><button type="button" className="button-inverted button-compact" data-action="notice-action" disabled={held} onClick={onAction}>{actionLabel}</button></ActionControl> : null}
        {onDismiss ? <ActionControl action="notifications.card"><button type="button" className="button-secondary button-compact" data-action="dismiss-notice" disabled={held} onClick={onDismiss}>{dismissLabel}</button></ActionControl> : null}
        {menu}
      </span>
      {detail}
    </article>
  }

  const showAction = Boolean((standing || notice.action) && onAction)
  const showOpenLink = Boolean(link && !held)
  const showReadIt = Boolean(!standing && !showOpenLink && !showAction && notice.body)
  const showMarkRead = Boolean(!standing && !notice.read && (!notice.action || notice.action.kind === "sign_out_device") && onMarkRead)
  const hasFooter = showAction || showOpenLink || showReadIt || showMarkRead || Boolean(onDismiss)
  const tapOpensAction = Boolean((onOpenTarget || (showAction && notice.action?.kind !== "provider_sign_in" && notice.action?.kind !== "turn_on_battery_saving" && notice.action?.kind !== "sign_out_device")) && !held)
  const onTapBody = onOpenTarget ?? onAction

  const bodyless = !notice.body
  const bodylessNonTap = !tapOpensAction && bodyless
  return <article ref={root} className={`center-card${notice.read ? " is-read" : " unread"}`} data-notice-card={noisy ? "noisy" : ""} data-card-id={cardId} data-notice-card-id={cardId} data-body-empty={bodyless ? "true" : undefined} aria-label={centerWords}>
    <div className="center-card-head">
      <div className="center-card-top" data-has-origin-badge={originBadge ? "true" : undefined}>
        <span className="center-card-kind">
          {originBadge ? <span className="center-origin">{originBadge}</span> : origin ? <span className="center-origin">{origin}</span> : null}
        </span>
        <span className="center-card-meta">
          {time ? <time className="work-countdown center-card-time" title={sentTitle}>{time}</time> : null}
          {menu}
        </span>
      </div>
    </div>
    {bodylessNonTap ? (
      <ScrollableMessage contentKey={centerWords}>
        <span className="center-card-body center-card-note">{centerWords}</span>
      </ScrollableMessage>
    ) : (
      <>
        {tapOpensAction
          ? <ActionControl action="notifications.card"><button type="button" className="center-card-body center-card-title" data-action="open-notice-target" aria-label={centerWords} onClick={onTapBody}>
              <span>{centerWords}</span>
            </button></ActionControl>
          : <ActionControl action="notifications.card"><button type="button" className="center-card-body center-card-title" data-action="read-notice" aria-label={`${centerWords}. Read it`} onClick={() => setReading(true)}>
              <span>{centerWords}</span>
            </button></ActionControl>}
        {notice.body ? (
          <ScrollableMessage contentKey={notice.body}>
            <span className="center-card-note">{notice.body}</span>
          </ScrollableMessage>
        ) : null}
      </>
    )}
    <div className={`center-card-foot${hasFooter ? "" : " is-empty"}`}>
      {hasFooter ? <div className="center-card-actions">
        {showAction ? <ActionControl action="settings.open"><button type="button" className="work-icon-action work-choice primary" data-action="notice-action" disabled={held} onClick={onAction}>{actionLabel}</button></ActionControl> : null}
        {showOpenLink ? <ShellLink className="work-icon-action work-choice" data-action="open-link" href={link!} target="_blank" rel="noopener noreferrer" onClick={onOpenLink}>Open link</ShellLink> : null}
        {showReadIt ? <ActionControl action="notifications.card"><button type="button" className="work-icon-action work-choice" data-action="read-notice-action" onClick={() => setReading(true)}>Read it</button></ActionControl> : null}
        {showMarkRead ? <ActionControl action="notifications.card"><button type="button" className="work-icon-action work-choice" data-action="mark-read" disabled={held} onClick={onMarkRead}>Mark read</button></ActionControl> : null}
        {onDismiss ? <ActionControl action="notifications.card"><button type="button" className="work-icon-action work-choice" data-action="dismiss-notice" disabled={held} onClick={onDismiss}>{dismissLabel}</button></ActionControl> : null}
      </div> : null}
    </div>
    {detail}
  </article>
})
