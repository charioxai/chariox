// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Top-of-screen notification banner rendered over any desktop or phone screen (Row 1226 / plan §17.5).
// The shell loads this chunk at idle or with the first Inbox change (use-notification-banners.ts); tap opens its target, close or auto-hide
// hides only the banner while the card stays in the Notification center.
import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react"
import { storeCatalogResource, type ClientStorage, type KernelId } from "@chariox/terminal-domain"
import type { NotificationDeliveryPreferences } from "@chariox/terminal-os-model"
import { isSavingStopped, type InboxEntry } from "./data/use-person-inbox.js"
import { useOptionalResource } from "./data/use-resource.js"
import { ActionControl } from "./action-control.js"
import type { OpenAppItem } from "./pane-turn-info.js"
import { AppIconArtwork } from "./app-icon.js"
import { Icon } from "./icon.js"
import { BANNER_AUTO_HIDE_MS, bannerContent, bannerKeyNow, bannerToFront, dismissBannerKey, emptyBannerQueueState, hasSeenBannerArrival, isQuietEntry, isUrgentBanner, newestBanner, reconcileBannerQueue, recordBannerArrival, shouldPlayNotificationSound, type BannerCall, type BannerUnlock } from "./notification-banner-state.js"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import { useMessagePlace } from "./message-place.js"
import { notificationBannerStyles } from "./notification-banner-styles.js"

warmHeadStyle("notification-banner", notificationBannerStyles)
import type { RoomLaunch } from "./prepared-rooms.js"
import { CARD_OPENING_WAIT_MS, cardOnScreen, inboxQuestionsOnScreen, isInCard } from "./passkey-card-on-screen.js"
import { reportUiError } from "./ui-error.js"
import type { InboxSnapshot } from "./use-notification-banners.js"
import { isAppOwnRequest } from "./app-requests.js"
import { useStore } from "./use-store.js"
import { isActiveTalkAudio, subscribeActiveTalkAudio } from "./talk-audio-state.js"

/** Where a tapped banner leads: the shell's own openers. */
export interface BannerTargets {
  readonly openMessages: (kernelId: KernelId, threadId?: string) => void
  readonly openPhone?: (kernelId: KernelId, tab?: "keypad" | "recents" | "contacts") => void
  readonly openApp?: (kernelId: KernelId, appId: string, item?: OpenAppItem) => boolean | void
  readonly openAssistant?: (kernelId: KernelId, sessionId: string | null) => boolean | Promise<boolean> | void
  readonly openAccounts: (kernelId: KernelId) => void
  readonly openSoftwareUpdate: (kernelId: KernelId) => void
  readonly openRoom: (room: RoomLaunch) => Promise<void>
  readonly openNotifications: () => void
  readonly onMarkRead?: (entry: InboxEntry) => void
  /** Dismisses the card itself, not only its banner. */
  readonly onDismiss?: (entry: InboxEntry) => void
  /** True once the machine has turned battery saving on. */
  readonly turnOnBatterySaving?: (kernelId: KernelId) => Promise<boolean>
}

function openBannerTarget(entry: InboxEntry, targets: BannerTargets): void {
  const { appName } = entry.card.origin
  if (isSavingStopped(entry)) {
    targets.openSoftwareUpdate(entry.kernel.id)
    return
  }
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
      if (targets.openApp(action.kernelId as KernelId, action.appId, { itemId: action.itemId, itemData: action.itemData, appName }) !== false) markRead()
      return
    }
    if (action?.kind === "provider_sign_in") {
      targets.openAccounts(action.kernelId as KernelId)
      return
    }
  }
  // An App's request is answered on its card. The center has every such card; the App's own window has only its files, links and copied texts.
  if (entry.card.kind === "needs_you" && entry.card.origin.itemTarget?.kind === "open_app" && (entry.card.roomId === "" || !isAppOwnRequest(entry.card.interaction))) {
    targets.openNotifications()
    return
  }
  const itemTarget = entry.card.origin.itemTarget
  if (itemTarget) {
    if (itemTarget.kind === "open_app" && targets.openApp) {
      if (targets.openApp(itemTarget.kernelId as KernelId, itemTarget.appId, { itemId: itemTarget.itemId, itemData: itemTarget.itemData, appName }) !== false) markRead()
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
      if (targets.openApp(entry.kernel.id, appId, { appName }) !== false) markRead()
      return
    }
    if (entry.card.notice.agentId.startsWith("app-notify:") && targets.openApp) {
      const installationId = entry.card.notice.agentId.slice("app-notify:".length).trim()
      if (installationId) {
        if (targets.openApp(entry.kernel.id, `install:${installationId}`, { appName }) !== false) markRead()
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
 * It keeps following the Inbox while the lock screen or a pop-out hides it (`hidden`), so what came there raises no banner afterwards.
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

/** A banner that has gone moves out the way it came, as a picture: it takes no press, no focus and has no name. `leaving` holds what takes it away at once until it has gone. */
function moveOut(layer: HTMLElement, host: Element, leaving: Set<() => void>): void {
  layer.inert = true
  layer.setAttribute("aria-hidden", "true")
  layer.dataset.leaving = ""
  for (const node of [layer, ...layer.querySelectorAll<HTMLElement>("*")]) for (const name of ["data-notification-banner-layer", "data-notification-banner", "data-action"]) node.removeAttribute(name)
  host.append(layer)
  const gone = () => { layer.remove(); leaving.delete(gone) }, movements = layer.getAnimations?.() ?? []
  leaving.add(gone)
  if (movements.length === 0) gone()
  else void Promise.allSettled(movements.map(movement => movement.finished)).then(gone)
}

const NO_UNLOCK: { readonly current: BannerUnlock | null } = { current: null }

export const NotificationBanners = memo(function NotificationBanners({ waiting, entries, loadedKernels, doNotDisturb, quietKernels, preferences, call = null, unlocked = NO_UNLOCK, hidden, compact, targets, storage }: {
  readonly waiting: readonly InboxSnapshot[]
  readonly entries: readonly InboxEntry[]
  readonly loadedKernels: ReadonlySet<KernelId>
  readonly doNotDisturb: boolean
  readonly quietKernels: ReadonlySet<KernelId>
  readonly preferences?: NotificationDeliveryPreferences
  readonly call?: BannerCall
  readonly unlocked?: { readonly current: BannerUnlock | null }
  readonly hidden: boolean
  readonly compact: boolean
  readonly targets: BannerTargets
  readonly storage?: ClientStorage
}) {
  const [queue, setQueue] = useState(() => waiting.reduce(
    (state, change) => reconcileBannerQueue(state, change.entries, change.loadedKernels, { doNotDisturb: change.doNotDisturb, quietKernels: change.quietKernels, preferences: change.preferences, call: change.call ?? null, hidden: change.hidden ?? false, unlocked: change.unlocked ?? null }),
    emptyBannerQueueState(),
  ))
  useEffect(() => {
    setQueue(previous => reconcileBannerQueue(previous, entries, loadedKernels, { doNotDisturb, quietKernels, preferences, call, hidden, unlocked: unlocked.current }))
  }, [entries, loadedKernels, doNotDisturb, quietKernels, preferences, call, unlocked, hidden])
  const dismiss = useCallback((key: string) => { setQueue(previous => dismissBannerKey(previous, key)) }, [])
  // One question, one place (Row 2602): while an approval card or open Inbox already shows this question with its
  // buttons on screen (or its chunk is still loading), never raise a duplicate banner for the same request on phone
  // or desktop. On the phone an approval card fills the screen, so unrelated non-urgent banners also wait (Row 1912)
  // and only the newest comes when the card closes. All stay in the Inbox.
  // Calls come first (#4228): while a call rings or settles, no banner or chime appears.
  const card = useStore(cardOnScreen), [late, setLate] = useState<string | null>(null)
  const inboxQuestions = useStore(inboxQuestionsOnScreen)
  const cardActive = !hidden && card !== null && (card.open || late !== card.key)
  const holding = compact && cardActive
  const queued = call === "rings" || call === "settles"
    ? []
    : queue.queue
        .filter(key => call === null || !queue.waited.has(key))
        .flatMap(key => entries.find(item => item.key === key) ?? [])
  const shownInInbox = (item: InboxEntry) => !hidden && item.card.kind === "needs_you" && inboxQuestions.has(item.key)
  const held = queued.filter(item =>
    shownInInbox(item)
    || (cardActive && (holding ? !isUrgentBanner(item) : isInCard(card, item))),
  )
  const entry = queued.find(item => !held.includes(item))
  const subscribeTalkAudio = useCallback((listener: () => void) => subscribeActiveTalkAudio(listener, storage), [storage])
  const readTalkSilent = useCallback(() => isActiveTalkAudio(storage), [storage])
  const talkSilent = useSyncExternalStore(subscribeTalkAudio, readTalkSilent, readTalkSilent)
  const quiet = !entry || isQuietEntry(entry, { doNotDisturb, quietKernels })
  const audible = Boolean(entry && call === null && !hidden && !quiet && !talkSilent && !queue.waited.has(entry.key) && shouldPlayNotificationSound(entry, preferences, { doNotDisturb, quietKernels }))
  const soundedArrivals = useRef<Set<string>>(new Set())
  useEffect(() => {
    if (hidden) return
    let sounds = false
    for (const item of [...held, entry]) {
      if (!item || isQuietEntry(item, { doNotDisturb, quietKernels }) || hasSeenBannerArrival(item, soundedArrivals.current)) continue
      // Also one that arrives during Talk or an active call (or waited for a call): it shows silently and does not chime later.
      recordBannerArrival(item, soundedArrivals.current)
      if (call === null && !talkSilent && !queue.waited.has(item.key) && shouldPlayNotificationSound(item, preferences, { doNotDisturb, quietKernels })) sounds = true
    }
    if (sounds) playNotificationChime()
  }, [hidden, call, cardActive, holding, inboxQuestions, queue, entries, entry, doNotDisturb, quietKernels, preferences, talkSilent])
  // After the sound above. A request leaves the queue only when its card stands: one whose card does not load still gets its banner.
  const waits = held.filter(item => !shownInInbox(item) && (!card || !isInCard(card, item))), newest = newestBanner(waits)
  const done = held.filter(item => waits.includes(item) ? item !== newest : (shownInInbox(item) || card?.open))
  useEffect(() => { for (const item of done) dismiss(item.key) }, [done.map(item => item.key).join("\n"), dismiss])
  const overCard = holding && entry ? entry.key : null
  useEffect(() => { if (overCard !== null) setQueue(previous => bannerToFront(previous, overCard)) }, [overCard])
  const opening = card && !card.open ? card.key : null
  useEffect(() => {
    if (opening === null) return
    const timer = window.setTimeout(() => setLate(opening), CARD_OPENING_WAIT_MS)
    return () => window.clearTimeout(timer)
  }, [opening])
  const standing = useRef<HTMLElement | null>(null), place = useRef<Element | null>(null), leaving = useRef(new Set<() => void>())
  const shown = hidden || !entry || quiet ? null : entry.key
  useLayoutEffect(() => {
    const before = standing.current, host = place.current
    standing.current = shown === null ? null : document.querySelector<HTMLElement>("[data-notification-banner-layer]")
    place.current = standing.current?.parentElement ?? null
    // What the lock screen covers is gone at once.
    if (hidden) for (const gone of leaving.current) gone()
    else if (before && host?.isConnected && !before.isConnected) moveOut(before, host, leaving.current)
  }, [hidden, shown])
  const openEntry = useCallback((item: InboxEntry) => openBannerTarget(item, targets), [targets])
  // Checked again as the banner draws: the queue catches up with a Do Not Disturb change one render later.
  if (hidden || !entry || quiet) return null
  return <NotificationBanner key={entry.key} entry={entry} compact={compact} audible={audible} onOpen={openEntry} onClose={dismiss} targets={targets} />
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
  const layerRef = useRef<HTMLDivElement>(null)
  useHeadStyle("notification-banner", notificationBannerStyles)
  useMessagePlace(layerRef, true)
  const installAppId = entry.card.kind === "needs_you"
    && entry.card.interaction.appInstall
    && typeof entry.card.interaction.appInstall.review["appId"] === "string"
    ? entry.card.interaction.appInstall.review["appId"]
    : null
  const storeCatalogView = useOptionalResource(storeCatalogResource, installAppId ? entry.kernel.id : null, undefined)
  const storeMatch = installAppId && storeCatalogView.state === "data"
    ? storeCatalogView.data.apps.find(candidate => candidate.appId === installAppId) ?? null
    : null
  const appIcon = storeMatch?.iconDataUrl ?? entry.appIcon
  const content = bannerContent(entry, { appDisplayName: storeMatch?.displayName })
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
      ref={layerRef}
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
              {entry.card.origin.kind === "app" && appIcon
                ? <AppIconArtwork src={appIcon} className="notification-banner-app-icon" />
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
