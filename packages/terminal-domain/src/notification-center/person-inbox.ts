// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { formatCalendarReminderBody } from "@chariox/kernel-client/local-clock"
import { formatRuntimeNoticeMessage } from "@chariox/kernel-client/runtime-notice"
import { runtimeCardClass } from "@chariox/kernel-client/runtime-card-types"
// The person's Inbox on one kernel (OSS docs/NOTIFICATION_CENTER_PLAN.md sections 4 and 17), read from the kernel resource feed: every
// pending prompt of every Room they own there, App notifications, and the notices their agents or kernel sent. A needs-you card is the
// Room's own interaction, so answering it here or in the Room is one answer. Read, seen, snooze, dismiss, mute, and per-App rules are
// kernel-owned, so every client shows the same Inbox.
import { defineResource, noParams } from "../data/resource.js"
import { mergeValue } from "../data/merge.js"
import { isRecord, text } from "../data/sanitize.js"
import { readRoomInteraction, type RoomInteraction } from "../room/room-state.js"
import { kernelAccessRequesterName } from "../passkeys/kernel-access-requester.js"

export const BUILTIN_PHONE_APP_ID = "builtin:phone"
export const BUILTIN_MESSAGES_APP_ID = "builtin:messages"
export const BUILTIN_MAIL_APP_ID = "com.chariox.mail"
export const BUILTIN_CALENDAR_APP_ID = "com.chariox.calendar"

export type PersonInboxCardOriginKind = "room_agent" | "assistant" | "app" | "chariox"

export type PersonInboxItemTarget =
  | { readonly kind: "open_room"; readonly sessionId: string; readonly agentId: string | null }
  | { readonly kind: "open_assistant"; readonly sessionId: string | null }
  | { readonly kind: "open_phone"; readonly kernelId: string; readonly callId: string | null }
  | { readonly kind: "open_messages"; readonly kernelId: string; readonly threadId: string }
  | { readonly kind: "open_app"; readonly kernelId: string; readonly appId: string; readonly itemId: string | null; readonly itemData: unknown }
  | { readonly kind: "open_accounts"; readonly kernelId: string; readonly provider: string; readonly accountProfile: string }

export interface PersonInboxCardOriginInfo {
  readonly kind: PersonInboxCardOriginKind
  readonly label: string
  readonly appId: string | null
  readonly appName: string | null
  readonly agentId: string | null
  readonly agentName: string | null
  readonly roomTitle: string | null
  readonly itemTarget: PersonInboxItemTarget | null
}

export type PersonInboxDelivery = "banner_and_sound" | "center_only"

export type AppNotificationRule = "banner_and_sound" | "center_only" | "off"

export interface AppNotificationRuleEntry {
  readonly appId: string
  readonly displayName: string
  readonly rule: AppNotificationRule
}

/** A kernel-owned action a notice carries: sign in to a provider account, open Phone, open Messages, open an installed App, or turn battery saving on. */
export type PersonInboxNoticeAction =
  | {
      readonly kind: "provider_sign_in"
      readonly kernelId: string
      readonly provider: string
      readonly accountProfile: string
      readonly label: string
    }
  | {
      readonly kind: "open_messages"
      readonly kernelId: string
      readonly threadId: string
      readonly label: string
    }
  | {
      readonly kind: "open_phone"
      readonly kernelId: string
      readonly callId: string
      readonly label: string
    }
  | {
      readonly kind: "open_app"
      readonly kernelId: string
      readonly appId: string
      readonly itemId: string | null
      readonly itemData: unknown
      readonly label: string
    }
  | {
      readonly kind: "turn_on_battery_saving"
      readonly kernelId: string
      readonly label: string
      readonly dismissLabel: string
    }
  /** Signs out the device that the person signed in with their phone and that this card tells of. */
  | { readonly kind: "sign_out_device"; readonly label: string }

export interface PersonInboxNotice {
  readonly cardType?: string
  readonly agentId: string
  readonly agentName: string | null
  readonly title: string
  readonly body: string | null
  readonly link: string | null
  readonly priority: "low" | "normal" | "high"
  /** Who raised it: an agent the person asked to tell them, or the kernel/App service. */
  readonly origin: "agent" | "kernel"
  /** What the kernel asks the person to do with a kernel/App notice: a person action. */
  readonly action: PersonInboxNoticeAction | null
  readonly createdAtMs: number
  readonly read: boolean
  /** When the person first opened the Notification Center while this notice was visible (24h retention). */
  readonly seenAtMs: number | null
  /** 0 for one notice; n when the agent sent more than the rate limit allows and this one card stands for the n past it (Noisy). */
  readonly folded: number
}

interface CardBase {
  readonly cardId: string
  readonly roomId: string
  readonly snoozedUntilMs: number | null
  readonly origin: PersonInboxCardOriginInfo
  readonly delivery: PersonInboxDelivery
}

export type PersonInboxCard =
  | CardBase & { readonly kind: "needs_you"; readonly interaction: RoomInteraction }
  | CardBase & { readonly kind: "notice"; readonly notice: PersonInboxNotice }

/** One agent of one Room, whose notices arrive read. */
export interface PersonInboxOrigin {
  readonly roomId: string
  readonly agentId: string
}

export interface PersonInbox {
  readonly cards: readonly PersonInboxCard[]
  readonly mutes: readonly PersonInboxOrigin[]
  readonly appRules: readonly AppNotificationRuleEntry[]
}

const count = (value: unknown): number | null => typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : null

function readItemTarget(value: unknown): PersonInboxItemTarget | null {
  if (!isRecord(value)) return null
  if (value.kind === "open_room") {
    const sessionId = text(value.session_id) ?? text(value.sessionId)
    return sessionId ? { kind: "open_room", sessionId, agentId: text(value.agent_id) ?? text(value.agentId) ?? null } : null
  }
  if (value.kind === "open_assistant") {
    return { kind: "open_assistant", sessionId: text(value.session_id) ?? text(value.sessionId) ?? null }
  }
  if (value.kind === "open_phone") {
    const kernelId = text(value.kernel_id) ?? text(value.kernelId)
    return kernelId ? { kind: "open_phone", kernelId, callId: text(value.call_id) ?? text(value.callId) ?? null } : null
  }
  if (value.kind === "open_messages") {
    const kernelId = text(value.kernel_id) ?? text(value.kernelId), threadId = text(value.thread_id) ?? text(value.threadId)
    return kernelId && threadId ? { kind: "open_messages", kernelId, threadId } : null
  }
  if (value.kind === "open_app") {
    const kernelId = text(value.kernel_id) ?? text(value.kernelId), appId = text(value.app_id) ?? text(value.appId)
    if (!kernelId || !appId) return null
    const itemData = "item_data" in value ? value.item_data : "itemData" in value ? value.itemData : null
    return { kind: "open_app", kernelId, appId, itemId: text(value.item_id) ?? text(value.itemId) ?? null, itemData: itemData ?? null }
  }
  if (value.kind === "open_accounts") {
    const kernelId = text(value.kernel_id) ?? text(value.kernelId), provider = text(value.provider), accountProfile = text(value.account_profile) ?? text(value.accountProfile)
    return kernelId && provider && accountProfile ? { kind: "open_accounts", kernelId, provider, accountProfile } : null
  }
  return null
}

function readCardOriginInfo(value: unknown): PersonInboxCardOriginInfo | null {
  if (!isRecord(value)) return null
  const kind = value.kind
  if (kind !== "room_agent" && kind !== "assistant" && kind !== "app" && kind !== "chariox") return null
  const label = text(value.label)
  if (!label) return null
  return {
    kind,
    label,
    appId: text(value.app_id) ?? text(value.appId) ?? null,
    appName: text(value.app_name) ?? text(value.appName) ?? null,
    agentId: text(value.agent_id) ?? text(value.agentId) ?? null,
    agentName: text(value.agent_name) ?? text(value.agentName) ?? null,
    roomTitle: text(value.room_title) ?? text(value.roomTitle) ?? null,
    itemTarget: readItemTarget(value.item_target ?? value.itemTarget),
  }
}

function readDelivery(value: unknown): PersonInboxDelivery | null {
  return value === "banner_and_sound" || value === "center_only" ? value : null
}

function readAppRule(value: unknown): AppNotificationRule | null {
  return value === "banner_and_sound" || value === "center_only" || value === "off" ? value : null
}

function readAppRuleEntry(value: unknown): AppNotificationRuleEntry | null {
  if (!isRecord(value)) return null
  const appId = text(value.app_id) ?? text(value.appId)
  const displayName = text(value.display_name) ?? text(value.displayName)
  const rule = readAppRule(value.rule)
  return appId && displayName && rule ? { appId, displayName, rule } : null
}

function readNoticeAction(value: unknown): PersonInboxNoticeAction | null {
  if (!isRecord(value)) return null
  // The kernel sends snake_case; what was remembered (this reader's own output) is camelCase.
  if (value.kind === "provider_sign_in") {
    const kernelId = text(value.kernel_id) ?? text(value.kernelId), provider = text(value.provider), accountProfile = text(value.account_profile) ?? text(value.accountProfile), label = text(value.label)
    return kernelId && provider && accountProfile && label ? { kind: "provider_sign_in", kernelId, provider, accountProfile, label } : null
  }
  if (value.kind === "open_messages") {
    const kernelId = text(value.kernel_id) ?? text(value.kernelId), threadId = text(value.thread_id) ?? text(value.threadId), label = text(value.label)
    return kernelId && threadId && label ? { kind: "open_messages", kernelId, threadId, label } : null
  }
  if (value.kind === "open_phone") {
    const kernelId = text(value.kernel_id) ?? text(value.kernelId), callId = text(value.call_id) ?? text(value.callId), label = text(value.label)
    return kernelId && callId && label ? { kind: "open_phone", kernelId, callId, label } : null
  }
  if (value.kind === "open_app") {
    const kernelId = text(value.kernel_id) ?? text(value.kernelId), appId = text(value.app_id) ?? text(value.appId), label = text(value.label)
    if (!kernelId || !appId || !label) return null
    const itemData = "item_data" in value ? value.item_data : "itemData" in value ? value.itemData : null
    return { kind: "open_app", kernelId, appId, itemId: text(value.item_id) ?? text(value.itemId) ?? null, itemData: itemData ?? null, label }
  }
  if (value.kind === "turn_on_battery_saving") {
    const kernelId = text(value.kernel_id) ?? text(value.kernelId), label = text(value.label), dismissLabel = text(value.dismiss_label) ?? text(value.dismissLabel)
    return kernelId && label && dismissLabel ? { kind: "turn_on_battery_saving", kernelId, label, dismissLabel } : null
  }
  if (value.kind === "sign_out_device") {
    const label = text(value.label)
    return label ? { kind: "sign_out_device", label } : null
  }
  return null
}

function readNotice(value: unknown): PersonInboxNotice | null {
  if (!isRecord(value)) return null
  const agentId = text(value.agent_id) ?? text(value.agentId), title = text(value.title), createdAtMs = count(value.created_at_ms ?? value.createdAtMs)
  const cardType = text(value.card_type) ?? text(value.cardType)
  if (!cardType || runtimeCardClass(cardType) === undefined || !agentId || !title || createdAtMs === null || typeof value.read !== "boolean") return null
  const seenAtMs = count(value.seen_at_ms ?? value.seenAtMs)
  const origin = value.origin === "agent" ? "agent" : "kernel"
  const rawBody = text(value.body) ?? null
  // Only strictly kernel-authored system notices convert UTC clocks; incoming SMS, App, and agent text stay unchanged.
  const kernelSystemNotice = origin === "kernel" && cardType === "provider_sign_in_notice_origin_kernel"
  const local = (raw: string) => kernelSystemNotice ? formatRuntimeNoticeMessage(raw, { timestampMs: createdAtMs }) : raw
  return {
    cardType,
    agentId,
    agentName: text(value.agent_name) ?? text(value.agentName) ?? null,
    title: local(title),
    body: rawBody === null ? null : local(rawBody),
    link: text(value.link) ?? null,
    priority: value.priority === "high" ? "high" : value.priority === "low" ? "low" : "normal",
    origin,
    action: readNoticeAction(value.action),
    createdAtMs,
    read: value.read,
    seenAtMs,
    folded: count(value.folded) ?? 0,
  }
}

const APP_NOTIFY_PREFIX = "app-notify:"

function appNotifyDisplayName(installationId: string, title: string): string {
  const colon = title.indexOf(": ")
  if (colon > 0 && colon <= 40) {
    const prefix = title.slice(0, colon).trim()
    if (prefix.length > 0 && !prefix.includes("\n")) return prefix
  }
  const clean = installationId.replace(/^inst[-_]/i, "").trim()
  return clean ? `${clean.slice(0, 1).toUpperCase()}${clean.slice(1)}` : "App"
}

function appNotifyOrigin(notice: PersonInboxNotice, parsed: PersonInboxCardOriginInfo | null): PersonInboxCardOriginInfo | null {
  if (!notice.agentId.startsWith(APP_NOTIFY_PREFIX)) return null
  if (parsed && parsed.kind === "app") return parsed
  const installationId = notice.agentId.slice(APP_NOTIFY_PREFIX.length).trim()
  if (!installationId) return null
  const appName = appNotifyDisplayName(installationId, notice.title)
  return {
    kind: "app",
    label: appName,
    appId: `install:${installationId}`,
    appName,
    agentId: notice.agentId,
    agentName: null,
    roomTitle: null,
    itemTarget: parsed?.itemTarget ?? null,
  }
}

function fallbackNoticeOrigin(roomId: string, notice: PersonInboxNotice): PersonInboxCardOriginInfo {
  const appNotify = appNotifyOrigin(notice, null)
  if (appNotify) return appNotify
  if (notice.action?.kind === "open_phone" || notice.cardType === "missed_call_notice_origin_app") {
    return {
      kind: "app",
      label: "Phone",
      appId: BUILTIN_PHONE_APP_ID,
      appName: "Phone",
      agentId: null,
      agentName: null,
      roomTitle: null,
      itemTarget: notice.action?.kind === "open_phone" ? { kind: "open_phone", kernelId: notice.action.kernelId, callId: notice.action.callId } : null,
    }
  }
  if (notice.action?.kind === "open_messages" || notice.cardType === "incoming_sms_notice_origin_kernel") {
    return {
      kind: "app",
      label: "Messages",
      appId: BUILTIN_MESSAGES_APP_ID,
      appName: "Messages",
      agentId: null,
      agentName: null,
      roomTitle: null,
      itemTarget: notice.action?.kind === "open_messages" ? { kind: "open_messages", kernelId: notice.action.kernelId, threadId: notice.action.threadId } : null,
    }
  }
  if (notice.action?.kind === "open_app") {
    const appName = notice.action.appId === BUILTIN_MAIL_APP_ID
      ? "Mail"
      : notice.action.appId === BUILTIN_CALENDAR_APP_ID
        ? "Calendar"
        : notice.action.appId
    return {
      kind: "app",
      label: appName,
      appId: notice.action.appId,
      appName,
      agentId: null,
      agentName: null,
      roomTitle: null,
      itemTarget: { kind: "open_app", kernelId: notice.action.kernelId, appId: notice.action.appId, itemId: notice.action.itemId, itemData: notice.action.itemData },
    }
  }
  if (notice.origin === "kernel" || roomId === "") {
    return {
      kind: "chariox",
      label: "Chariox",
      appId: null,
      appName: null,
      agentId: null,
      agentName: null,
      roomTitle: null,
      itemTarget: notice.action?.kind === "provider_sign_in"
        ? { kind: "open_accounts", kernelId: notice.action.kernelId, provider: notice.action.provider, accountProfile: notice.action.accountProfile }
        : null,
    }
  }
  return {
    kind: "room_agent",
    label: notice.agentName ?? "Agent",
    appId: null,
    appName: null,
    agentId: notice.agentId,
    agentName: notice.agentName,
    roomTitle: null,
    itemTarget: { kind: "open_room", sessionId: roomId, agentId: notice.agentId },
  }
}

function fallbackInteractionOrigin(roomId: string, interaction: RoomInteraction): PersonInboxCardOriginInfo {
  if (interaction.call) {
    return { kind: "app", label: "Phone", appId: BUILTIN_PHONE_APP_ID, appName: "Phone", agentId: null, agentName: null, roomTitle: null, itemTarget: null }
  }
  if (interaction.appConfirmation) {
    return { kind: "app", label: interaction.appConfirmation.appName, appId: interaction.appConfirmation.appId, appName: interaction.appConfirmation.appName, agentId: null, agentName: null, roomTitle: null, itemTarget: null }
  }
  if (roomId === "kernel-access" || roomId === "") {
    const requester = interaction.requester ? kernelAccessRequesterName(interaction.requester) : null
    return { kind: "chariox", label: interaction.askerName ?? requester ?? "Chariox", appId: null, appName: null, agentId: null, agentName: interaction.askerName, roomTitle: null, itemTarget: null }
  }
  return {
    kind: "room_agent",
    label: interaction.askerName ?? "Agent",
    appId: null,
    appName: null,
    agentId: interaction.agentId,
    agentName: interaction.askerName,
    roomTitle: null,
    itemTarget: { kind: "open_room", sessionId: roomId, agentId: interaction.agentId },
  }
}

/** A card as the kernel sends it (`card_id`, `session_id`, `origin`, `delivery`, `body`) or a notice as it was remembered; one no client
 *  could show is left out. A needs-you card is live authority and is never remembered (as `room.view` keeps no questions): a remembered
 *  Inbox shows it again when the kernel does. */
function readCard(value: unknown): PersonInboxCard | null {
  if (!isRecord(value)) return null
  // A kernel or App notice belongs to no Room, nor does an App's request while the person has an App open: its session_id is empty.
  const cardId = text(value.card_id) ?? text(value.cardId), roomId = text(value.session_id) ?? text(value.roomId) ?? (value.session_id === "" || value.roomId === "" ? "" : null)
  if (!cardId || roomId === null) return null
  const snoozedUntilMs = count(value.snoozed_until_ms ?? value.snoozedUntilMs)
  const parsedOrigin = readCardOriginInfo(value.origin)
  const parsedDelivery = readDelivery(value.delivery)
  const body = isRecord(value.body) ? value.body : { notice: value.notice }
  const notice = readNotice(body.notice)
  if (notice && runtimeCardClass(notice.cardType ?? "") !== undefined) {
    if (roomId === "" && notice.origin !== "kernel") return null
    const origin = appNotifyOrigin(notice, parsedOrigin) ?? parsedOrigin ?? fallbackNoticeOrigin(roomId, notice)
    const delivery = parsedDelivery ?? (snoozedUntilMs === null && !notice.read && notice.priority !== "low" ? "banner_and_sound" : "center_only")
    const localizedNotice = origin.appId === BUILTIN_CALENDAR_APP_ID
      ? (() => {
          const itemData = origin.itemTarget?.kind === "open_app"
            ? origin.itemTarget.itemData
            : notice.action?.kind === "open_app"
              ? notice.action.itemData
              : null
          const formattedBody = formatCalendarReminderBody(notice.body, itemData, notice.createdAtMs)
          return formattedBody === notice.body ? notice : { ...notice, body: formattedBody }
        })()
      : notice
    return { cardId, roomId, snoozedUntilMs, origin, delivery, kind: "notice", notice: localizedNotice }
  }
  if (body.workflow || body.flag) return null
  const interaction = isRecord(body.needs_you) && isRecord(body.needs_you.interaction) ? readRoomInteraction(body.needs_you.interaction) : null
  if (!interaction) return null
  const origin = parsedOrigin ?? fallbackInteractionOrigin(roomId, interaction)
  const delivery = parsedDelivery ?? (snoozedUntilMs === null ? "banner_and_sound" : "center_only")
  return { cardId, roomId, snoozedUntilMs, origin, delivery, kind: "needs_you", interaction }
}

function readOrigin(value: unknown): PersonInboxOrigin | null {
  if (!isRecord(value)) return null
  const roomId = text(value.session_id) ?? text(value.roomId), agentId = text(value.agent_id) ?? text(value.agentId)
  return roomId && agentId ? { roomId, agentId } : null
}

/** The cards of one kernel in the kernel's order, its mutes, and its per-App notification rules. */
export const personInboxResource = defineResource<PersonInbox, undefined>({
  name: "person_inbox", scope: "kernel", params: noParams, cache: "persist", maxBytes: 512 * 1024, schema: 4, revision: "kernel-feed", feed: "person_inbox",
  partialWhenRemembered: true, owners: ["notifications", "sidebar"],
  sanitize: value => {
    if (!isRecord(value) || !Array.isArray(value.cards)) return undefined
    const mutes = Array.isArray(value.mutes) ? value.mutes : []
    const appRules = Array.isArray(value.app_rules) ? value.app_rules : Array.isArray(value.appRules) ? value.appRules : []
    return {
      cards: value.cards.flatMap(card => { const read = readCard(card); return read ? [read] : [] }),
      mutes: mutes.flatMap(origin => { const read = readOrigin(origin); return read ? [read] : [] }),
      appRules: appRules.flatMap(entry => { const read = readAppRuleEntry(entry); return read ? [read] : [] }),
    }
  },
  // SMS notice bodies and sender labels never touch browser storage (row 1039).
  persistData: inbox => ({
    ...inbox,
    cards: inbox.cards.filter(card => !(card.kind === "notice" && card.notice.cardType === "incoming_sms_notice_origin_kernel")),
  }),
  merge: mergeValue,
})

export type InboxCardChange =
  | { readonly read: boolean }
  | { readonly seen: true }
  | { readonly snoozeUntilMs: number | null }
  | { readonly dismiss: true }
  | { readonly signOut: true }

/** Marks cards read/unread/seen, snoozes them until a time (`null` ends the snooze), dismisses notices across every client, or signs out
 *  the device a card tells of. */
export function setInboxCardStateRequest(cardIds: readonly string[], change: InboxCardChange) {
  const wire = "read" in change
    ? { read: { read: change.read } }
    : "seen" in change
      ? { seen: {} }
      : "dismiss" in change
        ? { dismiss: {} }
        : "signOut" in change
          ? { sign_out: {} }
          : { snooze: { until_ms: change.snoozeUntilMs } }
  return { SetInboxCardState: { card_ids: [...cardIds], change: wire } }
}

export function setInboxMuteRequest(origin: PersonInboxOrigin, muted: boolean) {
  return { SetInboxMute: { origin: { session_id: origin.roomId, agent_id: origin.agentId }, muted } }
}
