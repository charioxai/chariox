// SPDX-License-Identifier: AGPL-3.0-only
import { ShellLink } from "../shell-link.js"
import { runtimeCardClass, runtimeCardCopy } from "@chariox/kernel-client/runtime-card-types"
// A for-your-information or App notification card (OSS docs/NOTIFICATION_CENTER_PLAN.md sections 5.1 & 17).
import { memo, useMemo, useState, type ReactNode } from "react"
import type { PersonInboxNotice } from "@chariox/terminal-domain"

import { formatLocaleDateTime } from "../locale-format.js"
import { useMinuteNow } from "../minute-tick.js"
import { Overlay } from "../overlay.js"
import { formatRecentTimestamp } from "../recent-timestamp.js"
import { useCompact } from "../use-compact.js"
import { ScrollableMessage } from "./scrollable-message.js"

const webLink = (link: string | null): string | null => link && /^https?:\/\//i.test(link) ? link : null

function stripRedundantNotifiedPrefix(title: string, agentName: string | null): string {
  const trimmed = title.trim()
  const candidates = [agentName?.trim(), "An agent"].filter((value): value is string => Boolean(value))
  for (const name of candidates) {
    const prefix = `${name} notified you:`
    if (trimmed.toLowerCase().startsWith(prefix.toLowerCase())) {
      const rest = trimmed.slice(prefix.length).trim()
      if (rest) return rest
    }
  }
  return title
}

export const NoticeRow = memo(function NoticeRow({ cardId, notice, origin, originBadge, kindLabel, held, menu, onOpenLink, onDismiss, onMarkRead, onAction, onOpenTarget }: {
  readonly cardId: string
  readonly notice: PersonInboxNotice
  /** Where it comes from, in the center; null for the card in its own agent pane. */
  readonly origin: string | null
  /** Optional rich origin badge (icon + name + status dot + machine) for Notification Center cards (Row 1225). */
  readonly originBadge?: ReactNode
  /** Optional category label for App notices (e.g. "Mail" instead of generic "App"). */
  readonly kindLabel?: string
  readonly held: boolean
  readonly menu?: ReactNode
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
  const sentTitle = useMemo(() => `Sent ${formatLocaleDateTime(notice.createdAtMs)}`, [notice.createdAtMs])
  if (!registered) return null
  const noisy = notice.folded > 0
  const fromKernel = notice.origin === "kernel"
  const paneWords = noisy || fromKernel ? notice.title : `${notice.agentName ?? "An agent"} notified you: ${notice.title}`
  // In Notification Center, the card header already displays the source + status dot + machine, so omit the redundant "<source> notified you:" prefix.
  const centerWords = noisy || fromKernel ? notice.title : stripRedundantNotifiedPrefix(notice.title, notice.agentName)
  const time = formatRecentTimestamp(notice.createdAtMs, now)
  const link = webLink(notice.link)
  const paneKind = noisy ? "Noisy"
    : notice.action?.kind === "open_phone" ? "Missed call"
      : notice.action?.kind === "open_messages" ? "Message"
        : notice.action?.kind === "open_app" ? (kindLabel ?? "App")
          : notice.action ? "Sign in"
            : "Notice"
  const actionLabel = notice.action?.kind === "open_phone"
    ? runtimeCardCopy.missed_call_notice_origin_app.call_back_label
    : notice.action?.label
  const detail = reading && notice.body ? <Overlay label={notice.title} className="app-popup work-editor-popup" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={() => setReading(false)}>
    <div data-notice-detail={cardId}><div className="app-popup-body"><p className="interaction-message">{notice.body}</p></div></div>
  </Overlay> : null

  if (origin === null && !originBadge) {
    return <article className={`agent-work-item${notice.read ? "" : " unread"}`} data-notice-card={noisy ? "noisy" : ""} aria-label={paneWords}>
      <span className="work-kind">{paneKind}</span>
      {notice.body ? <button type="button" className="work-copy" data-action="read-notice" data-tooltip={paneWords} data-tooltip-overflow="span" aria-label={`${paneWords}. Read it`} onClick={() => setReading(true)}><span>{paneWords}</span></button>
        : <span className="work-copy" data-tooltip={paneWords} data-tooltip-overflow="span"><span>{paneWords}</span></span>}
      <span className="work-actions">
        {time ? <time className="work-countdown" title={sentTitle}>{time}</time> : null}
        {link && !held ? <ShellLink className="button-secondary button-compact" data-action="open-link" href={link} target="_blank" rel="noopener noreferrer" onClick={onOpenLink}>Open link</ShellLink> : null}
        {notice.action && onAction ? <button type="button" className="button-inverted button-compact" data-action="notice-action" disabled={held} onClick={onAction}>{actionLabel}</button> : null}
        {onDismiss ? <button type="button" className="button-secondary button-compact" data-action="dismiss-notice" disabled={held} onClick={onDismiss}>Dismiss</button> : null}
        {menu}
      </span>
      {detail}
    </article>
  }

  const showAction = Boolean(notice.action && onAction)
  const showOpenLink = Boolean(link && !held)
  const showReadIt = Boolean(!showOpenLink && !showAction && notice.body)
  const showMarkRead = Boolean(!notice.read && !notice.action && onMarkRead)
  const hasFooter = showAction || showOpenLink || showReadIt || showMarkRead || Boolean(onDismiss)
  const tapOpensAction = Boolean((onOpenTarget || (showAction && notice.action?.kind !== "provider_sign_in")) && !held)
  const onTapBody = onOpenTarget ?? onAction

  return <article className={`center-card${notice.read ? " is-read" : " unread"}`} data-notice-card={noisy ? "noisy" : ""} data-card-id={cardId} aria-label={centerWords}>
    <div className="center-card-head">
      <div className="center-card-top">
        <span className="center-card-kind">
          {originBadge ? <span className="center-origin">{originBadge}</span> : origin ? <span className="center-origin">{origin}</span> : null}
        </span>
        <span className="center-card-meta">
          {time ? <time className="work-countdown center-card-time" title={sentTitle}>{time}</time> : null}
          {menu}
        </span>
      </div>
    </div>
    {tapOpensAction
      ? <button type="button" className="center-card-body center-card-title" data-action="open-notice-target" aria-label={centerWords} onClick={onTapBody}>
          <span>{centerWords}</span>
        </button>
      : notice.body
        ? <button type="button" className="center-card-body center-card-title" data-action="read-notice" aria-label={`${centerWords}. Read it`} onClick={() => setReading(true)}>
            <span>{centerWords}</span>
          </button>
        : <div className="center-card-body center-card-title"><span>{centerWords}</span></div>}
    <ScrollableMessage contentKey={notice.body}>
      {notice.body ? <span className="center-card-note">{notice.body}</span> : null}
    </ScrollableMessage>
    <div className={`center-card-foot${hasFooter ? "" : " is-empty"}`}>
      {hasFooter ? <div className="center-card-actions">
        {showAction ? <button type="button" className="work-icon-action work-choice primary" data-action="notice-action" disabled={held} onClick={onAction}>{actionLabel}</button> : null}
        {showOpenLink ? <ShellLink className="work-icon-action work-choice" data-action="open-link" href={link!} target="_blank" rel="noopener noreferrer" onClick={onOpenLink}>Open link</ShellLink> : null}
        {showReadIt ? <button type="button" className="work-icon-action work-choice" data-action="read-notice-action" onClick={() => setReading(true)}>Read it</button> : null}
        {showMarkRead ? <button type="button" className="work-icon-action work-choice" data-action="mark-read" disabled={held} onClick={onMarkRead}>Mark read</button> : null}
        {onDismiss ? <button type="button" className="work-icon-action work-choice" data-action="dismiss-notice" disabled={held} onClick={onDismiss}>Dismiss</button> : null}
      </div> : null}
    </div>
    {detail}
  </article>
})
