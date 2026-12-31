// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Notification center (OSS docs/NOTIFICATION_CENTER_PLAN.md sections 4, 9 and 17): the one Inbox merging every listed machine,
// independent of which machine is currently selected, with per-card origin icon + name, origin & machine filters, Seen tracking on
// open (24h seen / 7d unseen), Clear per dismissible group + individual Dismiss, and per-App delivery settings.
import { memo, useContext, useEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode, type RefObject } from "react"
import type { RoomBrowserPage } from "@chariox/terminal-os-model"
import { navigatorOutline, personInboxResource, storeCatalogResource, type ClientStorage, type KernelId, type Navigator, type NotificationTraceTurn, type OutlineKernel, type PersonInbox } from "@chariox/terminal-domain"
import { useNotificationPreferences } from "../data/use-notification-preferences.js"
import { useOptionalResource } from "../data/use-resource.js"

import { PersonNoticesContext } from "../data/person-notices.js"
import { answerInboxCard, appOfferTransport } from "../data/inbox-answer-send.js"
import { useInboxAnswer } from "../data/use-inbox-answer.js"
import { useInboxMute } from "../data/inbox-mute.js"
import { useTurnOnBatterySaving } from "../data/use-turn-on-battery-saving.js"
import {
  inboxEntries,
  isAppNotification,
  isPersonAction,
  isSavingStopped,
  useInboxCardState,
  waitingCount,
  type InboxEntry,
} from "../data/use-person-inbox.js"
import { usePersonInboxAppRules, useUnconfirmedInboxes } from "../data/use-notification-center-inbox.js"
import { subscriptionLink, usePersonSubscriptions, type SubscriptionEntry } from "../data/use-person-subscriptions.js"
import { useKeptTab } from "../use-kept-tab.js"
import { useCompact } from "../use-compact.js"
import { useFastTouchTap } from "../use-fast-touch-tap.js"
import { DictationMenu } from "../dictation-menu.js"
import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import { resolveAccessCardCopy } from "../access-card-copy.js"
import { InteractionCards } from "../interaction-cards.js"
import type { InteractionActions } from "../interaction-stripes.js"
import type { OfferNotice } from "../app-offers.js"
import { keepNotice, offerActions } from "../offer-actions.js"
import { OfferNotices } from "../offer-notices.js"
import { KioskLinkContext } from "../shell-link.js"
import { machinesStyles } from "../machines/machines-styles.js"
import { MachineRowMenu } from "../machines/row-menu.js"
import { usePasskeyHub } from "../passkey-context.js"
import { useInboxQuestionsOnScreen } from "./inbox-questions-on-screen.js"
import { OpenAccountsContext, OpenAppContext, OpenAssistantContext, OpenMessagesContext, OpenPhoneContext, OpenSoftwareUpdateContext } from "../pane-turn-info.js"
import { PlaceholderView } from "../programs/program-window.js"
import { cachedViewMarks } from "../../platform/os-view-cache-window.js"
import type { MachineContributions } from "../machine-contributions.js"
import { useSettingsCommands } from "../ui-actions/settings-commands.js"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { notificationCenterStyles } from "./notification-center-styles.js"
import { renderCenterInteractionCard } from "./center-interaction-card.js"
import { NoticeRow } from "./notice-row.js"
import { openInboxTarget } from "./open-inbox-target.js"
import { OriginBadge, originIconName } from "./origin-badge.js"
import { MachineName } from "../machine-name.js"
import { SourcesPane, type SourcesView } from "./sources-pane.js"
import { useHeadStyle, warmHeadStyle } from "../head-style.js"

const centerTabs = ["inbox", "subscriptions", "sources"] as const

const notificationCenterHeadStyles = machinesStyles + notificationCenterStyles
warmHeadStyle("notification-center", notificationCenterHeadStyles)
import { SubscriptionsView } from "./subscriptions-view.js"

/** "Snooze until tomorrow" ends at 8:00 the next morning, the person's own time. */
export function tomorrowMorning(now: number): number {
  const next = new Date(now)
  next.setDate(next.getDate() + 1)
  next.setHours(8, 0, 0, 0)
  return next.getTime()
}

/** What the center says while some machines have not confirmed their Inbox: it waits for them, it never says nothing needs the person. */
function waitingFor(kernels: readonly OutlineKernel[]): string {
  const names = kernels.map(kernel => kernel.name)
  const named = names.length === 1 ? names[0] : `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`
  return names.length === 1 ? `Waiting for ${named} to answer. Its cards show here when it does.` : `Waiting for ${named} to answer. Their cards show here when they do.`
}

type OriginFilter = "all" | "room_agent" | "assistant" | "chariox" | `app:${string}`

function matchesOriginFilter(entry: InboxEntry, filter: OriginFilter): boolean {
  if (filter === "all") return true
  if (filter.startsWith("app:")) {
    const appId = filter.slice(4)
    return entry.card.origin.kind === "app" && entry.card.origin.appId === appId
  }
  return entry.card.origin.kind === filter
}

function machineDisplayName(machine: OutlineKernel): string {
  const name = machine.name.trim()
  if (name.length > 0 && !name.startsWith("kernel-")) return name
  const machineName = machine.machineName?.trim()
  if (machineName && !machineName.startsWith("kernel-")) return machineName
  return "Machine"
}

function inboxGroupKey(entry: InboxEntry): string {
  const machineLabel = machineDisplayName(entry.kernel)
  return entry.card.origin.kind === "app"
    ? `${machineLabel} › ${entry.card.origin.appName ?? entry.card.origin.label}`
    : entry.card.origin.kind === "assistant"
      ? `${machineLabel} › ${entry.card.origin.agentName ?? entry.card.origin.label}`
      : entry.card.roomId === "kernel-access"
        ? `${machineLabel} › ${runtimeCardCopy.kernel_access_grant.group_label}`
        : entry.card.roomId === ""
          ? machineLabel
          : `${machineLabel} › ${entry.roomTitle ?? "Room"}`
}

const INITIAL_PHONE_CARDS = 6
const PHONE_CARD_BATCH_DELAY_MS = 340
const PHONE_CARD_BATCH_INTERVAL_MS = 24
const PHONE_CARD_BATCH_STEP = 5
const PHONE_HIDDEN_TRIM_DELAY_MS = 220
export const PHONE_SEEN_DEFER_MS = 320

interface NotificationCenterCardActions {
  readonly change: ReturnType<typeof useInboxCardState>["change"]
  readonly mute: ReturnType<typeof useInboxMute>
  readonly answer: ReturnType<typeof useInboxAnswer>
  readonly passkeys: ReturnType<typeof usePasskeyHub>
  readonly openRoom: (entry: InboxEntry) => void
  readonly openPage: (entry: InboxEntry, page: RoomBrowserPage) => void
  readonly openTargetAndMarkRead: (entry: InboxEntry) => void
  readonly nameFolder: (entry: InboxEntry, choiceId: string, path: string) => Promise<void>
  readonly offers: (entry: InboxEntry) => ReturnType<typeof offerActions>
}

/** Memoized per-card wrapper so active toggles and progressive batch flushes skip already-mounted cards (Row 1394). */
export const NotificationCenterCard = memo(function NotificationCenterCard({ entry, grouped, kernelsById, roomBrowser, hasOpenAssistant, actionsRef }: {
  readonly entry: InboxEntry
  readonly grouped: boolean
  readonly kernelsById: Readonly<Record<string, OutlineKernel | undefined>>
  readonly roomBrowser: RoomBrowserHost | undefined
  readonly hasOpenAssistant: boolean
  readonly actionsRef: RefObject<NotificationCenterCardActions>
}) {
  const item = (action: string, label: string, run: () => void) => (close: () => void) => <ActionControl key={action} action="notifications.card"><button type="button" role="menuitem" className="agent-option-choice" data-action={action} disabled={!entry.answerable} onClick={() => { close(); run() }}>{label}</button></ActionControl>
  const snooze = [
    item("snooze-hour", "Snooze for 1 hour", () => void actionsRef.current.change.run([entry], { snoozeUntilMs: Date.now() + 3_600_000 })),
    item("snooze-tomorrow", "Snooze until tomorrow", () => void actionsRef.current.change.run([entry], { snoozeUntilMs: tomorrowMorning(Date.now()) })),
  ]
  const isAssistantCard = entry.card.origin.kind === "assistant" || entry.card.origin.itemTarget?.kind === "open_assistant"
  const openOrigin = (close: () => void) => isAssistantCard && hasOpenAssistant
    ? <ActionControl key="open-assistant" action="notifications.card"><button type="button" role="menuitem" className="agent-option-choice" data-action="open-assistant" onClick={() => { close(); actionsRef.current.openTargetAndMarkRead(entry) }}>Open Assistant</button></ActionControl>
    : <ActionControl key="open-in-room" action="notifications.card"><button type="button" role="menuitem" className="agent-option-choice" data-action="open-in-room" onClick={() => { close(); actionsRef.current.openRoom(entry) }}>Open in Room</button></ActionControl>
  const rowMenu = (items: readonly ((close: () => void) => ReactNode)[]) => <MachineRowMenu label="More for this card">{close => items.map(render => render(close))}</MachineRowMenu>
  const installAppId = entry.card.kind === "needs_you"
    && entry.card.interaction.appInstall
    && typeof entry.card.interaction.appInstall.review["appId"] === "string"
    ? entry.card.interaction.appInstall.review["appId"]
    : null
  const storeCatalogView = useOptionalResource(storeCatalogResource, installAppId ? entry.kernel.id : null, undefined)
  const storeMatch = installAppId && storeCatalogView.state === "data"
    ? storeCatalogView.data.apps.find(candidate => candidate.appId === installAppId) ?? null
    : null
  const resolvedOrigin = storeMatch?.displayName && entry.card.origin.kind === "app"
    ? { ...entry.card.origin, label: storeMatch.displayName, appName: storeMatch.displayName }
    : entry.card.origin
  const originBadge = <OriginBadge origin={resolvedOrigin} machineName={machineDisplayName(entry.kernel)} kernelId={entry.kernel.id} kernelsById={kernelsById} roomTitle={entry.roomTitle} appIcon={storeMatch?.iconDataUrl ?? entry.appIcon} showMachine={!grouped} />
  // Row 2069: the opened notice detail covers/dims the group heading, so it always names its machine.
  const detailOriginBadge = grouped
    ? <OriginBadge origin={resolvedOrigin} machineName={machineDisplayName(entry.kernel)} kernelId={entry.kernel.id} kernelsById={kernelsById} roomTitle={entry.roomTitle} appIcon={storeMatch?.iconDataUrl ?? entry.appIcon} showMachine />
    : originBadge
  if (entry.card.kind === "notice") {
    const { notice } = entry.card
    if (isSavingStopped(entry)) return <NoticeRow
      cardId={entry.card.cardId}
      notice={notice}
      origin={null}
      originBadge={originBadge}
      detailOriginBadge={detailOriginBadge}
      held={!entry.answerable}
      onOpenLink={() => {}}
      standingAction={runtimeCardCopy.notify_person_notice_origin_agent.kernel_saving_stopped_action}
      onAction={() => actionsRef.current.openTargetAndMarkRead(entry)}
    />
    const agent = notice.agentName ?? "this agent"
    const isAppCard = entry.card.origin.kind === "app"
      || entry.card.origin.itemTarget?.kind === "open_app"
      || entry.card.origin.itemTarget?.kind === "open_phone"
      || entry.card.origin.itemTarget?.kind === "open_messages"
      || notice.agentId.startsWith("app-notify:")
    const hasDirectTarget = isAppCard || isAssistantCard
    const appLabel = entry.card.origin.appName ?? entry.card.origin.label
    const openAppMenu = (close: () => void) => (
      <ActionControl key="open-app" action="notifications.card"><button type="button" role="menuitem" className="agent-option-choice" data-action="open-app" onClick={() => { close(); actionsRef.current.openTargetAndMarkRead(entry) }}>
        {`Open ${appLabel}`}
      </button></ActionControl>
    )
    const items = [
      item("dismiss", "Dismiss", () => void actionsRef.current.change.run([entry], { dismiss: true })),
      item("read", notice.read ? "Mark unread" : "Mark read", () => void actionsRef.current.change.run([entry], { read: !notice.read })),
      ...snooze,
      ...(notice.origin === "agent" && entry.card.roomId !== "" ? [item("mute", entry.muted ? `Unmute ${agent}` : `Mute ${agent}`, () => void actionsRef.current.mute.run(entry, !entry.muted))] : []),
      ...(entry.card.roomId === "" ? (isAppCard ? [openAppMenu] : []) : [openOrigin]),
    ]
    const origin = (grouped ? [] : [entry.roomTitle, machineDisplayName(entry.kernel)]).filter(Boolean).join(" · ")
    return <NoticeRow
      cardId={entry.card.cardId}
      notice={notice}
      origin={origin}
      originBadge={originBadge}
      detailOriginBadge={detailOriginBadge}
      kindLabel={entry.card.origin.kind === "app" ? (entry.card.origin.appName ?? entry.card.origin.label) : undefined}
      held={!entry.answerable}
      onOpenLink={() => { if (!notice.read) void actionsRef.current.change.run([entry], { read: true }) }}
      onMarkRead={() => void actionsRef.current.change.run([entry], { read: true })}
      onDismiss={() => void actionsRef.current.change.run([entry], { dismiss: true })}
      onAction={notice.action?.kind === "sign_out_device" ? () => void actionsRef.current.change.run([entry], { signOut: true })
        : notice.action ? () => { actionsRef.current.openTargetAndMarkRead(entry) } : undefined}
      onOpenTarget={hasDirectTarget ? () => { actionsRef.current.openTargetAndMarkRead(entry) } : undefined}
      menu={rowMenu(items)}
    />
  }
  const actions: InteractionActions = {
    answer: async (interaction, choiceId, reply, files, username) => {
      // A path the machine does not take is corrected in its field, so this card waits for the answer instead of leaving at once.
      if (entry.card.roomId === "" && interaction.folderPick && reply !== undefined) return actionsRef.current.nameFolder(entry, choiceId, reply)
      if (!(await actionsRef.current.answer.run(entry, choiceId, reply, files, username))) throw new Error("The machine did not take your answer. Try again.")
    },
    ...actionsRef.current.offers(entry),
    sudo: async () => undefined,
    passkey: (sessionId, interactionId) => actionsRef.current.passkeys?.show(sessionId, interactionId, entry.kernel.id) ?? false,
    // Every Inbox card is the person's own, so the live page it asks about is theirs to see; the full tab is in its Room.
    browser: roomBrowser ? { host: roomBrowser, kernelId: entry.kernel.id, openFullTab: (tabId, generation, interactionId) => actionsRef.current.openPage(entry, { tabId, generation, ...(interactionId ? { interactionId } : {}) }) } : undefined,
  }
  const rawInteraction = entry.card.interaction
  const resolvedCopy = rawInteraction.cardType === "kernel_access_grant"
    ? resolveAccessCardCopy(rawInteraction.title ?? undefined, rawInteraction.message, entry.kernel.name)
    : null
  const interaction = resolvedCopy
    ? { ...rawInteraction, title: resolvedCopy.title ?? rawInteraction.title, message: resolvedCopy.message }
    : rawInteraction
  const menu = (_interaction: unknown, overflowActions: readonly ((close: () => void) => ReactNode)[] = []) => rowMenu([
    ...overflowActions,
    ...(overflowActions.length ? [() => <hr key="overflow-sep" className="center-menu-divider" />] : []),
    ...snooze,
    ...(entry.card.roomId === "kernel-access" || entry.card.roomId === "" ? [] : [openOrigin]),
  ])
  const roomName = grouped ? undefined : (entry.roomTitle ?? undefined)
  const machineName = grouped ? undefined : entry.kernel.name
  return <InteractionCards roomId={entry.card.roomId} interactions={[interaction]} actions={actions} roomTitle={entry.roomTitle ?? undefined} machineName={entry.kernel.name} held={!entry.answerable} renderCard={ctx => renderCenterInteractionCard(ctx, { origin: originBadge, roomName, machineName, held: !entry.answerable, actions, menu, appDisplayName: storeMatch?.displayName })} />
})

const noopOutlineSubscribe = () => () => {}

/** Subscribes to full live navigator outline (rooms/agents) only while Subscriptions or Sources tab is mounted. */
export function useLiveNotificationOutline(navigator: Navigator, fallback: readonly OutlineKernel[]): readonly OutlineKernel[] {
  const hasLiveStores = typeof navigator?.kernels?.subscribe === "function"
    && typeof navigator?.rooms?.subscribe === "function"
    && typeof navigator?.agents?.subscribe === "function"
  const kernels = useSyncExternalStore(
    hasLiveStores ? navigator.kernels.subscribe : noopOutlineSubscribe,
    () => (hasLiveStores ? navigator.kernels.get() : null),
  )
  const rooms = useSyncExternalStore(
    hasLiveStores ? navigator.rooms.subscribe : noopOutlineSubscribe,
    () => (hasLiveStores ? navigator.rooms.get() : null),
  )
  const agents = useSyncExternalStore(
    hasLiveStores ? navigator.agents.subscribe : noopOutlineSubscribe,
    () => (hasLiveStores ? navigator.agents.get() : null),
  )
  return useMemo(
    () => (kernels && rooms && agents ? navigatorOutline(kernels, rooms, agents) : fallback),
    [kernels, rooms, agents, fallback],
  )
}

const NotificationSubscriptionsTab = memo(function NotificationSubscriptionsTab({ navigator, kernels, selected, select, openTurn }: {
  readonly navigator: Navigator
  readonly kernels: readonly OutlineKernel[]
  readonly selected: string | null
  readonly select: (key: string | null) => void
  readonly openTurn: (entry: SubscriptionEntry, turn: NotificationTraceTurn) => void
}) {
  const liveKernels = useLiveNotificationOutline(navigator, kernels)
  const { entries: subscriptions, known, ...subscriptionActions } = usePersonSubscriptions(navigator, liveKernels, true)
  // A subscription made again for the same source and subscriber has a new id; the inspector that was open on it follows.
  const inspected = useRef<{ readonly link: string | null; readonly keys: ReadonlySet<string> }>({ link: null, keys: new Set() })
  useEffect(() => {
    const current = subscriptions.find(entry => entry.key === selected)
    if (current) { inspected.current = { link: subscriptionLink(current), keys: new Set(subscriptions.map(entry => entry.key)) }; return }
    const { link, keys } = inspected.current
    const successor = selected && link ? subscriptions.find(entry => !keys.has(entry.key) && subscriptionLink(entry) === link) : undefined
    if (successor) select(successor.key)
  }, [subscriptions, selected, select])
  return <SubscriptionsView navigator={navigator} entries={subscriptions} known={known} kernels={liveKernels} actions={subscriptionActions} selected={selected} select={select} openTurn={openTurn} />
})

const NotificationSourcesTab = memo(function NotificationSourcesTab({ navigator, kernels, notify, view, show }: {
  readonly navigator: Navigator
  readonly kernels: readonly OutlineKernel[]
  readonly notify: (message: string) => void
  readonly view: SourcesView
  readonly show: (view: SourcesView) => void
}) {
  const liveKernels = useLiveNotificationOutline(navigator, kernels)
  return <SourcesPane navigator={navigator} outline={liveKernels} notify={notify} view={view} show={show} />
})

export const NotificationCenterWindow = memo(function NotificationCenterWindow({ navigator, kernels, machines, entries, openRoom, openPage, openTurn, roomBrowser, notify, storage, principal = null, active = true, focusedCardId = null, onFocusedCardHandled }: {
  readonly navigator: Navigator
  readonly kernels: readonly OutlineKernel[]
  readonly machines: MachineContributions | undefined
  readonly entries: readonly InboxEntry[]
  readonly openRoom: (entry: InboxEntry) => void
  readonly openPage: (entry: InboxEntry, page: RoomBrowserPage) => void
  readonly openTurn: (entry: SubscriptionEntry, turn: NotificationTraceTurn) => void
  readonly roomBrowser: RoomBrowserHost | undefined
  readonly notify: (message: string) => void
  readonly storage?: ClientStorage
  readonly principal?: string | null
  readonly focusedCardId?: string | null
  readonly onFocusedCardHandled?: (() => void) | undefined
  readonly active?: boolean
}) {
  const phone = useCompact()
  useHeadStyle("notification-center", notificationCenterHeadStyles)
  const viewRef = useRef<HTMLDivElement | null>(null)
  useFastTouchTap(viewRef, Boolean(phone && active), ".view-tab, .center-filter-menu-button, .center-group-toggle", ".window-body")
  const listRef = useRef<HTMLDivElement | null>(null)
  const scrollTopRef = useRef(0)
  const activeRef = useRef(active)
  activeRef.current = active
  const [folded, setFolded] = useState<ReadonlySet<string>>(new Set())
  const [grouped, setGrouped] = useState(false)
  const [tab, setTab] = useKeptTab("notification-center", centerTabs)
  const [machineFilter, setMachineFilter] = useState<KernelId | "all">("all")
  const [originFilter, setOriginFilter] = useState<OriginFilter>("all")
  const [openFilter, setOpenFilter] = useState<"machine" | "origin" | null>(null)
  const machineTriggerRef = useRef<HTMLButtonElement | null>(null)
  const originTriggerRef = useRef<HTMLButtonElement | null>(null)
  const [sources, setSources] = useState<SourcesView>({ kind: "list" })
  const [selected, setSelected] = useState<string | null>(null)
  const [, bump] = useState(0)
  // On phone, mount only enough cards to fill the first viewport + scroll buffer on Frame 1 so cold
  // opening a 24+ card inbox paints immediately, then flush off-screen cards after the slide-in settles (Row 1394).
  const [phoneRenderLimit, setPhoneRenderLimit] = useState<number>(() => (phone ? INITIAL_PHONE_CARDS : Number.POSITIVE_INFINITY))

  const answer = useInboxAnswer(navigator)
  const Inbox = machines?.Inbox
  const [extraCards, setExtraCards] = useState<import("react").ReactNode>(null)
  const unconfirmed = useUnconfirmedInboxes(kernels)
  const { change } = useInboxCardState(navigator)
  const mute = useInboxMute(navigator)
  const appRules = usePersonInboxAppRules(kernels, machineFilter)
  const [notificationPrefs] = useNotificationPreferences(storage, principal)
  const openAccounts = useContext(OpenAccountsContext)
  const openSoftwareUpdate = useContext(OpenSoftwareUpdateContext)
  const personNotices = useContext(PersonNoticesContext)
  const openMessages = useContext(OpenMessagesContext)
  const openPhone = useContext(OpenPhoneContext)
  const openApp = useContext(OpenAppContext)
  const kioskLink = useContext(KioskLinkContext)
  const [offerNotices, setOfferNotices] = useState<readonly OfferNotice[]>([])
  const openAssistant = useContext(OpenAssistantContext)

  const listedMachines = useMemo(() => kernels.filter(kernel => kernel.availability.listed), [kernels])
  const kernelsById = useMemo(() => Object.fromEntries(kernels.map(kernel => [kernel.id, kernel])) as Readonly<Record<string, OutlineKernel | undefined>>, [kernels])
  const effectiveMachineFilter: KernelId | "all" =
    machineFilter === "all" || listedMachines.some(k => k.id === machineFilter) ? machineFilter : "all"

  const originOptions = useMemo(() => {
    const appEntries = new Map<string, string>()
    for (const rule of appRules) appEntries.set(rule.appId, rule.displayName)
    for (const entry of entries) {
      if (entry.card.origin.kind === "app" && entry.card.origin.appId) {
        appEntries.set(entry.card.origin.appId, entry.card.origin.appName ?? entry.card.origin.label)
      }
    }
    const list: { readonly value: OriginFilter; readonly label: string; readonly icon: string | null }[] = [
      { value: "all", label: "Everything", icon: "bell" },
      { value: "room_agent", label: "Room agents", icon: "agent" },
      { value: "assistant", label: "Assistant", icon: "star" },
      ...[...appEntries.entries()].map(([appId, label]) => ({
        value: `app:${appId}` as OriginFilter,
        label,
        icon: originIconName({ kind: "app", label, appId, appName: label, agentId: null, agentName: null, roomTitle: null, itemTarget: null }),
      })),
      { value: "chariox", label: "Chariox", icon: "bolt" },
    ]
    return list
  }, [appRules, entries])
  const selectedMachine = effectiveMachineFilter === "all"
    ? null
    : listedMachines.find(machine => machine.id === effectiveMachineFilter) ?? null
  const selectedMachineLabel = selectedMachine ? machineDisplayName(selectedMachine) : "All machines"
  const selectedOriginOption = originOptions.find(option => option.value === originFilter) ?? originOptions[0]!

  const visibleEntries = useMemo(
    () => entries.filter(entry => {
      if (entry.card.kind !== "notice") return true
      const kind = entry.card.origin.kind
      if (kind === "room_agent" || kind === "assistant" || kind === "chariox") {
        return notificationPrefs.kinds[kind].enabled
      }
      return true
    }),
    [entries, notificationPrefs],
  )

  const filtered = useMemo(
    () => visibleEntries.filter(entry =>
      (effectiveMachineFilter === "all" || entry.kernel.id === effectiveMachineFilter)
      && matchesOriginFilter(entry, originFilter)),
    [visibleEntries, effectiveMachineFilter, originFilter],
  )

  const { reconnecting, needsYou, appCards, information, unread } = useMemo(() => {
    const reconnectingList: InboxEntry[] = []
    const needsYouList: InboxEntry[] = []
    const appCardsList: InboxEntry[] = []
    const informationList: InboxEntry[] = []
    const unreadList: InboxEntry[] = []
    for (const entry of filtered) {
      if (entry.reconnecting) {
        reconnectingList.push(entry)
        continue
      }
      const needs = entry.card.kind === "needs_you" || isPersonAction(entry)
      const isApp = isAppNotification(entry)
      if (needs) needsYouList.push(entry)
      if (isApp) appCardsList.push(entry)
      if (!needs && !isApp) {
        informationList.push(entry)
        if (entry.card.kind === "notice" && !entry.card.notice.read) unreadList.push(entry)
      }
    }
    return { reconnecting: reconnectingList, needsYou: needsYouList, appCards: appCardsList, information: informationList, unread: unreadList }
  }, [filtered])

  const effectiveRenderLimit = phone && !grouped && tab === "inbox" ? phoneRenderLimit : Number.POSITIVE_INFINITY
  const totalSectionCards = needsYou.length + appCards.length + information.length + reconnecting.length
  const progressivePending = effectiveRenderLimit < totalSectionCards
  const progressivePendingRef = useRef(progressivePending)
  progressivePendingRef.current = progressivePending
  useEffect(() => {
    if (!active || !progressivePending) return
    let frame = 0
    const view = listRef.current?.ownerDocument.defaultView
    const raf = typeof view?.requestAnimationFrame === "function"
      ? (cb: FrameRequestCallback) => view.requestAnimationFrame(cb)
      : typeof requestAnimationFrame === "function" ? requestAnimationFrame : null
    const caf = typeof view?.cancelAnimationFrame === "function"
      ? (id: number) => view.cancelAnimationFrame(id)
      : typeof cancelAnimationFrame === "function" ? cancelAnimationFrame : null
    const step = () => {
      setPhoneRenderLimit(current => {
        const next = current + PHONE_CARD_BATCH_STEP
        return next >= totalSectionCards ? Number.POSITIVE_INFINITY : next
      })
    }
    const scheduleFrame = () => {
      if (raf) frame = raf(step)
      else step()
    }
    const delay = phoneRenderLimit === INITIAL_PHONE_CARDS ? PHONE_CARD_BATCH_DELAY_MS : PHONE_CARD_BATCH_INTERVAL_MS
    const timer = setTimeout(scheduleFrame, delay)
    return () => {
      clearTimeout(timer)
      if (frame && caf) caf(frame)
    }
  }, [active, progressivePending, phoneRenderLimit, totalSectionCards])

  const hasInboxList = tab === "inbox" && (visibleEntries.length > 0 || offerNotices.length > 0 || Boolean(extraCards) || unconfirmed.length > 0)
  // Track the real enclosing .window-body scroll container so deep scroll positions are never trimmed
  // while hidden (even if content-visibility:hidden reports 0) and scrolling immediately flushes cards.
  useEffect(() => {
    if (!phone || !hasInboxList) return
    const scroller = listRef.current?.closest<HTMLElement>(".window-body") ?? listRef.current
    if (!scroller) return
    if (activeRef.current && scrollTopRef.current > 0) scrollTopRef.current = scroller.scrollTop
    const onScroll = () => {
      if (!activeRef.current) return
      scrollTopRef.current = scroller.scrollTop
      setPhoneRenderLimit(current => Number.isFinite(current) ? Number.POSITIVE_INFINITY : current)
    }
    const onTouchMove = () => {
      if (!activeRef.current || !progressivePendingRef.current) return
      progressivePendingRef.current = false
      setPhoneRenderLimit(current => Number.isFinite(current) ? Number.POSITIVE_INFINITY : current)
    }
    scroller.addEventListener("scroll", onScroll, { passive: true })
    scroller.addEventListener("touchmove", onTouchMove, { passive: true })
    return () => {
      scroller.removeEventListener("scroll", onScroll)
      scroller.removeEventListener("touchmove", onTouchMove)
    }
  }, [phone, hasInboxList])

  // Trim off-screen cards after a phone window is hidden at the top of the inbox so warm reveals
  // un-hide only the first viewport instead of styling and painting 24+ cards on Frame 1 (Row 1394).
  useEffect(() => {
    if (!phone || active || phoneRenderLimit <= INITIAL_PHONE_CARDS) return
    const timer = setTimeout(() => {
      const scroller = listRef.current?.closest<HTMLElement>(".window-body") ?? listRef.current
      if (Math.max(scrollTopRef.current, scroller?.scrollTop ?? 0) <= 24) {
        setPhoneRenderLimit(INITIAL_PHONE_CARDS)
      }
    }, PHONE_HIDDEN_TRIM_DELAY_MS)
    return () => clearTimeout(timer)
  }, [phone, active, phoneRenderLimit])

  const { shownNeedsYou, shownAppCards, shownInformation, shownReconnecting } = useMemo(() => {
    if (!Number.isFinite(effectiveRenderLimit)) {
      return { shownNeedsYou: needsYou, shownAppCards: appCards, shownInformation: information, shownReconnecting: reconnecting }
    }
    let remaining = effectiveRenderLimit
    const take = (items: readonly InboxEntry[]) => {
      if (remaining >= items.length) {
        remaining -= items.length
        return items
      }
      if (remaining <= 0) return [] as readonly InboxEntry[]
      const slice = items.slice(0, remaining)
      remaining = 0
      return slice
    }
    return {
      shownNeedsYou: take(needsYou),
      shownAppCards: take(appCards),
      shownInformation: take(information),
      shownReconnecting: take(reconnecting),
    }
  }, [effectiveRenderLimit, needsYou, appCards, information, reconnecting])

  const visibleQuestionItems = useMemo(() => {
    if (!active || tab !== "inbox") return [] as readonly { readonly key: string; readonly interactionId: string }[]
    return shownNeedsYou
      .filter(entry =>
        entry.card.kind === "needs_you"
        && entry.answerable
        && (!phone || !grouped || !folded.has(inboxGroupKey(entry))),
      )
      .map(entry => ({
        key: entry.key,
        interactionId: entry.card.kind === "needs_you" ? entry.card.interaction.id : "",
      }))
  }, [active, tab, shownNeedsYou, phone, grouped, folded])
  useInboxQuestionsOnScreen(viewRef, visibleQuestionItems)

  // Row 1386: unlocking from a lock-screen notification card without an external app/room target
  // opens Notifications focused directly on that card rather than the top of Inbox.
  useEffect(() => {
    if (!focusedCardId) return
    if (tab !== "inbox") setTab("inbox")
    if (machineFilter !== "all" || originFilter !== "all") {
      setMachineFilter("all")
      setOriginFilter("all")
    }
    const root = viewRef.current
    if (!root) return
    const target = [...root.querySelectorAll<HTMLElement>("[data-card-id]")].find(el => el.getAttribute("data-card-id") === focusedCardId)
    if (!target) {
      const settled = tab === "inbox" && machineFilter === "all" && originFilter === "all" && !Number.isFinite(effectiveRenderLimit)
      // A phone draws the first cards only until it is scrolled: the one asked for may be further down.
      if (!settled) setPhoneRenderLimit(Number.POSITIVE_INFINITY)
      // Hidden by the person's own choice or in a folded group: the Inbox is open, and the other tabs stay free.
      else onFocusedCardHandled?.()
      return
    }
    target.setAttribute("data-focused-card", "true")
    if (typeof target.scrollIntoView === "function") target.scrollIntoView({ block: "center" })
    if (!target.hasAttribute("tabindex")) target.setAttribute("tabindex", "-1")
    target.focus({ preventScroll: true })
    onFocusedCardHandled?.()
  }, [focusedCardId, tab, machineFilter, originFilter, filtered, effectiveRenderLimit, onFocusedCardHandled])

  // Opening the Notification Center records `seen_at_ms` once on visible unseen non-App notices (starting 24h retention without dismissing).
  // On phone, defer past the slide-in transition so optimistic + reply Inbox updates never stall the opening animation (Row 1394).
  const markedSeenRef = useRef<Set<string>>(new Set())
  useEffect(() => {
    if (!active || tab !== "inbox") return
    const unseen = filtered.filter(entry =>
      !entry.reconnecting
      && entry.answerable
      && entry.card.kind === "notice"
      && !isAppNotification(entry)
      && entry.card.notice.seenAtMs === null
      && !markedSeenRef.current.has(entry.key))
    if (unseen.length === 0) return
    const markSeen = () => {
      const pending = unseen.filter(entry => !markedSeenRef.current.has(entry.key))
      if (pending.length === 0) return
      for (const entry of pending) markedSeenRef.current.add(entry.key)
      void change.run(pending, { seen: true })
    }
    if (!phone) {
      markSeen()
      return
    }
    const timer = setTimeout(markSeen, PHONE_SEEN_DEFER_MS)
    return () => clearTimeout(timer)
  }, [active, tab, filtered, change, phone])

  // A critical approval answers with the kernel's passkey prompt, so the center follows the prompts of every kernel that waits for the person.
  const passkeys = usePasskeyHub()
  const askingKernels = [...new Set(needsYou.map(entry => entry.kernel.id))].join("\n")
  useEffect(() => {
    const releases = passkeys ? askingKernels.split("\n").filter(Boolean).map(kernelId => passkeys.retain(kernelId as KernelId)) : []
    return () => releases.forEach(release => release())
  }, [passkeys, askingKernels])

  const targetHandlers = { openRoom, openAssistant, openPhone, openMessages, openApp, openAccounts, openSoftwareUpdate }
  const turnOnBatterySaving = useTurnOnBatterySaving(navigator, notify)
  const openTargetAndMarkRead = (entry: InboxEntry) => {
    if (entry.card.kind === "notice" && entry.card.notice.action?.kind === "turn_on_battery_saving") {
      void turnOnBatterySaving.run(entry.kernel.id)
      return
    }
    const opened = openInboxTarget(entry, targetHandlers)
    if (opened && !isSavingStopped(entry)) personNotices?.opened(entry)
  }
  const offers = (entry: InboxEntry) => offerActions({
    kioskLink,
    ...appOfferTransport(navigator, entry.kernel.id, entry.card.roomId),
    keep: notice => setOfferNotices(keepNotice(notice)),
  })
  const nameFolder = (entry: InboxEntry, choiceId: string, path: string) => answerInboxCard(navigator, entry, choiceId, path)
  const cardActionsRef = useRef<NotificationCenterCardActions>({ change, mute, answer, passkeys, openRoom, openPage, openTargetAndMarkRead, nameFolder, offers })
  cardActionsRef.current = { change, mute, answer, passkeys, openRoom, openPage, openTargetAndMarkRead, nameFolder, offers }
  const hasOpenAssistant = Boolean(openAssistant)

  const card = (entry: InboxEntry) => (
    <NotificationCenterCard
      key={entry.key}
      entry={entry}
      grouped={grouped}
      kernelsById={kernelsById}
      roomBrowser={roomBrowser}
      hasOpenAssistant={hasOpenAssistant}
      actionsRef={cardActionsRef}
    />
  )

  const clearableEntries = (items: readonly InboxEntry[]) => items.filter(entry => entry.card.kind === "notice" && entry.answerable && !isSavingStopped(entry))

  const list = (shown: readonly InboxEntry[], allowGroupClear: boolean) => {
    if (!grouped) return <div className="center-card-grid">{shown.map(card)}</div>
    const groups = new Map<string, InboxEntry[]>()
    for (const entry of shown) {
      const key = inboxGroupKey(entry)
      groups.set(key, [...(groups.get(key) ?? []), entry])
    }
    return [...groups].map(([key, group]) => {
      const clearable = allowGroupClear ? clearableEntries(group) : []
      return <div key={key} role="group" aria-label={key} className="center-group-section">
        <div className="center-group-header">
          {phone
            ? <ActionControl action="notifications.view"><button className="nav-row" aria-expanded={!folded.has(key)} onClick={() => setFolded(before => {
                const after = new Set(before); if (after.has(key)) after.delete(key); else after.add(key); return after
              })}>{key}</button></ActionControl>
            : <p className="center-group">{key}</p>}
          {clearable.length > 0 ? <button type="button" className="button-secondary" data-action="clear-group" onClick={() => void change.run(clearable, { dismiss: true })}>Clear</button> : null}
        </div>
        {(!phone || !folded.has(key)) && <div className="center-card-grid">{group.map(card)}</div>}
      </div>
    })
  }
  const needsRememberedInbox = navigator.data !== undefined && entries.length === 0 && !extraCards && listedMachines.length > 0
  useEffect(() => {
    if (!needsRememberedInbox) return
    return navigator.data?.subscribe(() => bump(v => v + 1))
  }, [navigator.data, needsRememberedInbox])
  let inboxReady = !needsRememberedInbox
  if (needsRememberedInbox) {
    const rememberedByKernel = new Map<KernelId, PersonInbox>()
    for (const kernel of listedMachines) {
      const view = navigator.data?.view(personInboxResource, kernel.id, undefined)
      if (view?.state === "data") rememberedByKernel.set(kernel.id, view.data)
    }
    const hasVisibleRemembered = inboxEntries(listedMachines, rememberedByKernel, Date.now()).length > 0
    inboxReady = !hasVisibleRemembered && rememberedByKernel.size > 0
  }

  const hasActiveFilter = effectiveMachineFilter !== "all" || originFilter !== "all"
  const inboxWaitingCount = useMemo(() => waitingCount(visibleEntries), [visibleEntries])

  useSettingsCommands(viewRef, envelope => {
    const cmd = envelope.command
    if (cmd.kind === "notificationsView") {
      envelope.handled = true
      if (cmd.tab) { setOpenFilter(null); setTab(cmd.tab); if (cmd.tab === "sources") setSources({ kind: "list" }) }
      if (cmd.grouped !== undefined) setGrouped(cmd.grouped)
      envelope.detail = { tab: cmd.tab ?? tab, grouped: cmd.grouped ?? grouped }
    } else if (cmd.kind === "notificationsSource") {
      if (cmd.action === "new") {
        envelope.handled = true
        setTab("sources")
        setSources({ kind: "prompt" })
        envelope.detail = { tab: "sources", view: "prompt" }
      } else if (cmd.action === "cancel") {
        envelope.handled = true
        setSources({ kind: "list" })
        envelope.detail = { view: "list" }
      }
    } else if (cmd.kind === "notificationsCard") {
      if (cmd.action === "mark_all_read") {
        envelope.handled = true
        envelope.detail = { marked: unread.length }
        if (unread.length > 0) envelope.pending = change.run(unread, { read: true }).then(() => undefined)
        return
      }
      if (!cmd.cardId) return
      const target = entries.find(entry => entry.card.cardId === cmd.cardId && (!cmd.kernelId || entry.kernel.id === cmd.kernelId))
      if (!target) return
      if (cmd.action === "open_in_room") {
        envelope.handled = true
        openRoom(target)
        envelope.detail = { card_id: cmd.cardId, opened: true }
        return
      }
      if (!target.answerable) { envelope.handled = true; envelope.code = "card_unanswerable"; envelope.message = "This card's machine is currently reconnecting."; return }
      if (cmd.action === "mark_read" || cmd.action === "mark_unread") {
        envelope.handled = true
        envelope.detail = { card_id: cmd.cardId, read: cmd.action === "mark_read" }
        envelope.pending = change.run([target], { read: cmd.action === "mark_read" }).then(() => undefined)
      } else if (cmd.action === "snooze_hour" || cmd.action === "snooze_tomorrow") {
        const until = cmd.action === "snooze_hour" ? Date.now() + 3_600_000 : tomorrowMorning(Date.now())
        envelope.handled = true
        envelope.detail = { card_id: cmd.cardId, snoozeUntilMs: until }
        envelope.pending = change.run([target], { snoozeUntilMs: until }).then(() => undefined)
      } else if (cmd.action === "mute" || cmd.action === "unmute") {
        if (target.card.kind !== "notice" || target.card.notice.origin !== "agent") {
          envelope.handled = true; envelope.code = "not_mutable"; envelope.message = "Only agent notices can be muted."; return
        }
        envelope.handled = true
        envelope.detail = { card_id: cmd.cardId, muted: cmd.action === "mute" }
        envelope.pending = mute.run(target, cmd.action === "mute").then(() => undefined)
      }
    }
  })
  return <div ref={viewRef} className="machines-view workflow-settings center-view" data-notification-center {...cachedViewMarks("notifications", inboxReady)}>
    {Inbox ? <Inbox kernels={kernels} onChange={setExtraCards} /> : null}
    <div className="view-tabs machines-tabs"><div className="machines-tablist" role="tablist" aria-label="Notification center">
      <ActionControl action="notifications.view"><button type="button" className="view-tab" role="tab" data-center-tab="inbox" aria-selected={tab === "inbox"} onClick={() => { setOpenFilter(null); setTab("inbox") }}><span>Inbox</span>{inboxWaitingCount ? <small className="nav-row-count">{inboxWaitingCount}</small> : null}</button></ActionControl>
      <ActionControl action="notifications.view"><button type="button" className="view-tab" role="tab" data-center-tab="subscriptions" aria-selected={tab === "subscriptions"} onClick={() => { setOpenFilter(null); setTab("subscriptions") }}><span>Subscriptions</span></button></ActionControl>
      <ActionControl action="notifications.view"><button type="button" className="view-tab" role="tab" data-center-tab="sources" aria-selected={tab === "sources"} onClick={() => { setOpenFilter(null); setTab("sources"); setSources({ kind: "list" }) }}><span>Sources</span></button></ActionControl></div>
      {tab === "sources" ? <ActionControl action="notifications.source"><button type="button" className="window-action machines-action" aria-label="New source" data-tooltip="New source" data-phone-section="new-source" data-action="new-source" aria-pressed={sources.kind !== "list"} onClick={() => setSources(sources.kind === "list" ? { kind: "prompt" } : { kind: "list" })}><Icon name="plus" /></button></ActionControl> : null}
      {tab === "inbox" && !phone ? <ActionControl action="notifications.view"><button type="button" className="window-action machines-action" data-phone-section="group-inbox" data-action="group" aria-pressed={grouped} aria-label="Group by machine and Room" data-tooltip={grouped ? "Newest first" : "Group by machine and Room"} onClick={() => setGrouped(value => !value)}><Icon name="overview" /></button></ActionControl> : null}
    </div>
    {tab === "sources" ? <NotificationSourcesTab navigator={navigator} kernels={kernels} notify={notify} view={sources} show={setSources} />
      : tab === "subscriptions" ? <NotificationSubscriptionsTab navigator={navigator} kernels={kernels} selected={selected} select={setSelected} openTurn={openTurn} />
      : visibleEntries.length === 0 && !offerNotices.length && !extraCards && !unconfirmed.length ? <PlaceholderView icon="bell" title="Nothing needs you" line="Cards from every Room, App, and machine show up here." role="tabpanel" />
      : <div ref={listRef} className="center-list" role="tabpanel"
          onScroll={progressivePending ? () => setPhoneRenderLimit(Number.POSITIVE_INFINITY) : undefined}
          onTouchStart={progressivePending ? () => setPhoneRenderLimit(Number.POSITIVE_INFINITY) : undefined}>
        <div className="center-filters" role="group" aria-label="Filter notifications">
          <button
            ref={machineTriggerRef}
            type="button"
            className={`prompt-setting center-filter-menu-button${effectiveMachineFilter !== "all" ? " is-filtered" : ""}`}
            data-filter-menu="machine"
            data-value={effectiveMachineFilter}
            aria-label="Filter by machine"
            aria-haspopup="menu"
            aria-expanded={openFilter === "machine"}
            onClick={() => setOpenFilter(current => current === "machine" ? null : "machine")}
          >
            <MachineName name={selectedMachineLabel} className="center-filter-menu-label" />
            <Icon name="chevron" className="center-filter-chevron" />
          </button>
          <button
            ref={originTriggerRef}
            type="button"
            className={`prompt-setting center-filter-menu-button${originFilter !== "all" ? " is-filtered" : ""}`}
            data-filter-menu="origin"
            data-value={originFilter}
            aria-label="Filter by source"
            aria-haspopup="menu"
            aria-expanded={openFilter === "origin"}
            onClick={() => setOpenFilter(current => current === "origin" ? null : "origin")}
          >
            {selectedOriginOption.value !== "all" && selectedOriginOption.icon ? <Icon name={selectedOriginOption.icon} className="center-origin-icon" /> : null}
            <span className="center-filter-menu-label">{selectedOriginOption.label}</span>
            <Icon name="chevron" className="center-filter-chevron" />
          </button>
          {phone ? <ActionControl action="notifications.view"><button type="button" className="window-action center-group-toggle" data-action="group" aria-pressed={grouped} aria-label="Group by machine and Room" data-tooltip={grouped ? "Newest first" : "Group by machine and Room"} onClick={() => setGrouped(value => !value)}><Icon name="overview" /></button></ActionControl> : null}
          {openFilter === "machine" && machineTriggerRef.current ? (
            <DictationMenu trigger={machineTriggerRef.current} label="Filter by machine" below align="left" className="center-filter-menu" close={() => setOpenFilter(null)}>
              <button
                type="button"
                role="menuitemradio"
                className={`nav-row nav-row-primary center-filter-option${effectiveMachineFilter === "all" ? " active" : ""}`}
                aria-checked={effectiveMachineFilter === "all"}
                data-machine-filter="all"
                onClick={() => { setMachineFilter("all"); setOpenFilter(null); machineTriggerRef.current?.focus() }}
              >
                <span>All machines</span>
              </button>
              {listedMachines.map(machine => {
                const active = effectiveMachineFilter === machine.id
                return (
                  <button
                    key={machine.id}
                    type="button"
                    role="menuitemradio"
                    className={`nav-row nav-row-primary center-filter-option${active ? " active" : ""}`}
                    aria-checked={active}
                    data-machine-filter={machine.id}
                    onClick={() => { setMachineFilter(machine.id); setOpenFilter(null); machineTriggerRef.current?.focus() }}
                  >
                    <MachineName name={machineDisplayName(machine)} />
                  </button>
                )
              })}
            </DictationMenu>
          ) : null}
          {openFilter === "origin" && originTriggerRef.current ? (
            <DictationMenu trigger={originTriggerRef.current} label="Filter by source" below align="left" className="center-filter-menu" close={() => setOpenFilter(null)}>
              {originOptions.map(option => {
                const active = originFilter === option.value
                return (
                  <button
                    key={option.value}
                    type="button"
                    role="menuitemradio"
                    className={`nav-row nav-row-primary center-filter-option${active ? " active" : ""}`}
                    aria-checked={active}
                    data-origin-filter={option.value}
                    onClick={() => { setOriginFilter(option.value); setOpenFilter(null); originTriggerRef.current?.focus() }}
                  >
                    {option.icon ? <Icon name={option.icon} className="center-origin-icon" /> : null}
                    <span>{option.label}</span>
                  </button>
                )
              })}
            </DictationMenu>
          ) : null}
        </div>
        {hasActiveFilter && filtered.length === 0
          ? <p className="workflow-settings-muted" data-empty-filter>No notifications match these filters.</p>
          : <>
            {offerNotices.length ? <OfferNotices notices={offerNotices} onDismiss={id => setOfferNotices(current => current.filter(item => item.id !== id))} copy={text => { void window.navigator.clipboard?.writeText(text) }} /> : null}
            {shownNeedsYou.length ? <section className="workflow-settings-section" aria-label="Needs you"><header><span>Needs you</span></header>{list(shownNeedsYou, false)}</section>
              : needsYou.length ? null : unconfirmed.length ? <p className="workflow-settings-muted" data-inbox-unconfirmed>{waitingFor(unconfirmed)}</p> : <p className="workflow-settings-muted">Nothing needs you.</p>}
            {shownAppCards.length ? <section className="workflow-settings-section" aria-label="Apps"><header><span>Apps</span><div className="center-section-actions"><button type="button" className="button-secondary" data-action="clear-apps" disabled={clearableEntries(appCards).length === 0} onClick={() => void change.run(clearableEntries(appCards), { dismiss: true })}>Clear</button></div></header>{list(shownAppCards, true)}</section> : null}
            {shownInformation.length ? <section className="workflow-settings-section" aria-label="For your information"><header><span>For your information</span><div className="center-section-actions"><ActionControl action="notifications.card"><button type="button" className="button-secondary" data-action="read-all" disabled={unread.length === 0} onClick={() => void change.run(unread, { read: true })}>Mark all read</button></ActionControl><button type="button" className="button-secondary" data-action="clear-notices" disabled={clearableEntries(information).length === 0} onClick={() => void change.run(clearableEntries(information), { dismiss: true })}>Clear</button></div></header>{list(shownInformation, true)}</section> : null}
            {shownReconnecting.length ? <section className="workflow-settings-section" aria-label="Reconnecting"><header><span>Reconnecting</span></header>{list(shownReconnecting, false)}</section> : null}
            {!hasActiveFilter ? extraCards : null}
          </>}
      </div>}
  </div>
})
