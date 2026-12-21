// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy-loaded Desktop OS Open With bridge helper (only imported when running inside Chariox Desktop).
import type { ClientStorage } from "@chariox/terminal-domain"

import {
  isOpenWithAcked,
  isOpenWithCompleted,
  isOpenWithPersistedAcked,
  markOpenWithAcked,
  syncOpenWithPendingSnapshot,
} from "./data/open-with-receipts.js"
import type { OpenWithDelivery } from "./data/use-app-file-handoff.js"

interface DesktopOpenWithHost {
  readonly subscribe?: (
    listener: (event: OpenWithDelivery) => void,
    onSnapshot?: (pendingIds: readonly string[]) => void,
  ) => (() => void) | void
  readonly consume?: (deliveryId: string) => Promise<boolean> | boolean | void
}

export interface DesktopOpenWithAppTarget {
  readonly kernelId: import("@chariox/terminal-domain").KernelId
  readonly installationId: string
  readonly name: string
  readonly windowMode?: import("@chariox/terminal-domain").AppWindowMode
}

export interface DesktopOpenWithController {
  sync(apps: readonly DesktopOpenWithAppTarget[], openAppView: OpenAppViewFn): void
  ack(deliveryId: string): Promise<boolean>
  close(): void
}

type OpenAppViewFn = (
  kernelId: DesktopOpenWithAppTarget["kernelId"],
  installationId: string,
  name: string,
  windowMode?: DesktopOpenWithAppTarget["windowMode"],
) => void

let nonce = 0

export function subscribeDesktopOpenWith(
  host: DesktopOpenWithHost,
  onDelivery: (delivery: OpenWithDelivery) => void,
  onSnapshot?: (pendingIds: readonly string[]) => void,
): () => void {
  const unsubscribe = host.subscribe?.(event => {
    if (!event.installationId || !event.files.length) return
    const deliveryId = event.deliveryId?.trim() || `ow-${++nonce}`
    onDelivery({ ...event, deliveryId })
  }, onSnapshot)
  return () => { unsubscribe?.() }
}

/**
 * Maintains a single stable Desktop Open With subscription across React re-renders and guarantees
 * window opening is strictly idempotent by `deliveryId` (never spawning duplicate windows for
 * `multiple`-mode Apps while a batch is pending or replayed).
 */
const MAX_RETAINED_ACKED_OPEN_WITH_IDS = 512

export function startDesktopOpenWith(
  host: DesktopOpenWithHost,
  initialApps: readonly DesktopOpenWithAppTarget[],
  initialOpenAppView: OpenAppViewFn,
  onQueueChange: (queue: readonly OpenWithDelivery[]) => void,
  storage?: ClientStorage | null,
): DesktopOpenWithController {
  let apps = initialApps
  let openAppView = initialOpenAppView
  let queue: OpenWithDelivery[] = []
  let closed = false
  const openedIds = new Set<string>()
  const ackedIds = new Set<string>()
  const inFlightReackIds = new Set<string>()

  const isAlreadyAcked = (deliveryId: string) =>
    ackedIds.has(deliveryId)
    || isOpenWithAcked(deliveryId)
    || isOpenWithPersistedAcked(deliveryId, storage)

  const rememberAcked = (deliveryId: string) => {
    ackedIds.delete(deliveryId)
    ackedIds.add(deliveryId)
    while (ackedIds.size > MAX_RETAINED_ACKED_OPEN_WITH_IDS) {
      const oldest = ackedIds.values().next().value
      if (oldest === undefined) break
      ackedIds.delete(oldest)
    }
  }

  const consumeDelivery = async (deliveryId: string): Promise<boolean> => {
    if (!host.consume) return true
    try {
      return (await host.consume(deliveryId)) !== false
    } catch {
      return false
    }
  }

  const reackCompletedDelivery = (deliveryId: string) => {
    if (closed || isAlreadyAcked(deliveryId) || inFlightReackIds.has(deliveryId)) return
    inFlightReackIds.add(deliveryId)
    void consumeDelivery(deliveryId).then(ok => {
      inFlightReackIds.delete(deliveryId)
      if (!ok || closed) return
      openedIds.delete(deliveryId)
      rememberAcked(deliveryId)
      markOpenWithAcked(deliveryId, storage)
    })
  }

  const openPendingOnce = () => {
    if (closed) return
    for (const delivery of queue) {
      if (openedIds.has(delivery.deliveryId) || isAlreadyAcked(delivery.deliveryId) || isOpenWithCompleted(delivery.deliveryId, storage)) continue
      const target = apps.find(app => app.installationId === delivery.installationId)
      if (!target) continue
      openedIds.add(delivery.deliveryId)
      openAppView(target.kernelId, target.installationId, target.name, target.windowMode)
    }
  }

  const stop = subscribeDesktopOpenWith(
    host,
    delivery => {
      if (closed || isAlreadyAcked(delivery.deliveryId)) return
      if (isOpenWithCompleted(delivery.deliveryId, storage)) {
        reackCompletedDelivery(delivery.deliveryId)
        return
      }
      if (!queue.some(existing => existing.deliveryId === delivery.deliveryId)) {
        queue = [...queue, delivery]
        onQueueChange(queue)
      }
      openPendingOnce()
    },
    pendingIds => {
      if (closed) return
      syncOpenWithPendingSnapshot(pendingIds, storage)
    },
  )

  return {
    sync(nextApps, nextOpenAppView) {
      if (closed) return
      apps = nextApps
      openAppView = nextOpenAppView
      if (queue.length > 0) openPendingOnce()
    },
    async ack(deliveryId) {
      if (closed) return false
      const ok = await consumeDelivery(deliveryId)
      if (ok && !closed) {
        openedIds.delete(deliveryId)
        rememberAcked(deliveryId)
        queue = queue.filter(entry => entry.deliveryId !== deliveryId)
        onQueueChange(queue)
      }
      return ok && !closed
    },
    close() {
      if (closed) return
      closed = true
      queue = []
      openedIds.clear()
      ackedIds.clear()
      inFlightReackIds.clear()
      stop()
    },
  }
}
