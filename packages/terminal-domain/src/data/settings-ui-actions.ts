// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Kernel RPC helpers for S6 Settings, Dictation, Notifications, Subscriptions and Skills UI actions.
// Deep-imported only by the lazy UI-surface chunk so first-load bundle bytes stay unchanged
// and views never call navigator.requestKernel or link.send directly.
import {
  browserRestartRequest,
  type DictationProvider,
  type KernelDictation,
  type KernelId,
  type Navigator,
  type NotificationSubscriptionMode,
} from "../index.js"
import {
  setInboxCardStateRequest,
  setInboxMuteRequest,
  type InboxCardChange,
} from "../notification-center/person-inbox.js"
import {
  changeNotificationSubscriberRequest,
  listNotificationSubscriptionsRequest,
  pauseNotificationSubscriptionRequest,
  readNotificationSubscriptions,
  readNotificationTest,
  removeNotificationSubscriptionRequest,
  setNotificationSubscriptionModeRequest,
  testNotificationSubscriptionRequest,
  type NotificationSubscriptionRow,
} from "../notification-center/notification-subscriptions.js"
import { createNotificationAgentTrigger, notificationInventory } from "../notifications.js"

export type SettingsActionOutcome =
  | { readonly ok: true; readonly detail?: Readonly<Record<string, unknown>> }
  | { readonly ok: false; readonly code: string; readonly reason: string }

export interface BrowserRestartHost {
  readonly open: (kernelId: KernelId) => {
    readonly client: Promise<{ send(request: unknown, options?: { readonly timeoutMs?: number; readonly retryOnTimeout?: boolean }): Promise<unknown> }>
    readonly close: () => Promise<void>
  }
}

const same = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase()

/** Restarts a machine's browser via its kernel browser link, as Settings > Apps does. */
export async function restartKernelBrowser(host: BrowserRestartHost, kernelId: KernelId): Promise<SettingsActionOutcome> {
  const link = host.open(kernelId)
  try {
    const client = await link.client
    await client.send(browserRestartRequest, { timeoutMs: 90_000, retryOnTimeout: false })
    return { ok: true, detail: { kernel: kernelId, restarted: true } }
  } catch (error) {
    return { ok: false, code: "browser_restart_failed", reason: error instanceof Error ? error.message : String(error) }
  } finally {
    await link.close().catch(() => {})
  }
}

/** Sets a kernel's dictation service or starts downloading its local Whisper model, as Settings > Dictation does. */
export async function configureKernelDictation(
  dictation: KernelDictation,
  kernelId: KernelId,
  action: "set_service" | "download_model",
  service?: DictationProvider | null,
): Promise<SettingsActionOutcome> {
  try {
    const status = action === "download_model"
      ? await dictation.downloadModel(kernelId)
      : await dictation.setService(kernelId, service ?? null)
    return {
      ok: true,
      detail: {
        kernel: kernelId,
        configured: status.configured,
        service: status.service ?? "none",
        modelState: status.model.state,
      },
    }
  } catch (error) {
    return { ok: false, code: "dictation_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Updates read or snooze state for one or more Notification Center inbox cards on a kernel. */
export async function updateInboxCardState(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  cardIds: readonly string[],
  change: InboxCardChange,
): Promise<SettingsActionOutcome> {
  try {
    const reply = await navigator.requestKernel(kernelId, setInboxCardStateRequest(cardIds, change))
    if (!("PersonInbox" in reply)) return { ok: false, code: "inbox_change_failed", reason: "The kernel did not confirm the inbox change." }
    return { ok: true, detail: { kernel: kernelId, card_ids: [...cardIds] } }
  } catch (error) {
    return { ok: false, code: "inbox_change_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Mutes or unmutes an agent's notices in the Notification Center on a kernel. */
export async function setInboxAgentMute(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  roomId: string,
  agentId: string,
  muted: boolean,
): Promise<SettingsActionOutcome> {
  try {
    const reply = await navigator.requestKernel(kernelId, setInboxMuteRequest({ roomId, agentId }, muted))
    if (!("PersonInbox" in reply)) return { ok: false, code: "inbox_mute_failed", reason: "The kernel did not confirm the mute change." }
    return { ok: true, detail: { kernel: kernelId, room: roomId, agent: agentId, muted } }
  } catch (error) {
    return { ok: false, code: "inbox_mute_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Lists notification subscriptions on a kernel. */
export async function listKernelSubscriptions(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
): Promise<readonly NotificationSubscriptionRow[]> {
  const reply = await navigator.requestKernel(kernelId, listNotificationSubscriptionsRequest())
  const parsed = readNotificationSubscriptions(reply)
  if (!parsed) throw new Error("The kernel did not return its notification subscriptions.")
  return parsed.subscriptions
}

export type SubscriptionChangeAction =
  | { readonly action: "pause" }
  | { readonly action: "resume" }
  | { readonly action: "set_mode"; readonly mode: NotificationSubscriptionMode }
  | { readonly action: "change_subscriber"; readonly agentId: string }
  | { readonly action: "remove" }
  | { readonly action: "test" }

/** Performs a kernel-owned notification subscription action (pause, resume, set_mode, change_subscriber, remove, test). */
export async function changeKernelSubscription(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  subscriptionId: string,
  change: SubscriptionChangeAction,
): Promise<SettingsActionOutcome> {
  try {
    if (change.action === "test") {
      const reply = await navigator.requestKernel(kernelId, testNotificationSubscriptionRequest(subscriptionId))
      const result = readNotificationTest(reply)
      if (result === null) return { ok: false, code: "subscription_test_failed", reason: "The kernel did not answer the subscription test." }
      return { ok: true, detail: { subscription_id: subscriptionId, result } }
    }
    const request = change.action === "pause" ? pauseNotificationSubscriptionRequest(subscriptionId, true)
      : change.action === "resume" ? pauseNotificationSubscriptionRequest(subscriptionId, false)
      : change.action === "set_mode" ? setNotificationSubscriptionModeRequest(subscriptionId, change.mode)
      : change.action === "change_subscriber" ? changeNotificationSubscriberRequest(subscriptionId, change.agentId)
      : removeNotificationSubscriptionRequest(subscriptionId)
    const reply = await navigator.requestKernel(kernelId, request)
    if (!readNotificationSubscriptions(reply)) return { ok: false, code: "subscription_change_failed", reason: "The kernel did not confirm the subscription change." }
    return { ok: true, detail: { subscription_id: subscriptionId, action: change.action } }
  } catch (error) {
    return { ok: false, code: "subscription_change_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Subscribes an agent in a Room to a notification source (by source id or display name), as NotificationSourceMenu does. */
export async function subscribeAgentToNotificationSource(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  agentId: string,
  sourceQuery: string,
): Promise<SettingsActionOutcome> {
  try {
    const inventory = await notificationInventory(request => navigator.requestKernel(kernelId, request), sessionId)
    const byId = inventory.sources.filter(source => source.id === sourceQuery)
    const matches = byId.length > 0 ? byId : inventory.sources.filter(source => same(source.name, sourceQuery))
    if (matches.length === 0) {
      const names = inventory.sources.map(source => `"${source.name}"`).join(", ") || "none"
      return { ok: false, code: "source_not_found", reason: `No notification source "${sourceQuery}". Available: ${names}` }
    }
    if (matches.length > 1) {
      return { ok: false, code: "ambiguous_source", reason: `Several notification sources match "${sourceQuery}"; name one by id.` }
    }
    const chosen = matches[0]!
    if (!chosen.available) return { ok: false, code: "source_unavailable", reason: `Notification source "${chosen.name}" is currently offline.` }
    const reply = await navigator.requestKernel(kernelId, createNotificationAgentTrigger(sessionId, agentId, chosen.source))
    if (!("AgentTriggerCreated" in reply)) return { ok: false, code: "subscribe_failed", reason: "The kernel did not create the notification trigger." }
    return { ok: true, detail: { source_id: chosen.id, source_name: chosen.name, agent: agentId } }
  } catch (error) {
    return { ok: false, code: "subscribe_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}
