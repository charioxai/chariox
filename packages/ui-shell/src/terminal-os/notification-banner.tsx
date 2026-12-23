// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Top-of-screen notification banner rendered over any desktop or phone screen (Row 1226 / plan §17.5).
// The shell loads this chunk at idle or with the first Inbox change (use-notification-banners.ts); tap opens its target, close or auto-hide
// hides only the banner while the card stays in the Notification center.
import { memo, useCallback, useEffect, useRef, useState } from "react"
import type { KernelId } from "@chariox/terminal-domain"
import type { NotificationDeliveryPreferences } from "@chariox/terminal-os-model"
import type { InboxEntry } from "./data/use-person-inbox.js"
import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { BANNER_AUTO_HIDE_MS, bannerContent, dismissBannerKey, emptyBannerQueueState, hasSeenBannerArrival, isQuietEntry, reconcileBannerQueue, recordBannerArrival, shouldPlayNotificationSound } from "./notification-banner-state.js"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import { notificationBannerStyles } from "./notification-banner-styles.js"

warmHeadStyle("notification-banner", notificationBannerStyles)
import type { RoomLaunch } from "./prepared-rooms.js"
import { reportUiError } from "./ui-error.js"
import type { InboxSnapshot } from "./use-notification-banners.js"

/** Where a tapped banner leads: the shell's own openers. */
export interface BannerTargets {
  readonly openMessages: (kernelId: KernelId, threadId?: string) => void
  readonly openPhone?: (kernelId: KernelId, tab?: "keypad" | "recents" | "contacts") => void
  readonly openApp?: (kernelId: KernelId, appId: string, item?: { readonly itemId?: string | null; readonly itemData?: unknown }) => boolean | void
  readonly openAssistant?: (kernelId: KernelId, sessionId: string | null) => boolean | Promise<boolean> | void
  readonly openAccounts: (kernelId: KernelId) => void
  readonly openRoom: (room: RoomLaunch) => Promise<void>
  readonly openNotifications: () => void
  readonly onMarkRead?: (entry: InboxEntry) => void
  /** Dismisses the card itself, not only its banner. */
  readonly onDismiss?: (entry: InboxEntry) => void
  /** True once the machine has turned battery saving on. */
  readonly turnOnBatterySaving?: (kernelId: KernelId) => Promise<boolean>
}

function openBannerTarget(entry: InboxEntry, targets: BannerTargets): void {
  const markRead = () => {
    if (entry.card.kind === "notice" && !entry.card.notice.read) targets.onMarkRead?.(entry)
  }
  const runAssistant = (kernelId: KernelId, sessionId: string | null) => {
    if (!targets.openAssistant) {
      targets.openNotifications()
      return
    }
    const result = targets.openAssistant(kernelId, sessionId)
    if (result instanceof Promise) {
      void result.then(ok => {
        if (ok) markRead()
        else targets.openNotifications()
      }, () => targets.openNotifications())
      return
    }
    if (result !== false) {
      markRead()
      return
    }
    targets.openNotifications()
  }
  if (entry.card.kind === "notice") {
    const action = entry.card.notice.action
    if (action?.kind === "open_messages") {
      targets.openMessages(action.kernelId as KernelId, action.threadId)
      markRead()
      return
    }
    if (action?.kind === "open_phone" && targets.openPhone) {
      targets.openPhone(action.kernelId as KernelId, "recents")
      markRead()
      return
    }
    if (action?.kind === "open_app" && targets.openApp) {
      if (targets.openApp(action.kernelId as KernelId, action.appId, { itemId: action.itemId, itemData: action.itemData }) !== false) markRead()
      return
    }
    if (action?.kind === "provider_sign_in") {
      targets.openAccounts(action.kernelId as KernelId)
      return
    }
  }
  const itemTarget = entry.card.origin.itemTarget
  if (itemTarget) {
    if (itemTarget.kind === "open_app" && targets.openApp) {
      if (targets.openApp(itemTarget.kernelId as KernelId, itemTarget.appId, { itemId: itemTarget.itemId, itemData: itemTarget.itemData }) !== false) markRead()
      return
    }
    if (itemTarget.kind === "open_phone" && targets.openPhone) {
      targets.openPhone(itemTarget.kernelId as KernelId, "recents")
      markRead()
      return
    }
    if (itemTarget.kind === "open_messages") {
      targets.openMessages(itemTarget.kernelId as KernelId, itemTarget.threadId)
      markRead()
      return
    }
    if (itemTarget.kind === "open_accounts") {
      targets.openAccounts(itemTarget.kernelId as KernelId)
      return
    }
    if (itemTarget.kind === "open_assistant") {
      runAssistant(entry.kernel.id, itemTarget.sessionId ?? (entry.card.roomId || null))
      return
    }
  }
  if (entry.card.kind === "notice") {
    const appId = entry.card.origin.appId
    if (appId === "builtin:phone" || appId === "phone") {
      if (targets.openPhone) {
        targets.openPhone(entry.kernel.id, "recents")
        markRead()
        return
      }
    } else if (appId === "builtin:messages" || appId === "messages") {
      targets.openMessages(entry.kernel.id)
      markRead()
      return
    } else if (appId && targets.openApp) {
      if (targets.openApp(entry.kernel.id, appId) !== false) markRead()
      return
    }
    if (entry.card.notice.agentId.startsWith("app-notify:") && targets.openApp) {
      const installationId = entry.card.notice.agentId.slice("app-notify:".length).trim()
      if (installationId) {
        if (targets.openApp(entry.kernel.id, `install:${installationId}`) !== false) markRead()
        return
      }
    }
  }
  if (entry.card.origin.kind === "assistant" || entry.card.origin.itemTarget?.kind === "open_assistant") {
    const sessionId = (entry.card.origin.itemTarget?.kind === "open_assistant" ? entry.card.origin.itemTarget.sessionId : null) ?? (entry.card.roomId || null)
    runAssistant(entry.kernel.id, sessionId)
    return
  }
  const isSyntheticRoom = entry.card.roomId === "kernel-access"
    || (entry.card.kind === "needs_you" && entry.card.interaction.cardType === "kernel_access_grant")
  if (entry.card.roomId && !isSyntheticRoom) {
    void targets.openRoom({
      kernelId: entry.kernel.id,
      sessionId: entry.card.roomId,
      title: entry.roomTitle ?? "Room",
      agentId: entry.card.kind === "needs_you" ? entry.card.interaction.shownInAgentId ?? undefined : entry.card.notice.agentId,
    }).then(() => markRead(), error => reportUiError("room.open", error))
    return
  }
  targets.openNotifications()
}

/**
 * This terminal's banner queue: first the Inbox changes that came while the chunk loaded (`waiting`), in order, then the live Inbox.
 * It keeps following the Inbox while the lock screen or a pop-out hides it (`hidden`), so a banner hidden there is not raised again.
 */
/** Short two-tone chime via Web Audio; closes its AudioContext when done and fails silently if audio is unavailable. */
export function playNotificationChime(closeFallbackMs = 600): void {
  const AudioCtx = (globalThis as { AudioContext?: typeof AudioContext; webkitAudioContext?: typeof AudioContext }).AudioContext
    ?? (globalThis as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext
  if (!AudioCtx) return
  let ctx: AudioContext | null = null
  let closed = false
  let fallbackTimer: ReturnType<typeof setTimeout> | null = null
  const closeOnce = () => {
    if (closed) return
    closed = true
    if (fallbackTimer !== null) {
      clearTimeout(fallbackTimer)
      fallbackTimer = null
    }
    if (ctx) void ctx.close().catch(() => {})
  }
  try {
    ctx = new AudioCtx()
    if (ctx.state === "suspended" && typeof ctx.resume === "function") {
      void ctx.resume().catch(closeOnce)
    }
    const osc = ctx.createOscillator()
    const gain = ctx.createGain()
    const now = ctx.currentTime
    osc.type = "sine"
    osc.frequency.setValueAtTime(880, now)
    osc.frequency.exponentialRampToValueAtTime(1174.66, now + 0.09)
    gain.gain.setValueAtTime(0.06, now)
    gain.gain.exponentialRampToValueAtTime(0.0001, now + 0.18)
    osc.connect(gain)
    gain.connect(ctx.destination)
    osc.onended = closeOnce
    fallbackTimer = setTimeout(closeOnce, closeFallbackMs)
    osc.start(now)
    osc.stop(now + 0.18)
  } catch {
    closeOnce()
  }
}

export const NotificationBanners = memo(function NotificationBanners({ waiting, entries, loadedKernels, doNotDisturb, quietKernels, preferences, hidden, compact, targets }: {
  readonly waiting: readonly InboxSnapshot[]
  readonly entries: readonly InboxEntry[]
  readonly loadedKernels: ReadonlySet<KernelId>
  readonly doNotDisturb: boolean
  readonly quietKernels: ReadonlySet<KernelId>
  readonly preferences?: NotificationDeliveryPreferences
  readonly hidden: boolean
  readonly compact: boolean
  readonly targets: BannerTargets
}) {
  const [queue, setQueue] = useState(() => waiting.reduce(
    (state, change) => reconcileBannerQueue(state, change.entries, change.loadedKernels, { doNotDisturb: change.doNotDisturb, quietKernels: change.quietKernels, preferences: change.preferences }),
    emptyBannerQueueState(),
  ))
  useEffect(() => {
    setQueue(previous => reconcileBannerQueue(previous, entries, loadedKernels, { doNotDisturb, quietKernels, preferences }))
  }, [entries, loadedKernels, doNotDisturb, quietKernels, preferences])
  const dismiss = useCallback((key: string) => { setQueue(previous => dismissBannerKey(previous, key)) }, [])
  const entry = entries.find(item => item.key === queue.queue[0])
  const quiet = !entry || isQuietEntry(entry, { doNotDisturb, quietKernels })
  const audible = Boolean(entry && !hidden && !quiet && shouldPlayNotificationSound(entry, preferences, { doNotDisturb, quietKernels }))
  const soundedArrivals = useRef<Set<string>>(new Set())
  useEffect(() => {
    if (hidden || !entry || quiet) return
    if (hasSeenBannerArrival(entry, soundedArrivals.current)) return
    recordBannerArrival(entry, soundedArrivals.current)
    if (audible) playNotificationChime()
  }, [hidden, entry, quiet, audible])
  const openEntry = useCallback((item: InboxEntry) => openBannerTarget(item, targets), [targets])
  // Checked again as the banner draws: the queue catches up with a Do Not Disturb change one render later.
  if (hidden || !entry || quiet) return null
  return <NotificationBanner entry={entry} compact={compact} audible={audible} onOpen={openEntry} onClose={dismiss} targets={targets} />
})

export const NotificationBanner = memo(function NotificationBanner({
  entry,
  compact,
  audible = true,
  autoHideMs = BANNER_AUTO_HIDE_MS,
  onOpen,
  onClose,
  targets,
}: {
  readonly entry: InboxEntry
  readonly compact: boolean
  readonly audible?: boolean
  readonly autoHideMs?: number
  readonly onOpen: (entry: InboxEntry) => void
  readonly onClose: (key: string) => void
  readonly targets?: Pick<BannerTargets, "onDismiss" | "turnOnBatterySaving">
}) {
  const [answering, setAnswering] = useState(false)
  const [paused, setPaused] = useState(false)
  useHeadStyle("notification-banner", notificationBannerStyles)
  const content = bannerContent(entry)
  const action = entry.card.kind === "notice" ? entry.card.notice.action : null
  const question = action?.kind === "turn_on_battery_saving" && targets?.onDismiss && targets.turnOnBatterySaving ? action : null

  useEffect(() => {
    setPaused(false)
  }, [entry.key])

  useEffect(() => {
    if (paused || answering || autoHideMs <= 0) return
    const timer = window.setTimeout(() => onClose(entry.key), autoHideMs)
    return () => window.clearTimeout(timer)
  }, [entry.key, paused, answering, autoHideMs, onClose])

  return (
    <div
      key={entry.key}
      className="notification-banner-layer"
        data-notification-banner-layer
        data-compact={compact ? "true" : undefined}
      >
        <div
          className="notification-banner"
          role="region"
          aria-label={`Notification from ${content.originLabel}`}
          aria-live="polite"
          data-notification-banner
          data-banner-sound={audible ? "on" : "muted"}
          data-card-id={entry.card.cardId}
          data-kernel-id={entry.kernel.id}
          onMouseEnter={() => setPaused(true)}
          onMouseLeave={() => setPaused(false)}
          onFocus={() => setPaused(true)}
          onBlur={event => {
            if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setPaused(false)
          }}
        >
          <button
            type="button"
            className="notification-banner-body"
            data-action="open-notification-banner"
            onClick={() => {
              onOpen(entry)
              onClose(entry.key)
            }}
          >
            <span className="notification-banner-icon" aria-hidden="true">
              {entry.card.origin.kind === "app" && entry.appIcon
                ? <img src={entry.appIcon} alt="" className="notification-banner-app-icon" draggable={false} />
                : <Icon name={content.icon} />}
            </span>
            <span className="notification-banner-copy">
              <span className="notification-banner-origin" data-banner-origin>
                <span className="notification-banner-sender" data-banner-sender>{content.senderLabel}</span>
                {content.machineLabel ? <small className="notification-banner-machine" data-banner-machine><span>{content.machineLabel}</span></small> : null}
              </span>
              <span className="notification-banner-title" data-banner-title>{content.title}</span>
              {content.preview ? <small className="notification-banner-preview" data-banner-preview>{content.preview}</small> : null}
            </span>
          </button>
          <button
            type="button"
            className="notification-banner-close"
            data-action="close-notification-banner"
            aria-label="Hide notification banner"
            onClick={() => onClose(entry.key)}
          >
            <Icon name="close" />
          </button>
          {question ? <div className="notification-banner-answers" data-banner-answers>
            <ActionControl action="notifications.card"><button type="button" className="work-icon-action work-choice primary" data-action="notice-action" disabled={answering || !entry.answerable} onClick={() => {
              setAnswering(true)
              void targets?.turnOnBatterySaving?.(entry.kernel.id).then(done => { if (done) onClose(entry.key) }).finally(() => setAnswering(false))
            }}>{question.label}</button></ActionControl>
            <ActionControl action="notifications.card"><button type="button" className="work-icon-action work-choice" data-action="dismiss-notice" disabled={answering || !entry.answerable} onClick={() => {
              targets?.onDismiss?.(entry)
              onClose(entry.key)
            }}>{question.dismissLabel}</button></ActionControl>
          </div> : null}
        </div>
      </div>
  )
})
