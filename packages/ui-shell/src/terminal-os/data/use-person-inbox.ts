// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Inbox over the person's machines (OSS docs/NOTIFICATION_CENTER_PLAN.md sections 4 and 17): each listed kernel's own cards,
// read from its resource feed, merged newest first independent of the selected machine. Cloud knows no card; no kernel knows another's.
import { useEffect, useMemo, useRef, useState } from "react"
import {
  desktopAppsResource,
  personInboxResource,
  setInboxCardStateRequest,
  savingStopped,
  savingStoppedNotice,
  type AppNotificationRule,
  type AppNotificationRuleEntry,
  type DesktopApp,
  type InboxCardChange,
  type KernelId,
  type Navigator,
  type OutlineKernel,
  type PersonInbox,
  type PersonInboxCard,
} from "@chariox/terminal-domain"

import { useActionFailureNotice, type ActionFailureNotifier } from "./data-context.js"
import { useOptimisticMultiResourceAction } from "./use-action.js"
import { useOptionalHolders } from "./use-resource.js"
import { useMinuteNow } from "../minute-tick.js"
import { sameOutlineKernelChoices } from "../kernel-status.js"

/** How long a dropped machine's cards stay, under Reconnecting with their actions off (section 4.5). */
export const reconnectingKeepMs = 10 * 60_000

export interface InboxEntry {
  readonly key: string
  readonly kernel: OutlineKernel
  readonly card: PersonInboxCard
  readonly roomTitle: string | null
  /** The machine's connection dropped: the card is shown, but cannot be answered until it is back. */
  readonly reconnecting: boolean
  /** The card can be answered now. */
  readonly answerable: boolean
  /** The card's agent is muted: its notices arrive read. */
  readonly muted: boolean
  /** Kernel-projected per-App notification rule matched to this card, if any. */
  readonly appMode?: AppNotificationRule
  /** Installed App icon data URL when this card came from an installed App. */
  readonly appIcon?: string | null
  /** Additional duplicate kernel card_ids collapsed into this entry so dismiss/read/snooze clears all of them together. */
  readonly duplicateCardIds?: readonly string[]
  /** The person's other connected machines that show the same card, so a change clears it on all of them. */
  readonly alsoOn?: readonly KernelId[]
}

/** The question whether to turn battery saving on belongs to the device whose battery is short: no other screen that shows its machine asks it. */
export const askedOnThisDevice = (entry: InboxEntry, localKernelId: KernelId | null): boolean =>
  entry.card.kind !== "notice" || entry.card.notice.action?.kind !== "turn_on_battery_saving" || entry.kernel.id === localKernelId

/** Needs-you cards that are not snoozed. */
export const needsYouCount = (entries: readonly InboxEntry[]): number => entries.filter(entry => entry.card.kind === "needs_you").length

/** Whether an Inbox entry is an App notification (Phone, Messages, Mail, or an installed App). */
export const isAppNotification = (entry: InboxEntry): boolean => entry.card.kind === "notice" && entry.card.origin.kind === "app"

/** The notices the person asked an agent to send (`chariox.notify_person`) and has not read. */
export const unreadNotices = (entries: readonly InboxEntry[]): readonly InboxEntry[] =>
  entries.filter(entry => !entry.reconnecting && entry.card.kind === "notice" && !isAppNotification(entry) && !isPersonAction(entry) && !entry.card.notice.read)

/** Unread App notifications (Phone missed calls, Messages SMS, Mail, installed Apps). */
export const unreadAppNotifications = (entries: readonly InboxEntry[]): readonly InboxEntry[] =>
  entries.filter(entry => !entry.reconnecting && isAppNotification(entry) && entry.card.kind === "notice" && !entry.card.notice.read)

/** The notice of a machine that can no longer save (row 2135): it stands first until the machine saves again, whatever is pressed. */
export const isSavingStopped = (entry: InboxEntry): boolean =>
  entry.card.kind === "notice" && entry.card.notice.origin === "kernel" && savingStoppedNotice(entry.card.cardId)

/** A kernel notice that asks the person to act (sign in to an account, a machine that can no longer save): a person action, so it waits for them as a needs-you card does. */
export const isPersonAction = (entry: InboxEntry): boolean =>
  isSavingStopped(entry)
  || entry.card.kind === "notice"
  && entry.card.notice.origin === "kernel"
  && entry.card.notice.action?.kind === "provider_sign_in"
  && !entry.card.notice.read

/** The Notification center tile's badge and its Inbox count: needs-you cards, account sign-ins, unread App notifications, and unread notices. */
export const waitingCount = (entries: readonly InboxEntry[]): number =>
  needsYouCount(entries)
  + entries.filter(entry => !entry.reconnecting && isPersonAction(entry)).length
  + unreadAppNotifications(entries).length
  + unreadNotices(entries).length

const cardTime = (card: PersonInboxCard): number => {
  switch (card.kind) {
    case "needs_you": return card.interaction.requestedAtMs
    case "notice": return card.notice.createdAtMs
  }
}

function findInboxRoomTitle(kernel: OutlineKernel, roomId: string): string | null {
  for (const project of kernel.projects) {
    for (const entry of project.rooms) {
      if (entry.room.id === roomId) return entry.room.title
    }
  }
  return null
}

/** True when kernel outline changes cannot alter any visible InboxEntry (ignoring heartbeats and unrelated room/agent churn). */
export function sameInboxKernelInputs(
  prev: readonly OutlineKernel[],
  next: readonly OutlineKernel[],
  byKernel: ReadonlyMap<KernelId, PersonInbox>,
  now: number,
): boolean {
  if (prev === next) return true
  if (!sameOutlineKernelChoices(prev, next)) return false
  for (let i = 0; i < next.length; i++) {
    const a = prev[i]!
    const b = next[i]!
    if (!b.availability.listed) continue
    const inbox = byKernel.get(b.id)
    if (!inbox || inbox.cards.length === 0) continue
    if (a.projects === b.projects) continue
    for (const card of inbox.cards) {
      if (card.snoozedUntilMs !== null && card.snoozedUntilMs > now) continue
      if (card.roomId === "kernel-access" || card.origin?.roomTitle != null) continue
      if (findInboxRoomTitle(a, card.roomId) !== findInboxRoomTitle(b, card.roomId)) return false
    }
  }
  return true
}

export function usePersonInboxWithLoaded(navigator: Navigator, kernels: readonly OutlineKernel[]): {
  readonly entries: readonly InboxEntry[]
  readonly loadedKernels: ReadonlySet<KernelId>
  /** Each kernel's Inbox as it was last served; a new one is a new object. */
  readonly served: ReadonlyMap<KernelId, PersonInbox>
} {
  const holders = useOptionalHolders(personInboxResource)
  const appHolders = useOptionalHolders(desktopAppsResource)
  const byKernel = useMemo(() => {
    const map = new Map<KernelId, PersonInbox>()
    for (const holder of holders) if (holder.kernel !== null) map.set(holder.kernel, holder.data)
    return map
  }, [holders])
  const appsByKernel = useMemo(() => {
    const map = new Map<KernelId, readonly DesktopApp[]>()
    for (const holder of appHolders) if (holder.kernel !== null) map.set(holder.kernel, holder.data)
    return map
  }, [appHolders])
  const loadedKernels = useMemo<ReadonlySet<KernelId>>(() => new Set(byKernel.keys()), [byKernel])
  const [snoozeNow, setSnoozeNow] = useState(() => Date.now())
  const reconnecting = kernels.some(kernel => kernel.connectivity.state === "reconnecting")
  // Only a dropped machine's cards expire on the clock; a minute is fine-grained enough for a ten-minute window, and pauses while hidden.
  const minuteNow = useMinuteNow(reconnecting)
  const now = reconnecting ? Math.max(snoozeNow, minuteNow) : snoozeNow
  // A snoozed card returns when its snooze ends; the kernel sends nothing then, so the clock brings it back.
  const snoozeEnd = Math.min(...[...byKernel.values()].flatMap(inbox => inbox.cards.flatMap(card => card.snoozedUntilMs !== null && card.snoozedUntilMs > now ? [card.snoozedUntilMs] : [])))
  useEffect(() => {
    if (!Number.isFinite(snoozeEnd)) return
    const timer = setTimeout(() => setSnoozeNow(Date.now()), Math.max(0, snoozeEnd - Date.now()) + 50)
    return () => clearTimeout(timer)
  }, [snoozeEnd])
  const kernelIds = kernels.map(kernel => kernel.id).join("\n")
  useEffect(() => {
    const stops = kernelIds.split("\n").filter(Boolean).map(kernelId => navigator.watchKernelResource(kernelId as KernelId, personInboxResource, undefined, {}, () => {}))
    return () => { for (const stop of stops) stop() }
  }, [navigator, kernelIds])
  const cachedRef = useRef<{
    readonly kernels: readonly OutlineKernel[]
    readonly byKernel: ReadonlyMap<KernelId, PersonInbox>
    readonly now: number
    readonly appsByKernel: ReadonlyMap<KernelId, readonly DesktopApp[]>
    readonly entries: readonly InboxEntry[]
  } | null>(null)
  const entries = useMemo(() => {
    const prev = cachedRef.current
    if (
      prev
      && prev.byKernel === byKernel
      && prev.now === now
      && prev.appsByKernel === appsByKernel
      && sameInboxKernelInputs(prev.kernels, kernels, byKernel, now)
    ) {
      return prev.entries
    }
    const next = inboxEntries(kernels, byKernel, now, appsByKernel)
    cachedRef.current = { kernels, byKernel, now, appsByKernel, entries: next }
    return next
  }, [kernels, byKernel, now, appsByKernel])
  return { entries, loadedKernels, served: byKernel }
}

export function usePersonInbox(navigator: Navigator, kernels: readonly OutlineKernel[]): readonly InboxEntry[] {
  return usePersonInboxWithLoaded(navigator, kernels).entries
}

function resolveInstalledApp(apps: readonly DesktopApp[] | undefined, card: PersonInboxCard): DesktopApp | null {
  if (!apps || apps.length === 0) return null
  if (card.kind === "notice" && card.notice.agentId.startsWith("app-notify:")) {
    const installationId = card.notice.agentId.slice("app-notify:".length).trim()
    const byInstall = apps.find(app => app.installationId === installationId)
    if (byInstall) return byInstall
  }
  const appId = card.origin.appId
  if (!appId) return null
  if (appId.startsWith("install:")) {
    const installationId = appId.slice("install:".length).trim()
    const byInstall = apps.find(app => app.installationId === installationId)
    if (byInstall) return byInstall
  }
  return apps.find(app => app.appId === appId) ?? null
}

function stableJson(value: unknown): string {
  if (value === null || value === undefined || typeof value !== "object") return JSON.stringify(value) ?? ""
  if (Array.isArray(value)) return `[${value.map(stableJson).join(",")}]`
  const entries = Object.entries(value as Record<string, unknown>).sort(([a], [b]) => a.localeCompare(b))
  return `{${entries.map(([k, v]) => `${JSON.stringify(k)}:${stableJson(v)}`).join(",")}}`
}

/** A device signed in with a phone is told on every machine of the person, as one card with one id. */
const toldOnEveryMachine = (card: PersonInboxCard): boolean => card.kind === "notice" && card.notice.agentId.startsWith("phone-sign-in:")

function noticeDedupeKey(kernelId: KernelId, card: PersonInboxCard): string | null {
  if (card.kind !== "notice") return null
  const { notice } = card
  if (notice.action?.kind === "open_phone" && notice.action.callId) {
    return `phone:${kernelId}:${notice.action.callId}`
  }
  const title = notice.title.trim()
  const body = (notice.body ?? "").trim()
  if (!title) return null
  const originKey = `${card.roomId}\u0000${notice.agentId}\u0000${card.origin.kind}\u0000${card.origin.appId ?? ""}`
  const linkKey = (notice.link ?? "").trim()
  const actionKey = notice.action ? stableJson(notice.action) : ""
  const targetKey = card.origin.itemTarget ? stableJson(card.origin.itemTarget) : ""
  return `notice:${kernelId}\u0000${originKey}\u0000${title}\u0000${body}\u0000${linkKey}\u0000${actionKey}\u0000${targetKey}`
}

function resolveKernelAppMode(card: PersonInboxCard, rules: readonly AppNotificationRuleEntry[] | undefined): AppNotificationRule | undefined {
  if (!rules || rules.length === 0 || card.kind !== "notice") return undefined
  const byId = new Map<string, AppNotificationRule>()
  for (const entry of rules) {
    byId.set(entry.appId, entry.rule)
    const stripped = entry.appId.replace(/^(?:builtin|install):/, "")
    if (stripped && stripped !== entry.appId && !byId.has(stripped)) byId.set(stripped, entry.rule)
  }
  const lookup = (id?: string | null) => {
    const clean = id?.trim()
    if (!clean) return undefined
    return byId.get(clean) ?? byId.get(clean.replace(/^(?:builtin|install):/, ""))
  }
  const fromOrigin = lookup(card.origin?.appId)
  if (fromOrigin !== undefined) return fromOrigin
  const fromCard = lookup((card as { readonly appId?: string | null }).appId)
  if (fromCard !== undefined) return fromCard
  if (card.notice.cardType === "incoming_sms_notice_origin_kernel" || card.notice.action?.kind === "open_messages") {
    return lookup("builtin:messages") ?? lookup("messages")
  }
  if (card.notice.agentId.startsWith("app-notify:")) {
    const installationId = card.notice.agentId.slice("app-notify:".length).trim()
    return installationId ? lookup(`install:${installationId}`) : undefined
  }
  return undefined
}

/** Every card of a listed machine that is not snoozed, newest first with high-priority notices on top; a machine that has been
 * reconnecting for longer than `reconnectingKeepMs` shows none. Duplicate notices from the same origin collapse to the newest copy. */
export function inboxEntries(
  kernels: readonly OutlineKernel[],
  byKernel: ReadonlyMap<KernelId, PersonInbox>,
  now: number,
  appsByKernel?: ReadonlyMap<KernelId, readonly DesktopApp[]>,
): readonly InboxEntry[] {
  const high = (entry: InboxEntry) => entry.card.kind === "notice" && entry.card.notice.priority === "high" ? 1 : 0
  const sorted = kernels.filter(kernel => kernel.availability.listed).flatMap(kernel => {
    const { connectivity } = kernel
    const reconnecting = connectivity.state === "reconnecting"
    if (reconnecting && connectivity.since !== undefined && now - connectivity.since > reconnectingKeepMs) return []
    const rooms = kernel.projects.flatMap(project => project.rooms)
    const inbox = byKernel.get(kernel.id)
    const kernelApps = appsByKernel?.get(kernel.id)
    return (inbox?.cards ?? []).filter(card => card.snoozedUntilMs === null || card.snoozedUntilMs <= now).map(rawCard => {
      const matchedApp = resolveInstalledApp(kernelApps, rawCard)
      const card: PersonInboxCard = matchedApp
        ? {
            ...rawCard,
            origin: {
              ...rawCard.origin,
              kind: "app",
              label: matchedApp.name,
              appId: matchedApp.appId,
              appName: matchedApp.name,
              itemTarget: rawCard.origin.itemTarget ?? { kind: "open_app", kernelId: kernel.id, appId: matchedApp.appId, itemId: null, itemData: null },
            },
          }
        : rawCard
      const appMode = resolveKernelAppMode(card, inbox?.appRules)
      return {
        key: toldOnEveryMachine(card) ? card.cardId : `${kernel.id}\u0000${card.roomId}\u0000${card.cardId}`,
        kernel,
        card,
        roomTitle: card.roomId === "kernel-access" ? null : card.origin?.roomTitle ?? rooms.find(entry => entry.room.id === card.roomId)?.room.title ?? null,
        reconnecting,
        answerable: connectivity.state === "connected",
        muted: card.kind === "notice" && (inbox?.mutes ?? []).some(origin => origin.roomId === card.roomId && origin.agentId === card.notice.agentId),
        ...(appMode ? { appMode } : {}),
        ...(matchedApp?.icon ? { appIcon: matchedApp.icon } : {}),
      } satisfies InboxEntry
    })
  }).sort((a, b) => Number(isSavingStopped(b)) - Number(isSavingStopped(a)) || high(b) - high(a) || cardTime(b.card) - cardTime(a.card) || a.key.localeCompare(b.key) || Number(b.answerable) - Number(a.answerable))

  const deduped: InboxEntry[] = []
  const byNoticeOrigin = new Map<string, number>()
  for (const entry of sorted) {
    if (toldOnEveryMachine(entry.card)) {
      const at = deduped.findIndex(told => told.key === entry.key), told = deduped[at]
      if (!told) deduped.push(entry)
      else if (entry.answerable) deduped[at] = { ...told, alsoOn: [...(told.alsoOn ?? []), entry.kernel.id] }
      continue
    }
    const dedupeKey = noticeDedupeKey(entry.kernel.id, entry.card)
    if (dedupeKey === null) {
      deduped.push(entry)
      continue
    }
    const existingIndex = byNoticeOrigin.get(dedupeKey)
    if (existingIndex === undefined) {
      byNoticeOrigin.set(dedupeKey, deduped.length)
      deduped.push(entry)
    } else {
      const primary = deduped[existingIndex]!
      deduped[existingIndex] = {
        ...primary,
        duplicateCardIds: [...(primary.duplicateCardIds ?? []), entry.card.cardId],
      }
    }
  }
  return deduped
}

const inboxChangeFailure = (update: InboxCardChange): string =>
  "dismiss" in update ? "Couldn’t dismiss notification"
    : "signOut" in update ? "Couldn’t sign the device out"
    : "seen" in update ? "Couldn’t record seen notifications"
      : "snoozeUntilMs" in update ? "Couldn’t snooze notification"
        : update.read ? "Couldn’t mark notification read" : "Couldn’t mark notification unread"

/** One change on one machine's cards: applied optimistically, rolled back visibly on refusal. */
function useInboxChange(navigator: Navigator, notify?: ActionFailureNotifier) {
  return useOptimisticMultiResourceAction<PersonInbox, undefined, [KernelId, readonly string[], InboxCardChange]>("inbox.change", {
    resource: personInboxResource,
    target: kernelId => ({ kernel: kernelId, params: undefined }),
    itemKey: (_kernelId, cardIds) => `cards:${[...cardIds].sort().join(",")}`,
    predict: (previous, _kernelId, cardIds, update) => {
      if (!previous) return undefined
      // The card stays until the machine confirms that the device is signed out.
      if ("signOut" in update) return previous
      const ids = new Set(cardIds)
      if ("dismiss" in update && update.dismiss) {
        return { ...previous, cards: previous.cards.filter(card => !ids.has(card.cardId)) }
      }
      const now = Date.now()
      return {
        ...previous,
        cards: previous.cards.map(card => {
          if (!ids.has(card.cardId)) return card
          if ("snoozeUntilMs" in update) return { ...card, snoozedUntilMs: update.snoozeUntilMs }
          if ("seen" in update && card.kind === "notice" && card.origin.kind !== "app") {
            return { ...card, notice: { ...card.notice, seenAtMs: card.notice.seenAtMs ?? now } }
          }
          if ("read" in update && card.kind === "notice") return { ...card, notice: { ...card.notice, read: update.read } }
          return card
        }),
      }
    },
    send: async (kernelId, cardIds, update) => {
      const response = await navigator.requestKernel(kernelId, setInboxCardStateRequest(cardIds, update)).catch((error: unknown) => {
        // Seen is recorded by looking, not by a press: a machine that can no longer save has its own notice, and no second one follows from reading it.
        if ("seen" in update && savingStopped(error)) return null
        throw error
      })
      if (response === null && "seen" in update) return
      if (!response || typeof response !== "object" || !("PersonInbox" in response)) throw new Error("The machine did not confirm the change.")
      return (response as { PersonInbox: PersonInbox }).PersonInbox
    },
    failureMessage: (_kernelId, _cardIds, update) => inboxChangeFailure(update),
    failureDetails: (_previous, kernelId) => ({ machineName: navigator.kernels?.get().byId[kernelId]?.name }),
    ...(notify ? { notify } : {}),
  })
}

/** Read, seen, snooze, dismiss and sign out, on every machine that shows the card. */
export function useInboxCardState(navigator: Navigator, notify?: ActionFailureNotifier) {
  const changeOn = useInboxChange(navigator, notify)
  // Any one machine signs a device out for all of them, so a machine that cannot is told only when none could.
  const notSignedOut = useRef<string[]>([])
  const signOutOn = useInboxChange(navigator, message => { notSignedOut.current.push(message) })
  const shellNotify = useActionFailureNotice()
  const actions = { changeOn: changeOn.run, signOutOn: signOutOn.run, notify: notify ?? shellNotify }
  const actionsRef = useRef(actions)
  actionsRef.current = actions
  const change = useMemo(() => ({
    run: async (entries: readonly InboxEntry[], update: InboxCardChange): Promise<boolean> => {
      const byKernel = new Map<KernelId, string[]>()
      for (const entry of entries) {
        const ids = [entry.card.cardId, ...(entry.duplicateCardIds ?? [])]
        for (const kernelId of [entry.kernel.id, ...(entry.alsoOn ?? [])]) byKernel.set(kernelId, [...(byKernel.get(kernelId) ?? []), ...ids])
      }
      const signOut = "signOut" in update
      const results = await Promise.all([...byKernel].map(([kernelId, cardIds]) =>
        actionsRef.current[signOut ? "signOutOn" : "changeOn"](kernelId, cardIds, update)))
      if (!signOut) return results.every(Boolean)
      const [reason] = notSignedOut.current.splice(0)
      if (results.some(Boolean)) return true
      if (reason) actionsRef.current.notify?.(reason)
      return false
    },
  }), [])
  return { change }
}
