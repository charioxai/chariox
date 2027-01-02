// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Notification banner eligibility, per-terminal queue, and lock-screen redaction (Row 1226 / plan §17.5).
// Consumes the kernel's PersonInbox projection directly: once per terminal and card, hides on close/auto-hide
// without touching the center, and hides everywhere when answered/withdrawn/handled.
import type { PersonInboxCard } from "@chariox/terminal-domain"
import { formatCommandApprovalSummary, parseCommandApproval } from "@chariox/kernel-client/command-approval"
import { appInstallNoticeSummary } from "@chariox/terminal-domain/passkeys/app-install"
import type { NotificationDeliveryPreferences } from "@chariox/terminal-os-model"
import { isSavingStopped, type InboxEntry } from "./data/use-person-inbox.js"

export const BANNER_AUTO_HIDE_MS = 6_000

export type AppNotificationMode = "banner_and_sound" | "center_only" | "off"

/**
 * Who raised the card, from the kernel's Row 1225 origin (c#1551): its kind, the App or assistant to name as the sender, and the App's id
 * without the `builtin:` prefix. A Room agent is named with its Room (agent · Room), so it carries no name of its own here.
 */
function originOf(card: PersonInboxCard): { readonly originKind: PersonInboxCard["origin"]["kind"]; readonly originName?: string; readonly appId?: string } {
  const { origin } = card
  const originName = origin.kind === "room_agent" ? undefined : (origin.appName ?? origin.agentName ?? origin.label).trim() || undefined
  const appId = origin.appId?.replace(/^builtin:/, "")
  return { originKind: origin.kind, ...(originName ? { originName } : {}), ...(appId ? { appId } : {}) }
}

export interface BannerContent {
  readonly icon: string
  readonly senderLabel: string
  readonly machineLabel: string | null
  readonly originLabel: string
  readonly title: string
  readonly preview: string | null
  readonly kindLabel: string
}

function appSenderMeta(appId: string, projectedName?: string): { readonly icon: string; readonly label: string } {
  const lower = appId.toLowerCase()
  if (lower === "messages") return { icon: "messages", label: projectedName ?? "Messages" }
  if (lower === "phone") return { icon: "phone", label: projectedName ?? "Phone" }
  if (lower === "workflow" || lower === "workflows") return { icon: "workflow", label: projectedName ?? "Workflows" }
  if (lower === "browser") return { icon: "browser", label: projectedName ?? "Browser" }
  if (lower === "vault") return { icon: "vault", label: projectedName ?? "Vault" }
  if (lower.includes("todo")) return { icon: "check", label: projectedName ?? "ToDo" }
  const pretty = projectedName ?? `${appId.slice(0, 1).toUpperCase()}${appId.slice(1)}`
  return { icon: "bell", label: pretty }
}

function externalAgentSender(message: string, fallbackName?: string | null): string {
  const match = message.trim().match(/^([^(\n]+?)\s*\(an external agent\)/i)
  const name = match?.[1]?.trim() || fallbackName?.trim()
  return name ? `${name} · External agent` : "External agent"
}

function joinOrigin(senderLabel: string, machineLabel: string | null): string {
  return machineLabel && !senderLabel.includes(machineLabel)
    ? `${senderLabel} · ${machineLabel}`
    : senderLabel
}

/** This device's own machine and when it last unlocked this screen. Only its cards are held back until then, and it shares this page's clock. */
export interface BannerUnlock { readonly kernel: string; readonly atMs: number }

/**
 * What the owner's phones do: a call rings, a call rang and is not known to be answered or over yet (`settles`), a call goes on, or none
 * of it. Every device reads it from the same kernel cards and calls.
 */
export type BannerCall = "rings" | "settles" | "runs" | null

export interface BannerQueueState {
  readonly baselinedKernels: ReadonlySet<string>
  /** Each arrival this terminal has seen (`arrivalOf`), and the key of each card it has seen; the queue holds card keys. */
  readonly seenArrivals: ReadonlySet<string>
  readonly queue: readonly string[]
  /** The queued cards that waited while a call rang: they come once the call is over, without a sound. Never a card that is not queued. */
  readonly waited: ReadonlySet<string>
}

/**
 * One arrival of a card: its key and the time the kernel raised it. The kernel keeps some cards under one id and raises them again, such as
 * one SMS notice per thread (`sms:<owner>:<thread>`) replaced on each new text, or a device notice (`…battery_low`) removed and raised
 * again. Each new event gets a new `createdAtMs` (a needs-you card a new `requestedAtMs`), while read, dismiss, snooze and rewording keep it.
 */
function arrivalOf(entry: InboxEntry): string {
  return `${entry.key}\u0000${raisedAtMs(entry)}`
}

const raisedAtMs = (entry: InboxEntry): number =>
  entry.card.kind === "notice" ? entry.card.notice.createdAtMs : entry.card.interaction.requestedAtMs

/** The entry raised last; of two raised in the same moment, the one that stands later. */
export const newestBanner = (entries: readonly InboxEntry[]): InboxEntry | undefined =>
  entries.reduce<InboxEntry | undefined>((newest, entry) => newest && raisedAtMs(newest) > raisedAtMs(entry) ? newest : entry, undefined)

/**
 * A banner that waits for nothing, not even for an open approval card on a phone: the machine is about to run out of power. A ringing call
 * has its own surface (`IncomingCallSurface`) and never comes here; an alarm or a timer that rings belongs here once there is one.
 */
export const isUrgentBanner = (entry: InboxEntry): boolean =>
  entry.card.kind === "notice" && entry.card.notice.origin === "kernel" && entry.card.notice.agentId === "device:battery_low"

/**
 * Whether this terminal has seen this arrival. A folded notice (`folded > 0`) is the kernel's rate limit at work: past five notices a minute an
 * origin's notices fold into one "Noisy" card, and a repeated workflow-start refusal folds into its first card, each fold with a new
 * `createdAtMs`. A fold is never a new arrival, so a folded card raises its banner only the first time this terminal sees the card at all.
 */
function seenArrival(entry: InboxEntry, seen: ReadonlySet<string>): boolean {
  if (entry.card.kind === "notice" && entry.card.notice.folded > 0) return seen.has(entry.key)
  return seen.has(arrivalOf(entry))
}

export function emptyBannerQueueState(): BannerQueueState {
  return { baselinedKernels: new Set(), seenArrivals: new Set(), queue: [], waited: new Set() }
}

function explicitAppMode(
  entry: InboxEntry,
  appModes?: ReadonlyMap<string, AppNotificationMode>,
): AppNotificationMode | undefined {
  if (!appModes || appModes.size === 0 || entry.card.kind !== "notice") return undefined
  const projected = originOf(entry.card)
  const { notice } = entry.card
  const lookup = (id?: string | null): AppNotificationMode | undefined => {
    const clean = id?.trim()
    if (!clean) return undefined
    const direct = appModes.get(clean)
    if (direct !== undefined) return direct
    const stripped = clean.replace(/^(?:builtin|install):/, "")
    return stripped && stripped !== clean ? appModes.get(stripped) : undefined
  }
  const fromProjected = lookup(projected.appId)
  if (fromProjected !== undefined) return fromProjected
  if (notice.cardType === "incoming_sms_notice_origin_kernel" || notice.action?.kind === "open_messages") {
    return lookup("builtin:messages") ?? lookup("messages")
  }
  if (notice.agentId.startsWith("app-notify:")) {
    const installationId = notice.agentId.slice("app-notify:".length).trim()
    return installationId ? lookup(`install:${installationId}`) : undefined
  }
  return undefined
}

/**
 * Whether an Inbox entry raises a top banner / locked-phone alert (docs/NOTIFICATION_CENTER_PLAN.md §17.5).
 * Ringing incoming calls keep their dedicated full-screen / call banner surface (`IncomingCallSurface`).
 * All unread, unmuted, unsnoozed notices (Apps like ToDo/Mail/SMS, Room agents, Assistants) banner by default
 * unless explicitly low-priority/FYI or turned off by per-App / kernel delivery settings or kind preferences.
 */
export function isBannerWorthyEntry(
  entry: InboxEntry,
  appModes?: ReadonlyMap<string, AppNotificationMode>,
  preferences?: NotificationDeliveryPreferences,
): boolean {
  if (entry.reconnecting || entry.muted || entry.card.snoozedUntilMs !== null) return false
  if (entry.card.kind === "needs_you" && entry.card.interaction.cardType === "incoming_call") return false
  if (entry.card.kind === "notice" && (entry.card.notice.read || (entry.card.notice.priority as string) === "low")) return false
  const originKind = entry.card.origin?.kind
  if (preferences && (originKind === "room_agent" || originKind === "assistant" || originKind === "chariox")) {
    const pref = preferences.kinds[originKind]
    if (!pref.enabled || !pref.banner) return false
  }
  if (entry.card.kind === "notice") {
    const explicit = explicitAppMode(entry, appModes)
    if (explicit !== undefined) return explicit === "banner_and_sound"
    if (entry.appMode === "center_only" || entry.appMode === "off") return false
  }

  if (entry.card.delivery === "center_only") return false
  if (entry.card.delivery === "banner_and_sound") return true

  return true
}

/** Formats origin icon, sender + machine labels, title, and preview; redacts private SMS/reply bodies on lock screens. */
export function bannerContent(
  entry: InboxEntry,
  options?: { readonly locked?: boolean; readonly appDisplayName?: string | null },
): BannerContent {
  const locked = options?.locked === true
  const projected = originOf(entry.card)
  const machine = entry.kernel.name?.trim() || null

  if (entry.card.kind === "needs_you") {
    const { interaction } = entry.card
    if (interaction.appInstall) {
      const review = interaction.appInstall.review
      const reviewName = (typeof review["displayName"] === "string" && review["displayName"].trim())
        || (typeof review["display_name"] === "string" && review["display_name"].trim())
        || null
      const preferredName = options?.appDisplayName?.trim() || reviewName || projected.originName
      const installNotice = appInstallNoticeSummary(interaction.appInstall, preferredName)
      const appMeta = appSenderMeta(projected.appId ?? "app", installNotice.displayName)
      return {
        icon: appMeta.icon,
        senderLabel: appMeta.label,
        machineLabel: machine,
        originLabel: joinOrigin(appMeta.label, machine),
        title: installNotice.heading,
        preview: installNotice.summary || null,
        kindLabel: "Needs you",
      }
    }
    const isSmsReply = interaction.id.startsWith("sms-reply-")
    // Only an access request comes from an external agent; the kernel-wide board also holds this machine's own cards.
    const isExternalAccess = interaction.cardType === "kernel_access_grant"
    if (locked && isSmsReply) {
      return {
        icon: "messages",
        senderLabel: "Messages",
        machineLabel: null,
        originLabel: "Messages",
        title: "Message reply approval",
        preview: "Unlock to review",
        kindLabel: "Needs you",
      }
    }
    const rawMessage = interaction.message.trim()
    const [firstLine, ...restLines] = rawMessage.split("\n")
    const title = (interaction.title?.trim() || firstLine || "Action needed")
    const commandApproval = interaction.kind === "permission" && !interaction.appConfirmation && !interaction.payment && interaction.cardType !== "sudo_task_approval" && !interaction.sudoRequest
      ? parseCommandApproval(rawMessage)
      : null
    const remainder = commandApproval ? formatCommandApprovalSummary(commandApproval) : (interaction.title?.trim() ? rawMessage : restLines.join(" ").trim())
    const preview = remainder && remainder !== title ? remainder : null

    if (isSmsReply) {
      return {
        icon: "messages",
        senderLabel: "Messages",
        machineLabel: machine,
        originLabel: joinOrigin("Messages", machine),
        title,
        preview,
        kindLabel: "Needs you",
      }
    }
    if (isExternalAccess) {
      const senderLabel = externalAgentSender(rawMessage, projected.originName ?? interaction.askerName)
      return {
        icon: "bolt",
        senderLabel,
        machineLabel: machine,
        originLabel: joinOrigin(senderLabel, machine),
        title,
        preview,
        kindLabel: "Needs you",
      }
    }
    if (projected.originKind === "assistant") {
      const assistantName = projected.originName?.trim() || interaction.askerName?.trim()
      const senderLabel = assistantName
        ? (/^assistant\b/i.test(assistantName) ? assistantName : `Assistant ${assistantName}`)
        : "Assistant"
      return {
        icon: "star",
        senderLabel,
        machineLabel: machine,
        originLabel: joinOrigin(senderLabel, machine),
        title,
        preview,
        kindLabel: "Needs you",
      }
    }
    if (projected.originKind === "app" || projected.appId) {
      const appMeta = appSenderMeta(projected.appId ?? "app", projected.originName)
      return {
        icon: appMeta.icon,
        senderLabel: appMeta.label,
        machineLabel: machine,
        originLabel: joinOrigin(appMeta.label, machine),
        title,
        preview,
        kindLabel: "Needs you",
      }
    }
    const agent = interaction.askerName?.trim() || null
    const originParts = [agent, entry.roomTitle?.trim() || null].filter((part): part is string => Boolean(part))
    const senderLabel = projected.originName?.trim() || (originParts.length > 0 ? originParts.join(" · ") : "Chariox")
    return {
      icon: agent ? "agent" : "bell",
      senderLabel,
      machineLabel: machine,
      originLabel: joinOrigin(senderLabel, machine),
      title,
      preview,
      kindLabel: "Needs you",
    }
  }

  const { notice } = entry.card
  const isSms = notice.cardType === "incoming_sms_notice_origin_kernel" || notice.action?.kind === "open_messages"
  if (isSms) {
    if (locked) {
      return {
        icon: "messages",
        senderLabel: "Messages",
        machineLabel: null,
        originLabel: "Messages",
        title: "New message",
        preview: "Unlock to view",
        kindLabel: "Message",
      }
    }
    return {
      icon: "messages",
      senderLabel: "Messages",
      machineLabel: machine,
      originLabel: joinOrigin("Messages", machine),
      title: notice.title,
      preview: notice.body?.trim() || null,
      kindLabel: "Message",
    }
  }

  if (projected.originKind === "app" || projected.appId) {
    const appMeta = appSenderMeta(projected.appId ?? "app", projected.originName)
    return {
      icon: appMeta.icon,
      senderLabel: appMeta.label,
      machineLabel: machine,
      originLabel: joinOrigin(appMeta.label, machine),
      title: notice.title,
      preview: notice.body?.trim() || null,
      kindLabel: notice.action ? "Action" : "Notice",
    }
  }

  if (projected.originKind === "assistant") {
    const assistantName = projected.originName?.trim() || notice.agentName?.trim()
    const senderLabel = assistantName
      ? (/^assistant\b/i.test(assistantName) ? assistantName : `Assistant ${assistantName}`)
      : "Assistant"
    return {
      icon: "star",
      senderLabel,
      machineLabel: machine,
      originLabel: joinOrigin(senderLabel, machine),
      title: notice.title,
      preview: notice.body?.trim() || null,
      kindLabel: notice.action ? "Action" : "Notice",
    }
  }

  const fromKernel = notice.origin === "kernel"
  const agentParts = [notice.agentName?.trim() || "Agent", entry.roomTitle?.trim() || null].filter((part): part is string => Boolean(part))
  const senderLabel = projected.originName?.trim() || (fromKernel ? "Chariox" : agentParts.join(" · "))
  return {
    icon: fromKernel ? "bell" : "agent",
    senderLabel,
    machineLabel: machine,
    originLabel: joinOrigin(senderLabel, machine),
    title: notice.title,
    preview: notice.body?.trim() || null,
    kindLabel: notice.action ? "Action" : "Notice",
  }
}

/**
 * Pure per-terminal banner queue reconciliation:
 * - Baselines cards present in each kernel's first loaded snapshot (no reload storm), except the one of a machine that can no longer save.
 * - Enqueues each genuinely new arrival of a banner-worthy card once per terminal (`seenArrivals`, `arrivalOf`).
 * - Drops any queued banner whose card left the Inbox (answered/withdrawn/handled on any client).
 * - Suppresses banners during Do Not Disturb (this device's, or the card's machine's) without replaying them later.
 * - Raises nothing for what came while this screen was locked (`hidden`), also when the unlocked phone gets to read it only now
 *   (`unlocked`): the locked phone has lit up and sounded for it already, and it stands in the Notification center.
 * - Notes which cards waited while a call rang (`waited`).
 */
export function reconcileBannerQueue(
  state: BannerQueueState,
  entries: readonly InboxEntry[],
  loadedKernels: ReadonlySet<string>,
  options: {
    readonly doNotDisturb: boolean
    readonly quietKernels?: ReadonlySet<string>
    readonly appModes?: ReadonlyMap<string, AppNotificationMode>
    readonly preferences?: NotificationDeliveryPreferences
    readonly call?: BannerCall
    readonly hidden?: boolean
    readonly unlocked?: BannerUnlock | null
  },
): BannerQueueState {
  const quiet = (entry: InboxEntry) => options.hidden === true || isQuietEntry(entry, options)
  const cameLocked = (entry: InboxEntry) => entry.kernel.id === options.unlocked?.kernel && raisedAtMs(entry) < options.unlocked.atMs
  const worthyKeys = new Set(
    entries
      .filter(entry => !quiet(entry) && isBannerWorthyEntry(entry, options.appModes, options.preferences))
      .map(entry => entry.key),
  )
  let baselinedKernels = state.baselinedKernels
  let seenArrivals = state.seenArrivals
  let queue = state.queue.filter(key => worthyKeys.has(key))
  let changed = queue.length !== state.queue.length

  const ensureMutableBaselined = () => {
    if (baselinedKernels === state.baselinedKernels) baselinedKernels = new Set(state.baselinedKernels)
    return baselinedKernels as Set<string>
  }
  const markSeen = (entry: InboxEntry) => {
    if (seenArrivals === state.seenArrivals) seenArrivals = new Set(state.seenArrivals)
    const seen = seenArrivals as Set<string>
    seen.add(arrivalOf(entry))
    seen.add(entry.key)
  }

  const newlyBaselined = new Set<string>()
  for (const kernelId of loadedKernels) {
    if (!baselinedKernels.has(kernelId)) {
      ensureMutableBaselined().add(kernelId)
      newlyBaselined.add(kernelId)
      changed = true
    }
  }

  if (newlyBaselined.size > 0) {
    for (const entry of entries) {
      // A machine that can no longer save says so also to a page that is opened later.
      if (newlyBaselined.has(entry.kernel.id) && !seenArrival(entry, seenArrivals) && !isSavingStopped(entry)) {
        markSeen(entry)
        changed = true
      }
    }
  }

  const queuedSet = new Set(queue)
  const arrived = new Set<string>()
  const additions: string[] = []
  for (const entry of entries) {
    if (!baselinedKernels.has(entry.kernel.id)) continue
    if (seenArrival(entry, seenArrivals)) continue
    if (quiet(entry) || cameLocked(entry)) {
      markSeen(entry)
      changed = true
      continue
    }
    if (!isBannerWorthyEntry(entry, options.appModes, options.preferences)) continue
    markSeen(entry)
    changed = true
    arrived.add(entry.key)
    if (!queuedSet.has(entry.key)) {
      queuedSet.add(entry.key)
      additions.push(entry.key)
    }
  }

  if (additions.length > 0) queue = [...queue, ...additions]
  const waited = new Set(options.call === "rings" ? queue : queue.filter(key => state.waited.has(key) && !arrived.has(key)))
  if (!changed && waited.size === state.waited.size) return state
  return { baselinedKernels, seenArrivals, queue, waited }
}

/**
 * The queued card whose banner may show now. While a call rings there is none: the first thing a person sees and hears is the call. Nor
 * while it settles: the notice of a missed call comes then, and only the end of the call says that it may sound.
 */
export function bannerKeyNow(state: BannerQueueState, call: BannerCall): string | undefined {
  if (call === "rings" || call === "settles") return undefined
  return state.queue.find(key => call === null || !state.waited.has(key))
}

/**
 * Whether Do Not Disturb holds this card's banner back: on this terminal's own device (`doNotDisturb`), or on the card's machine
 * (`quietKernels`), so every terminal of the person stays quiet for that machine, also a browser that is not its screen.
 */
export function isQuietEntry(
  entry: InboxEntry,
  options: { readonly doNotDisturb: boolean; readonly quietKernels?: ReadonlySet<string> },
): boolean {
  return options.doNotDisturb || options.quietKernels?.has(entry.kernel.id) === true
}

/**
 * Whether an arriving banner plays a notification chime on this terminal: suppressed under Do Not Disturb,
 * per-App Sound preference (`preferences.appSound`), and per-agent-kind Sound preference (`preferences.kinds`).
 */
export function shouldPlayNotificationSound(
  entry: InboxEntry,
  preferences: NotificationDeliveryPreferences | undefined,
  options: { readonly doNotDisturb: boolean; readonly quietKernels?: ReadonlySet<string> },
): boolean {
  if (isQuietEntry(entry, options)) return false
  if (!isBannerWorthyEntry(entry, undefined, preferences)) return false
  const originKind = entry.card.origin.kind
  if (originKind === "app") {
    const rawAppId = entry.card.origin.appId
    if (!rawAppId || !preferences) return true
    const shortAppId = rawAppId.replace(/^builtin:/, "")
    const setting = preferences.appSound[rawAppId] ?? preferences.appSound[shortAppId]
    return setting ?? true
  }
  if (preferences && (originKind === "room_agent" || originKind === "assistant" || originKind === "chariox")) {
    const pref = preferences.kinds[originKind]
    return pref.enabled && pref.banner && pref.sound
  }
  return true
}

/** Matches `reconcileBannerQueue`'s arrival semantics so folded notices (`folded > 0`) coalesce by card key and never re-chime on timestamp updates. */
export function hasSeenBannerArrival(entry: InboxEntry, seen: ReadonlySet<string>): boolean {
  return seenArrival(entry, seen)
}

export function recordBannerArrival(entry: InboxEntry, seen: Set<string>): void {
  seen.add(arrivalOf(entry))
  seen.add(entry.key)
}

/** Puts a banner that came over an open card before those that wait, so that it keeps its place when they are let go. */
export function bannerToFront(state: BannerQueueState, key: string): BannerQueueState {
  return state.queue[0] === key || !state.queue.includes(key) ? state : { ...state, queue: [key, ...state.queue.filter(item => item !== key)] }
}

/** Hides a banner locally on this terminal without removing or marking the card in the center. */
export function dismissBannerKey(state: BannerQueueState, key: string): BannerQueueState {
  if (!state.queue.includes(key)) return state
  const waited = new Set(state.waited)
  waited.delete(key)
  return {
    baselinedKernels: state.baselinedKernels,
    seenArrivals: state.seenArrivals,
    queue: state.queue.filter(item => item !== key),
    waited,
  }
}
