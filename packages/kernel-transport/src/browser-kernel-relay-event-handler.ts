// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { KernelSocketLane } from "./browser-kernel-request-correlation.js"
import type { DecryptableRelayPayload, RelayKeypair } from "./relay-crypto.js"
import { decryptRelayPayload } from "./relay-crypto.js"
import type {
  KernelEventContext,
  KernelSubscriptionState,
} from "./browser-kernel-subscriptions.js"
import type { BrowserKernelSubscriptionDirectory } from "./browser-kernel-subscription-directory.js"
import {
  kernelEventSessionId,
  type KernelEvent,
  type KernelEventOwner,
} from "./browser-kernel-events.js"
import type { RelayEventFrame } from "./browser-kernel-transport.js"

type RelayEventDecryptor = (
  privateKey: CryptoKey,
  payload: DecryptableRelayPayload,
) => Promise<string>

type BrowserKernelTransportLog = (
  level: "debug" | "info" | "warn",
  event: string,
  fields: Record<string, unknown>,
) => void

type RelayEventFailureStage = "decrypt" | "json" | "delivery"

type BufferedResourceEvent = {
  readonly key: string
  readonly event: KernelEvent
  readonly frame: RelayEventFrame
  readonly lane: Extract<KernelSocketLane, "event" | "inventory_event">
  readonly subscription: KernelSubscriptionState
  readonly relayKeypair: RelayKeypair
  readonly relayDaemonPublicKey: string
}

function resourceSnapshotCoalesceKey(event: KernelEvent): string | null {
  if (event.event !== "kernel_resource_changed") return null
  const record = event as { readonly resource?: unknown; readonly params?: unknown; readonly body?: { readonly snapshot?: unknown } }
  if (typeof record.resource !== "string" || !record.body || !record.body.snapshot) return null
  const params = record.params && typeof record.params === "object" && !Array.isArray(record.params)
    ? record.params as Record<string, unknown>
    : {}
  const keys = Object.keys(params).sort()
  return JSON.stringify([record.resource, keys.map((name) => [name, params[name]])])
}

const relayEventFailureMessages: Record<RelayEventFailureStage, string> = {
  decrypt: "kernel event decrypt failed",
  json: "kernel event JSON decode failed",
  delivery: "kernel event delivery failed",
}

export class BrowserKernelRelayEventHandler {
  private readonly decryptPayload: RelayEventDecryptor
  private readonly subscriptionTails = new Map<string, Promise<void>>()
  private readonly pendingFrameCounts = new Map<string, number>()
  private readonly pendingResourceBatches = new Map<string, BufferedResourceEvent[]>()

  constructor(private readonly dependencies: {
    readonly subscriptionDirectory: BrowserKernelSubscriptionDirectory
    readonly emitKernelEvent: (
      event: KernelEvent,
      context: KernelEventContext,
      lane: Extract<KernelSocketLane, "event" | "inventory_event">,
      owner: KernelEventOwner,
    ) => void
    /** The kernel's task for this subscription ended while the lane stayed up. */
    readonly subscriptionEnded: (
      lane: Extract<KernelSocketLane, "event" | "inventory_event">,
      subscription: KernelSubscriptionState,
    ) => void
    readonly rejectPending: (message: string, lane?: KernelSocketLane) => void
    readonly logTransport: BrowserKernelTransportLog
    readonly decryptPayload?: RelayEventDecryptor
  }) {
    this.decryptPayload = dependencies.decryptPayload ?? decryptRelayPayload
  }

  async handle(frame: RelayEventFrame, lane: KernelSocketLane): Promise<void> {
    if (lane === "control") {
      this.dependencies.logTransport("warn", "relay_event_invalid_control_lane", {
        lane,
        subscriptionId: frame.subscription_id,
        eventId: frame.event_id,
      })
      return
    }
    const directory = this.dependencies.subscriptionDirectory
    const initialSubscription = directory.getByRelayId(frame.subscription_id)
    if (!initialSubscription && (directory.wasRecentlyUnsubscribed(frame.subscription_id) || directory.wasRelayIdRetired(frame.subscription_id))) {
      this.dependencies.logTransport("debug", directory.wasRelayIdRetired(frame.subscription_id) ? "relay_event_retired_subscription" : "relay_event_after_unsubscribe_ignored", { lane, subscriptionId: frame.subscription_id, eventId: frame.event_id })
      return
    }
    const initialKeypair = initialSubscription?.relayKeypair
    const initialDaemonPublicKey = initialSubscription?.relayDaemonPublicKey
    const previous = this.subscriptionTails.get(frame.subscription_id)
    this.pendingFrameCounts.set(frame.subscription_id, (this.pendingFrameCounts.get(frame.subscription_id) ?? 0) + 1)
    let pending: Promise<void>
    if (!previous && initialSubscription && initialKeypair) {
      pending = this.handleOrdered(frame, lane, initialSubscription, initialKeypair, initialDaemonPublicKey)
    } else {
      const binding = initialKeypair ? null : directory.waitForRelayBinding(frame.subscription_id)
      const run = async () => {
        const subscription = initialKeypair ? initialSubscription : await binding
        const relayKeypair = initialKeypair ?? subscription?.relayKeypair
        const relayDaemonPublicKey = initialKeypair ? initialDaemonPublicKey : subscription?.relayDaemonPublicKey
        if (!subscription || !relayKeypair) {
          this.flushPendingResourceBatch(frame.subscription_id)
          this.dependencies.logTransport("debug", "relay_event_unbound_ignored", {
            lane,
            subscriptionId: frame.subscription_id,
            eventId: frame.event_id,
          })
          return
        }
        await this.handleOrdered(frame, lane, subscription, relayKeypair, relayDaemonPublicKey)
      }
      pending = previous ? previous.then(run, run) : run()
    }
    this.subscriptionTails.set(frame.subscription_id, pending)
    try {
      await pending
    } finally {
      const remaining = (this.pendingFrameCounts.get(frame.subscription_id) ?? 1) - 1
      if (remaining <= 0) {
        this.pendingFrameCounts.delete(frame.subscription_id)
        this.flushPendingResourceBatch(frame.subscription_id)
      } else {
        this.pendingFrameCounts.set(frame.subscription_id, remaining)
      }
      if (this.subscriptionTails.get(frame.subscription_id) === pending) {
        this.subscriptionTails.delete(frame.subscription_id)
      }
    }
  }

  private async handleOrdered(
    frame: RelayEventFrame,
    lane: Extract<KernelSocketLane, "event" | "inventory_event">,
    subscription: KernelSubscriptionState,
    relayKeypair: RelayKeypair,
    relayDaemonPublicKey: string | null | undefined,
  ): Promise<void> {
    if (!relayDaemonPublicKey || frame.encrypted_event.sender_public_key !== relayDaemonPublicKey
      || subscription.relayDaemonPublicKey !== relayDaemonPublicKey) {
      this.flushPendingResourceBatch(frame.subscription_id)
      this.dependencies.logTransport("warn", "relay_event_peer_mismatch", {subscriptionId: frame.subscription_id, eventId: frame.event_id})
      return
    }
    if (!this.isCurrentBinding(frame, subscription, relayKeypair) || subscription.relayDaemonPublicKey !== relayDaemonPublicKey) {
      this.flushPendingResourceBatch(frame.subscription_id)
      this.logStaleBinding(frame, lane, subscription, "before_decrypt")
      return
    }
    const bufferedLast = this.pendingResourceBatches.get(frame.subscription_id)?.at(-1)?.frame.event_id ?? null
    const effectiveLastReceivedEventId = bufferedLast !== null && (subscription.lastReceivedEventId === null || bufferedLast > subscription.lastReceivedEventId)
      ? bufferedLast
      : subscription.lastReceivedEventId
    if (effectiveLastReceivedEventId !== null && frame.event_id <= effectiveLastReceivedEventId) {
      this.dependencies.logTransport("debug", "relay_event_replay_ignored", {
        lane,
        subscriptionId: frame.subscription_id,
        sessionId: subscription.sessionId,
        attachmentId: subscription.attachmentId,
        eventId: frame.event_id,
        lastReceivedEventId: effectiveLastReceivedEventId,
      })
      return
    }
    let decrypted: string
    try {
      decrypted = await this.decryptPayload(relayKeypair.privateKey, frame.encrypted_event)
    } catch {
      this.flushPendingResourceBatch(frame.subscription_id)
      if (!this.isCurrentBinding(frame, subscription, relayKeypair) || subscription.relayDaemonPublicKey !== relayDaemonPublicKey) {
        this.logStaleBinding(frame, lane, subscription, "decrypt_failed_after_rebind")
        return
      }
      this.reportFailure(frame, lane, subscription, "decrypt")
      return
    }
    // A frame admitted under the binding above remains valid after it decrypts,
    // even if recovery rotates our keypair during the async decrypt. The
    // subscription and the selected daemon identity must still match.
    if (!this.isCurrentSubscription(frame, subscription) || subscription.relayDaemonPublicKey !== relayDaemonPublicKey) {
      this.flushPendingResourceBatch(frame.subscription_id)
      this.logStaleBinding(frame, lane, subscription, "after_decrypt")
      return
    }

    let event: KernelEvent
    try {
      event = JSON.parse(decrypted) as KernelEvent
      const eventSessionId = kernelEventSessionId(event)
      if (subscription.scope === "session" && eventSessionId && eventSessionId !== subscription.sessionId) {
        this.flushPendingResourceBatch(frame.subscription_id)
        this.dependencies.logTransport("warn", "relay_event_session_mismatch", {
          lane,
          subscriptionId: frame.subscription_id,
          subscriptionSessionId: subscription.sessionId,
          eventSessionId,
          eventId: frame.event_id,
          event: event.event,
        })
        return
      }
    } catch {
      this.flushPendingResourceBatch(frame.subscription_id)
      this.reportFailure(frame, lane, subscription, "json")
      return
    }

    // When a hung page drains queued resource snapshots on the same subscription, replace superseded
    // snapshots of the same (resource, params) before emitting so transient states (like an already-ended
    // answered call) never render for a frame (row 2394).
    const coalesceKey = subscription.scope === "kernel_resources" ? resourceSnapshotCoalesceKey(event) : null
    const hasQueuedPeer = (this.pendingFrameCounts.get(frame.subscription_id) ?? 1) > 1
    if (coalesceKey !== null && hasQueuedPeer) {
      let batch = this.pendingResourceBatches.get(frame.subscription_id)
      if (!batch) {
        batch = []
        this.pendingResourceBatches.set(frame.subscription_id, batch)
      }
      const superseded = batch.findIndex((item) => item.key === coalesceKey)
      if (superseded >= 0) batch.splice(superseded, 1)
      batch.push({ key: coalesceKey, event, frame, lane, subscription, relayKeypair, relayDaemonPublicKey })
      return
    }
    if (coalesceKey !== null) {
      const batch = this.pendingResourceBatches.get(frame.subscription_id)
      if (batch) {
        const superseded = batch.findIndex((item) => item.key === coalesceKey)
        if (superseded >= 0) batch.splice(superseded, 1)
      }
    }
    if (!this.flushPendingResourceBatch(frame.subscription_id)) return
    this.deliverEvent(event, frame, lane, subscription, relayKeypair, relayDaemonPublicKey)
  }

  private flushPendingResourceBatch(subscriptionId: string): boolean {
    const batch = this.pendingResourceBatches.get(subscriptionId)
    if (!batch || batch.length === 0) return true
    this.pendingResourceBatches.delete(subscriptionId)
    for (const item of batch) {
      if (!this.deliverEvent(item.event, item.frame, item.lane, item.subscription, item.relayKeypair, item.relayDaemonPublicKey)) {
        return false
      }
    }
    return true
  }

  private deliverEvent(
    event: KernelEvent,
    frame: RelayEventFrame,
    lane: Extract<KernelSocketLane, "event" | "inventory_event">,
    subscription: KernelSubscriptionState,
    relayKeypair: RelayKeypair,
    relayDaemonPublicKey: string,
  ): boolean {
    const subscriptionEnded = event.event === "subscription_ended"
    const duplicateKernelResume = event.event === "transport_resumed"
      && subscription.scope === "session"
      && subscription.expectedKernelResumeFromEventId !== undefined
      && subscription.expectedKernelResumeFromEventId !== null
      && event.resumed_from_event_id === subscription.expectedKernelResumeFromEventId
    if (subscription.expectedKernelResumeFromEventId !== undefined && event.event !== "heartbeat") {
      subscription.expectedKernelResumeFromEventId = undefined
    }
    try {
      if (!subscriptionEnded && !duplicateKernelResume) this.dependencies.emitKernelEvent(event, {
        scope: subscription.scope,
        sessionId: subscription.sessionId,
        attachmentId: subscription.attachmentId,
        eventId: frame.event_id,
      }, lane, subscription)
    } catch {
      if (!this.isCurrentBinding(frame, subscription, relayKeypair) || subscription.relayDaemonPublicKey !== relayDaemonPublicKey) {
        this.logStaleBinding(frame, lane, subscription, "delivery_failed_after_rebind")
        return false
      }
      this.reportFailure(frame, lane, subscription, "delivery")
      return false
    }

    if (!this.isCurrentSubscription(frame, subscription) || subscription.relayDaemonPublicKey !== relayDaemonPublicKey) {
      this.logStaleBinding(frame, lane, subscription, "after_delivery")
      return false
    }
    subscription.lastReceivedEventId = frame.event_id
    this.dependencies.subscriptionDirectory.persist(subscription)
    this.dependencies.logTransport("debug", `relay_${lane}_delivered`, {
      lane,
      subscriptionId: frame.subscription_id,
      sessionId: subscription.sessionId,
      attachmentId: subscription.attachmentId,
      eventId: frame.event_id,
      event: event.event,
    })
    if (subscriptionEnded) this.dependencies.subscriptionEnded(lane, subscription)
    return true
  }

  private reportFailure(
    frame: RelayEventFrame,
    lane: Extract<KernelSocketLane, "event" | "inventory_event">,
    subscription: KernelSubscriptionState,
    stage: RelayEventFailureStage,
  ): void {
    this.dependencies.logTransport("warn", `relay_event_${stage}_failed`, {
      lane,
      stage,
      subscriptionId: frame.subscription_id,
      sessionId: subscription.sessionId,
      attachmentId: subscription.attachmentId,
      eventId: frame.event_id,
    })
    this.dependencies.rejectPending(relayEventFailureMessages[stage], lane)
  }

  private isCurrentBinding(
    frame: RelayEventFrame,
    subscription: KernelSubscriptionState,
    relayKeypair: RelayKeypair,
  ): boolean {
    return subscription.relayKeypair === relayKeypair
      && this.dependencies.subscriptionDirectory.getByRelayId(frame.subscription_id) === subscription
  }

  private isCurrentSubscription(
    frame: RelayEventFrame,
    subscription: KernelSubscriptionState,
  ): boolean {
    return subscription.relayKeypair !== null
      && this.dependencies.subscriptionDirectory.getByRelayId(frame.subscription_id) === subscription
  }

  private logStaleBinding(
    frame: RelayEventFrame,
    lane: Extract<KernelSocketLane, "event" | "inventory_event">,
    subscription: KernelSubscriptionState,
    phase: string,
  ): void {
    this.dependencies.logTransport("debug", "relay_event_stale_binding_ignored", {
      lane,
      subscriptionId: frame.subscription_id,
      sessionId: subscription.sessionId,
      attachmentId: subscription.attachmentId,
      eventId: frame.event_id,
      phase,
    })
  }
}
