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
import { BANNER_AUTO_HIDE_MS, bannerContent, bannerToFront, dismissBannerKey, emptyBannerQueueState, hasSeenBannerArrival, isQuietEntry, isUrgentBanner, newestBanner, reconcileBannerQueue, recordBannerArrival, shouldPlayNotificationSound } from "./notification-banner-state.js"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import { useMessagePlace } from "./message-place.js"
import { notificationBannerStyles } from "./notification-banner-styles.js"

warmHeadStyle("notification-banner", notificationBannerStyles)
import type { RoomLaunch } from "./prepared-rooms.js"
import { CARD_OPENING_WAIT_MS, cardOnScreen, isInCard, isOpenQuestionCard, openQuestionCards, opensOwnCard } from "./passkey-card-on-screen.js"
import { usePasskeyHub } from "./passkey-context.js"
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

export const NotificationBanners = memo(function NotificationBanners({ waiting, entries, loadedKernels, doNotDisturb, quietKernels, preferences, hidden, compact, targets, storage }: {
  readonly waiting: readonly InboxSnapshot[]
  readonly entries: readonly InboxEntry[]
  readonly loadedKernels: ReadonlySet<KernelId>
  readonly doNotDisturb: boolean
  readonly quietKernels: ReadonlySet<KernelId>
  readonly preferences?: NotificationDeliveryPreferences
  readonly hidden: boolean
  readonly compact: boolean
  readonly targets: BannerTargets
  readonly storage?: ClientStorage
}) {
  const [queue, setQueue] = useState(() => waiting.reduce(
    (state, change) => reconcileBannerQueue(state, change.entries, change.loadedKernels, { doNotDisturb: change.doNotDisturb, quietKernels: change.quietKernels, preferences: change.preferences }),
    emptyBannerQueueState(),
  ))
  useEffect(() => {
    setQueue(previous => reconcileBannerQueue(previous, entries, loadedKernels, { doNotDisturb, quietKernels, preferences }))
  }, [entries, loadedKernels, doNotDisturb, quietKernels, preferences])
  const dismiss = useCallback((key: string) => { setQueue(previous => dismissBannerKey(previous, key)) }, [])
  // One question, one place (Row 2602 / Row 2891): while an approval card stands on screen, its chunk is loading,
  // or a PasskeyPopup request (App install, passkey approval, sudo, access grant, Vault secret) just arrived in
  // person_inbox ahead of PasskeyHub, wait up to CARD_OPENING_WAIT_MS instead of flashing a duplicate banner.
  // On the phone the card fills the screen, so unrelated non-urgent banners also wait (Row 1912) and only the
  // newest comes when the card closes. All stay in the Inbox.
  const hasPasskeyHub = usePasskeyHub() !== null
  const card = useStore(cardOnScreen), [late, setLate] = useState<string | null>(null)
  const openQuestions = useStore(openQuestionCards)
  const [timedOutCards, setTimedOutCards] = useState<ReadonlySet<string>>(() => new Set())
  const pendingDeadlines = useRef<Map<string, number>>(new Map())
  const cardActive = !hidden && card !== null && (card.open || late !== card.key)
  const activeCard = cardActive ? card : null
  const holding = compact && cardActive
  const queued = queue.queue.flatMap(key => entries.find(item => item.key === key) ?? [])
  const cardArrivalKey = (item: InboxEntry): string =>
    `${item.key}\u0000${item.card.kind === "needs_you" ? item.card.interaction.requestedAtMs : item.card.notice.createdAtMs}`
  const awaitingCard = (item: InboxEntry): boolean =>
    !hidden && hasPasskeyHub && opensOwnCard(item) && !timedOutCards.has(cardArrivalKey(item)) && (card === null || !isInCard(card, item))
  const inlineOpen = (item: InboxEntry): boolean => !hidden && isOpenQuestionCard(openQuestions, item)
  const cardHeld = queued.filter(item => (activeCard !== null && isInCard(activeCard, item)) || inlineOpen(item) || awaitingCard(item))
  const phoneHeld = holding ? queued.filter(item => !isUrgentBanner(item) && !cardHeld.includes(item)) : []
  const held = [...cardHeld, ...phoneHeld]
  const entry = queued.find(item => !held.includes(item))
  const subscribeTalkAudio = useCallback((listener: () => void) => subscribeActiveTalkAudio(listener, storage), [storage])
  const readTalkSilent = useCallback(() => isActiveTalkAudio(storage), [storage])
  const talkSilent = useSyncExternalStore(subscribeTalkAudio, readTalkSilent, readTalkSilent)
  const quiet = !entry || isQuietEntry(entry, { doNotDisturb, quietKernels })
  const audible = Boolean(entry && !hidden && !quiet && !talkSilent && shouldPlayNotificationSound(entry, preferences, { doNotDisturb, quietKernels }))
  const soundedArrivals = useRef<Set<string>>(new Set())
  useEffect(() => {
    if (hidden) return
    let sounds = false
    for (const item of [...held, entry]) {
      if (!item || isQuietEntry(item, { doNotDisturb, quietKernels }) || hasSeenBannerArrival(item, soundedArrivals.current)) continue
      // Also one that arrives during Talk (or an unresolved cross-window Talk claim): it shows silently and does not chime later.
      recordBannerArrival(item, soundedArrivals.current)
      if (!talkSilent && shouldPlayNotificationSound(item, preferences, { doNotDisturb, quietKernels })) sounds = true
    }
    if (sounds) playNotificationChime()
  }, [hidden, cardActive, holding, queue, entries, entry, doNotDisturb, quietKernels, preferences, talkSilent])
  // After the sound above. A request leaves the queue only when its card stands: one whose card does not load still gets its banner.
  const newest = newestBanner(phoneHeld)
  const openCard = card?.open ? card : null
  const done = [
    ...phoneHeld.filter(item => item !== newest),
    ...(openCard !== null ? cardHeld.filter(item => isInCard(openCard, item)) : []),
  ]
  useEffect(() => { for (const item of done) dismiss(item.key) }, [done.map(item => item.key).join("\n"), dismiss])
  const overCard = holding && entry ? entry.key : null
  useEffect(() => { if (overCard !== null) setQueue(previous => bannerToFront(previous, overCard)) }, [overCard])
  const opening = card && !card.open ? card.key : null
  const pendingCardEntries = queued.filter(awaitingCard)
  const openingCardEntries = card && !card.open ? queued.filter(item => isInCard(card, item)) : []
  const pendingCardSig = pendingCardEntries.map(cardArrivalKey).join("\n")
  const openingCardSig = openingCardEntries.map(cardArrivalKey).join("\n")
  const trackedCardSig = [...pendingCardEntries, ...openingCardEntries].map(cardArrivalKey).join("\n")
  useEffect(() => {
    const tracked = new Set(trackedCardSig ? trackedCardSig.split("\n") : [])
    for (const key of pendingDeadlines.current.keys()) {
      if (!tracked.has(key)) pendingDeadlines.current.delete(key)
    }
    const now = Date.now()
    for (const key of tracked) {
      if (!pendingDeadlines.current.has(key)) pendingDeadlines.current.set(key, now + CARD_OPENING_WAIT_MS)
    }
    const pending = pendingCardSig ? pendingCardSig.split("\n") : []
    if (pending.length === 0) return
    let earliest = Infinity
    for (const key of pending) {
      const deadline = pendingDeadlines.current.get(key) ?? now + CARD_OPENING_WAIT_MS
      if (deadline < earliest) earliest = deadline
    }
    const timer = window.setTimeout(() => {
      const cutoff = Math.max(Date.now(), earliest)
      const expired: string[] = []
      for (const key of pending) {
        const deadline = pendingDeadlines.current.get(key)
        if (deadline !== undefined && deadline <= cutoff) expired.push(key)
      }
      if (expired.length === 0) return
      for (const key of expired) pendingDeadlines.current.delete(key)
      setTimedOutCards(previous => {
        const next = new Set(previous)
        for (const key of expired) next.add(key)
        return next
      })
    }, Math.max(0, earliest - now))
    return () => window.clearTimeout(timer)
  }, [trackedCardSig, pendingCardSig])
  useEffect(() => {
    if (opening === null) return
    const now = Date.now()
    const keys = openingCardSig ? openingCardSig.split("\n") : []
    let earliest = now + CARD_OPENING_WAIT_MS
    for (const key of keys) {
      const deadline = pendingDeadlines.current.get(key)
      if (deadline !== undefined && deadline < earliest) earliest = deadline
    }
    const timer = window.setTimeout(() => {
      setLate(opening)
      if (keys.length === 0) return
      for (const key of keys) pendingDeadlines.current.delete(key)
      setTimedOutCards(previous => {
        const next = new Set(previous)
        for (const key of keys) next.add(key)
        return next
      })
    }, Math.max(0, earliest - now))
    return () => window.clearTimeout(timer)
  }, [opening, openingCardSig])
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
