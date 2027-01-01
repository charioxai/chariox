// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person's subscriptions over their machines (OSS docs/NOTIFICATION_CENTER_PLAN.md section 6): each connected kernel lists its own
// when the tab is shown, again with each of its Inbox revisions, and answers every change with its new list.
import { useEffect, useState } from "react"
import {
  personInboxResource, personSubscriptionsResource, type KernelId, type KernelRequest, type Navigator, type NotificationSubscriptionMode, type NotificationSubscriptionRow, type NotificationSubscriptions, type NotificationTraceLine, type OutlineKernel, type PersonResponsibility,
} from "@chariox/terminal-domain"
import {
  changeNotificationSubscriberRequest, listNotificationSubscriptionsRequest, pauseNotificationSubscriptionRequest, readNotificationSubscriptions, readNotificationTest,
  readNotificationTrace, readNotificationTraceRequest, removeNotificationSubscriptionRequest, setNotificationSubscriptionModeRequest, testNotificationSubscriptionRequest,
} from "@chariox/terminal-domain/notification-subscriptions"

import { reportBackgroundReadError } from "../ui-error.js"
import { useOptimisticMultiResourceAction } from "./use-action.js"
import { useDataStore } from "./data-context.js"
import { useHolders } from "./use-resource.js"

export type SubscriptionLine =
  | { readonly kind: "subscription"; readonly row: NotificationSubscriptionRow }
  /** A workflow whose runs that need the person come to their Inbox. */
  | { readonly kind: "person"; readonly responsibility: PersonResponsibility }

export interface SubscriptionEntry {
  readonly key: string
  readonly kernel: OutlineKernel
  readonly roomId: string
  readonly roomTitle: string | null
  /** The machine is connected: its rows can be paused, tested, moved and removed, and its events read. */
  readonly connected: boolean
  readonly line: SubscriptionLine
}

/** One subscription across the person's machines: its kernel's id and its own. */
export const subscriptionKey = (kernelId: KernelId, subscriptionId: string) => `${kernelId}\u0000${subscriptionId}`

/** What makes a subscription the same one after it was removed and made again: its machine, Room, subscriber, source and picked options. An App's events share the installation's source id, so the event's own name and the picked
 *  options tell two subscriptions of one installation apart. The kernel keeps the earlier history under the new id, so an open inspector follows the link rather than the id. */
export const subscriptionLink = (entry: SubscriptionEntry): string | null => entry.line.kind === "subscription" && entry.line.row.source
  ? JSON.stringify([entry.kernel.id, entry.roomId, entry.line.row.target, entry.line.row.source.sourceId, entry.line.row.source.name, entry.line.row.filter]) : null

const confirmed = (response: unknown): NotificationSubscriptions => {
  const list = readNotificationSubscriptions(response)
  if (!list) throw new Error("The machine did not confirm the change. Reopen the Subscriptions tab to see where it stands.")
  return list
}

const mapRow = (
  previous: NotificationSubscriptions | undefined,
  subscriptionId: string,
  update: (row: NotificationSubscriptionRow) => NotificationSubscriptionRow | null,
): NotificationSubscriptions | undefined => {
  if (!previous) return undefined
  return {
    ...previous,
    subscriptions: previous.subscriptions.flatMap(row => {
      if (row.subscriptionId !== subscriptionId) return [row]
      const next = update(row)
      return next ? [next] : []
    }),
  }
}

const agentNameInRoom = (entry: SubscriptionEntry, agentId: string): string =>
  entry.kernel.projects.flatMap(project => project.rooms).find(room => room.room.id === entry.roomId)?.agents.find(agent => agent.id === agentId)?.name ?? agentId

/** The list can only be called empty when every machine that can be reached has answered since the tab was opened: a remembered empty list may be out of date, and a machine still connecting, or not heard of yet in this page, may have some. */
export const subscriptionsKnown = (kernels: readonly Pick<OutlineKernel, "id" | "connectivity">[], answered: ReadonlySet<KernelId>): boolean =>
  answered.size > 0 && kernels.every(({ id, connectivity: { state } }) => state === "connected" ? answered.has(id) : state !== "unknown" && state !== "connecting" && state !== "reconnecting")

/** How long after each refused read of a kernel its list is asked for again; after the last, it waits for the Inbox to move. */
export const subscriptionReadRetryMs: readonly number[] = [1_000, 3_000, 9_000]

/** Rows of every machine, in the order each kernel first listed them; the person's own rows follow each kernel's subscriptions.
 *  A machine's remembered rows stay shown while it reconnects, while it is away and after a reload; only a connected machine is asked
 *  again, and only while the tab is shown. Its rows can be changed only while it is connected. */
export function usePersonSubscriptions(navigator: Navigator, kernels: readonly OutlineKernel[], shown: boolean) {
  const store = useDataStore()
  const remembered = useHolders(personSubscriptionsResource)
  const target = (entry: SubscriptionEntry) => ({ kernel: entry.kernel.id, params: undefined })
  const send = async (kernelId: KernelId, request: KernelRequest) => confirmed(await navigator.requestKernel(kernelId, request))
  const pause = useOptimisticMultiResourceAction<NotificationSubscriptions, undefined, [SubscriptionEntry, NotificationSubscriptionRow]>("subscriptions.pause", {
    resource: personSubscriptionsResource,
    target,
    itemKey: (_entry, row) => `sub:${row.subscriptionId}:pause`,
    predict: (previous, _entry, row) => mapRow(previous, row.subscriptionId, current => {
      const paused = !row.paused
      const health = paused ? "paused" : current.health === "paused" ? "ok" : current.health
      return { ...current, paused, health }
    }),
    send: (entry, row) => send(entry.kernel.id, pauseNotificationSubscriptionRequest(row.subscriptionId, !row.paused)),
    failureMessage: (_entry, row) => row.paused ? "Couldn’t resume subscription" : "Couldn’t pause subscription",
    failureDetails: (_previous, entry, row) => ({ machineName: entry.kernel.name, revertedTo: row.paused ? "Paused" : "OK" }),
  })
  const mode = useOptimisticMultiResourceAction<NotificationSubscriptions, undefined, [SubscriptionEntry, NotificationSubscriptionRow, NotificationSubscriptionMode]>("subscriptions.mode", {
    resource: personSubscriptionsResource,
    target,
    itemKey: (_entry, row) => `sub:${row.subscriptionId}:mode`,
    predict: (previous, _entry, row, next) => mapRow(previous, row.subscriptionId, current => ({ ...current, mode: next })),
    send: (entry, row, next) => send(entry.kernel.id, setNotificationSubscriptionModeRequest(row.subscriptionId, next)),
    failureMessage: "Couldn’t update subscription delivery mode",
    failureDetails: (_previous, entry, row) => ({ machineName: entry.kernel.name, revertedTo: row.mode === "steer" ? "Steer" : "Queue" }),
  })
  const move = useOptimisticMultiResourceAction<NotificationSubscriptions, undefined, [SubscriptionEntry, NotificationSubscriptionRow, string]>("subscriptions.move", {
    resource: personSubscriptionsResource,
    target,
    itemKey: (_entry, row) => `sub:${row.subscriptionId}:move`,
    predict: (previous, entry, row, agentId) => mapRow(previous, row.subscriptionId, current => ({
      ...current,
      target: { kind: "agent", agentId },
      subscriberName: agentNameInRoom(entry, agentId),
    })),
    send: (entry, row, agentId) => send(entry.kernel.id, changeNotificationSubscriberRequest(row.subscriptionId, agentId)),
    failureMessage: "Couldn’t move subscription",
    failureDetails: (_previous, entry, row) => ({ machineName: entry.kernel.name, revertedTo: row.subscriberName ?? undefined }),
  })
  const remove = useOptimisticMultiResourceAction<NotificationSubscriptions, undefined, [SubscriptionEntry, NotificationSubscriptionRow]>("subscriptions.remove", {
    resource: personSubscriptionsResource,
    target,
    itemKey: (_entry, row) => `sub:${row.subscriptionId}:remove`,
    predict: (previous, _entry, row) => mapRow(previous, row.subscriptionId, () => null),
    send: (entry, row) => send(entry.kernel.id, removeNotificationSubscriptionRequest(row.subscriptionId)),
    failureMessage: "Couldn’t remove subscription",
    failureDetails: (_previous, entry) => ({ machineName: entry.kernel.name }),
  })
  const reachable = kernels.filter(kernel => kernel.connectivity.state === "connected").map(kernel => kernel.id).join("\n")
  const [answered, setAnswered] = useState<ReadonlySet<KernelId>>(new Set())
  useEffect(() => {
    const asked = shown ? reachable.split("\n").filter(Boolean) as KernelId[] : []
    // A machine that went away, or a tab that was closed, has to answer again.
    setAnswered(before => { const kept = asked.filter(id => before.has(id)); return kept.length === before.size ? before : new Set(kept) })
    if (!shown) return
    let current = true
    const retries = new Map<KernelId, ReturnType<typeof setTimeout>>()
    // A refused or unanswered read is asked again a few times, so a list that failed once while the connection stays healthy and the Inbox
    // does not move is not left empty or stale; a newer read of the kernel replaces its pending retry.
    const read = (kernelId: KernelId, failures: number) => {
      clearTimeout(retries.get(kernelId))
      const fresh = pause.fence(kernelId, undefined)
      void navigator.requestKernel(kernelId, listNotificationSubscriptionsRequest()).then(confirmed)
        .then(list => {
          if (!current) return
          if (fresh()) store.put(personSubscriptionsResource, kernelId, undefined, list)
          setAnswered(before => before.has(kernelId) ? before : new Set([...before, kernelId]))
        })
        .catch(error => {
          reportBackgroundReadError("subscriptions.list", error)
          const delay = subscriptionReadRetryMs[failures]
          if (current && delay !== undefined) retries.set(kernelId, setTimeout(() => read(kernelId, failures + 1), delay))
        })
    }
    // A kernel moves its Inbox's revision when a subscription changes on any client, or a flag comes or goes with one's health.
    const stops = asked.map(kernelId => navigator.watchKernelResource(kernelId, personInboxResource, undefined, {}, () => read(kernelId, 0)))
    return () => { current = false; for (const timer of retries.values()) clearTimeout(timer); for (const stop of stops) stop() }
  }, [navigator, store, reachable, shown])
  const entries = kernels.flatMap((kernel): SubscriptionEntry[] => {
    const list = remembered.find(holder => holder.kernel === kernel.id)?.data
    if (!list) return []
    const rooms = kernel.projects.flatMap(project => project.rooms)
    const roomTitle = (roomId: string) => rooms.find(entry => entry.room.id === roomId)?.room.title ?? null
    const connected = kernel.connectivity.state === "connected"
    return [
      ...list.subscriptions.map(row => ({ key: subscriptionKey(kernel.id, row.subscriptionId), kernel, roomId: row.roomId, roomTitle: roomTitle(row.roomId), connected, line: { kind: "subscription", row } as const })),
      ...list.responsibilities.map(responsibility => ({ key: `${kernel.id}\u0000${responsibility.roomId}\u0000${responsibility.workflowId}`, kernel, roomId: responsibility.roomId, roomTitle: roomTitle(responsibility.roomId), connected, line: { kind: "person", responsibility } as const })),
    ]
  })
  return { entries, known: subscriptionsKnown(kernels, answered), pause, mode, move, remove }
}

/** A dry run on the subscription's kernel: who the source's latest event would wake. Nothing is sent and no counter moves. */
export async function testSubscription(navigator: Navigator, entry: SubscriptionEntry, row: NotificationSubscriptionRow): Promise<string> {
  const result = readNotificationTest(await navigator.requestKernel(entry.kernel.id, testNotificationSubscriptionRequest(row.subscriptionId)))
  if (result === null) throw new Error("The machine did not answer the test. Try again.")
  return result
}

export async function subscriptionTrace(navigator: Navigator, kernelId: KernelId, subscriptionId: string): Promise<readonly NotificationTraceLine[]> {
  const lines = readNotificationTrace(await navigator.requestKernel(kernelId, readNotificationTraceRequest(subscriptionId)))
  if (lines === null) throw new Error("The machine did not send the subscription's events. Close and reopen it.")
  return lines
}

/** What each recent event of the inspected subscription did, read again with each Inbox revision of its kernel: the kernel moves it with
 *  every line it writes (a delivery, a filtered or held event, a dropped loop), so an open inspector follows without polling. */
export function useSubscriptionTrace(navigator: Navigator, entry: SubscriptionEntry | null): readonly NotificationTraceLine[] {
  const [trace, setTrace] = useState<{ readonly key: string; readonly lines: readonly NotificationTraceLine[] } | null>(null)
  const row = entry?.line.kind === "subscription" ? entry.line.row : null
  const kernelId = entry?.connected && row ? entry.kernel.id : null, subscriptionId = row?.subscriptionId ?? null, key = entry?.key ?? null
  useEffect(() => {
    if (!kernelId || !subscriptionId || !key) return
    let current = true
    const stop = navigator.watchKernelResource(kernelId, personInboxResource, undefined, {}, () => {
      void subscriptionTrace(navigator, kernelId, subscriptionId).then(lines => {
        if (current) setTrace({ key, lines })
      }).catch(error => reportBackgroundReadError("subscriptions.trace", error))
    })
    return () => { current = false; stop() }
  }, [navigator, kernelId, subscriptionId, key])
  return trace && trace.key === key ? trace.lines : []
}
