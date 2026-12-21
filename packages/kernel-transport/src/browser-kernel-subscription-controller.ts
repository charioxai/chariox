// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { RelayKeypair } from "./relay-crypto.js"
import type { RelayTarget } from "./browser-kernel-transport.js"
import type { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import {
  BrowserKernelSubscriptionStore,
  kernelResourcesSubscriptionId,
  uiSurfaceSubscriptionId,
  sessionSubscriptionKey,
  subscriptionSocketLane,
  type BrowserKernelSubscriptionStorage,
  type KernelSubscriptionScope,
  type KernelSubscriptionState,
} from "./browser-kernel-subscriptions.js"
import type { KernelSocketLane } from "./browser-kernel-request-correlation.js"
import {
  BrowserKernelSubscriptionDirectory,
} from "./browser-kernel-subscription-directory.js"
import { BrowserKernelSubscriptionSender } from "./browser-kernel-subscription-sender.js"
import { BrowserKernelRequestError } from "./browser-kernel-errors.js"

type BrowserKernelTransportLog = (
  level: "debug" | "info" | "warn",
  event: string,
  fields: Record<string, unknown>,
) => void


type KernelWideScope = Exclude<KernelSubscriptionScope, "session">
const kernelWideSentinel: Readonly<Record<KernelWideScope, string>> = {
  room_list: "__room_list__",
  kernel_resources: kernelResourcesSubscriptionId,
  ui_surface: uiSurfaceSubscriptionId,
}

export class BrowserKernelSubscriptionController {
  readonly directory: BrowserKernelSubscriptionDirectory
  private readonly sender: BrowserKernelSubscriptionSender
  private readonly pendingSubscribes = new Map<string, Promise<void>>()
  private readonly fencedSubscribes = new Set<KernelSubscriptionState>()

  constructor(private readonly dependencies: {
    readonly storageKey: string
    readonly ensureEventSocket: (lane: KernelSocketLane) => Promise<WebSocket>
    readonly daemonPublicKey: (lane: KernelSocketLane) => string | null
    readonly requireRelayTarget: () => RelayTarget
    readonly isEventSocketOpen: (lane: KernelSocketLane) => boolean
    readonly pendingRequests: BrowserKernelRequestCorrelation
    readonly logTransport: BrowserKernelTransportLog
    readonly storage?: BrowserKernelSubscriptionStorage | null
    readonly createRelayKeypair?: () => Promise<RelayKeypair>
    readonly requestId?: () => string
    readonly relaySubscriptionId?: () => string
    readonly registerEventOwner?: (subscription: KernelSubscriptionState) => void
    readonly unregisterEventOwner?: (subscription: KernelSubscriptionState) => void
  }) {
    this.directory = new BrowserKernelSubscriptionDirectory(
      new BrowserKernelSubscriptionStore(dependencies.storageKey, dependencies.storage),
      {
        onAdded: dependencies.registerEventOwner,
        onRemoved: dependencies.unregisterEventOwner,
      },
    )
    this.sender = new BrowserKernelSubscriptionSender({
      ensureEventSocket: dependencies.ensureEventSocket,
      daemonPublicKey: dependencies.daemonPublicKey,
      requireRelayTarget: dependencies.requireRelayTarget,
      pendingRequests: dependencies.pendingRequests,
      subscriptionDirectory: this.directory,
      logTransport: dependencies.logTransport,
      createRelayKeypair: dependencies.createRelayKeypair,
      requestId: dependencies.requestId,
      relaySubscriptionId: dependencies.relaySubscriptionId,
    })
  }

  async subscribeToKernelEvents(sessionId: string, attachmentId: string, options?: { readonly terminalOutput?: boolean; readonly processSamples?: boolean }): Promise<void> {
    const key = sessionSubscriptionKey(sessionId, attachmentId)
    const activeSubscription = this.directory.get(key)
    if (activeSubscription && this.directory.isLive(activeSubscription, this.dependencies.isEventSocketOpen(subscriptionSocketLane(activeSubscription)))) {
      this.dependencies.logTransport("debug", "relay_client_subscribe_reused", {
        sessionId,
        attachmentId,
        subscriptionId: activeSubscription.relaySubscriptionId,
        resumeFromEventId: activeSubscription.lastReceivedEventId,
      })
      return
    }
    const pendingSubscribe = this.pendingSubscribes.get(key)
    if (pendingSubscribe) {
      this.dependencies.logTransport("debug", "relay_client_subscribe_joined", {
        sessionId,
        attachmentId,
        subscriptionId: activeSubscription?.relaySubscriptionId ?? null,
      })
      return pendingSubscribe
    }
    const subscribe = this.createSessionSubscription(key, sessionId, attachmentId, activeSubscription, options?.terminalOutput !== false, options?.processSamples)
    this.pendingSubscribes.set(key, subscribe)
    try {
      await subscribe
    } finally {
      if (this.pendingSubscribes.get(key) === subscribe) {
        this.pendingSubscribes.delete(key)
      }
    }
  }

  /**
   * Marks in-flight subscribes on a socket lane as owned by the old socket
   * generation. Authentication recovery rejects those requests before it
   * replaces the binding; their late failure must not remove the recovered
   * directory entry.
   */
  fencePendingSubscribes(lane: KernelSocketLane): void {
    for (const subscription of this.directory.values()) {
      if (
        subscriptionSocketLane(subscription) === lane
          && this.pendingSubscribes.has(subscription.key)
      ) {
        this.fencedSubscribes.add(subscription)
        this.pendingSubscribes.delete(subscription.key)
      }
    }
  }

  private async createSessionSubscription(
    key: string,
    sessionId: string,
    attachmentId: string,
    activeSubscription: KernelSubscriptionState | null,
    terminalOutput: boolean,
    processSamples: boolean | undefined,
  ): Promise<void> {
    const previousSubscription = activeSubscription ?? this.directory.readStored(key)
    const resumeFromEventId = previousSubscription?.sessionId === sessionId
      && previousSubscription.attachmentId === attachmentId
      ? previousSubscription.lastReceivedEventId
      : null
    const subscription: KernelSubscriptionState = {
      key,
      sessionId,
      attachmentId,
      scope: "session",
      ...(terminalOutput ? {} : { terminalOutput: false }),
      ...(processSamples === undefined ? {} : { processSamples }),
      relaySubscriptionId: "",
      relayKeypair: null,
      lastReceivedEventId: resumeFromEventId,
    }
    this.directory.set(subscription)
    this.directory.persist(subscription)
    try {
      await this.sender.send(subscription, resumeFromEventId)
    } catch (error) {
      const fenced = this.fencedSubscribes.delete(subscription)
      if (!fenced && this.directory.get(key) === subscription) {
        this.directory.clear(key)
      }
      throw error
    } finally {
      this.fencedSubscribes.delete(subscription)
    }
  }

  /** `reused` means the subscription was already live: nothing new was heard from the kernel. */
  subscribeToRoomList(): Promise<"subscribed" | "reused"> {
    return this.subscribeToKernelWide("room_list")
  }

  /** The kernel resource feed's subscription (protocol 1006); its id is what a watch set names. */
  async subscribeToKernelResources(): Promise<{ readonly subscriptionId: string; readonly reused: boolean }> {
    const outcome = await this.subscribeToKernelWide("kernel_resources")
    const subscription = this.directory.get("kernel_resources")
    if (!subscription?.relaySubscriptionId) throw new Error("the kernel resource subscription has no relay id")
    return { subscriptionId: subscription.relaySubscriptionId, reused: outcome === "reused" }
  }

  /** The UI surface subscription (protocol 1025): the kernel pushes its calls to this tab on it, and a registration names its id. */
  async subscribeToUiSurface(): Promise<{ readonly subscriptionId: string; readonly reused: boolean }> {
    const outcome = await this.subscribeToKernelWide("ui_surface")
    const subscription = this.directory.get("ui_surface")
    if (!subscription?.relaySubscriptionId) throw new Error("the UI surface subscription has no relay id")
    return { subscriptionId: subscription.relaySubscriptionId, reused: outcome === "reused" }
  }

  private async subscribeToKernelWide(scope: KernelWideScope): Promise<"subscribed" | "reused"> {
    try {
      return await this.subscribeToKernelWideOnce(scope)
    } catch (error) {
      // The relay fails a subscribe it routed to the kernel's old socket when the kernel registers again,
      // so the kernel is back: subscribe again now instead of at the next Room list poll.
      if (!(error instanceof BrowserKernelRequestError && error.code === "target_disconnected")) throw error
      return this.subscribeToKernelWideOnce(scope)
    }
  }

  private async subscribeToKernelWideOnce(scope: KernelWideScope): Promise<"subscribed" | "reused"> {
    const sessionId = kernelWideSentinel[scope]
    const attachmentId = sessionId
    const key = scope
    const activeSubscription = this.directory.get(key)
    if (activeSubscription && this.directory.isLive(activeSubscription, this.dependencies.isEventSocketOpen(subscriptionSocketLane(activeSubscription)))) {
      this.dependencies.logTransport("debug", "relay_client_subscribe_reused", {
        sessionId,
        attachmentId,
        subscriptionId: activeSubscription.relaySubscriptionId,
        resumeFromEventId: activeSubscription.lastReceivedEventId,
      })
      return "reused"
    }
    const pendingSubscribe = this.pendingSubscribes.get(key)
    if (pendingSubscribe) {
      this.dependencies.logTransport("debug", "relay_client_subscribe_joined", {
        sessionId,
        attachmentId,
        subscriptionId: this.directory.get(key)?.relaySubscriptionId ?? null,
      })
      await pendingSubscribe
      return "subscribed"
    }
    const subscribe = this.createKernelWideSubscription(scope, sessionId, attachmentId, activeSubscription)
    this.pendingSubscribes.set(key, subscribe)
    try {
      await subscribe
    } finally {
      if (this.pendingSubscribes.get(key) === subscribe) {
        this.pendingSubscribes.delete(key)
      }
    }
    return "subscribed"
  }

  clearRoomListSubscription(): void {
    const key = "room_list"
    const subscription = this.directory.get(key)
    if (subscription && this.dependencies.isEventSocketOpen("inventory_event")) {
      void this.sender.unsubscribe(subscription).catch((error) => {
        this.dependencies.logTransport("debug", "relay_client_unsubscribe_failed", {
          sessionId: subscription.sessionId,
          attachmentId: subscription.attachmentId,
          subscriptionId: subscription.relaySubscriptionId,
          error: error instanceof Error ? error.message : String(error),
        })
      })
    }
    this.pendingSubscribes.delete(key)
    if (subscription) {
      this.fencedSubscribes.delete(subscription)
    }
    this.directory.clear(key)
  }

  private async createKernelWideSubscription(
    key: KernelWideScope,
    sessionId: string,
    attachmentId: string,
    activeSubscription: KernelSubscriptionState | null,
  ): Promise<void> {
    // Inventory subscriptions do not support event replay in the pinned relay
    // protocol. Always request the current baseline after reconnect so changes
    // made while the socket was down cannot leave the Room list stale.
    const resumeFromEventId = null
    const subscription: KernelSubscriptionState = {
      key,
      sessionId,
      attachmentId,
      scope: key,
      relaySubscriptionId: "",
      relayKeypair: null,
      lastReceivedEventId: resumeFromEventId,
    }
    this.directory.set(subscription)
    try {
      await this.sender.send(subscription, resumeFromEventId)
    } catch (error) {
      const fenced = this.fencedSubscribes.delete(subscription)
      // Authentication recovery intentionally leaves this old subscription in
      // the directory while the reconnect controller installs its replacement.
      // A late rejection from the old inventory request must not clear the
      // recovered stream before resume can see it.
      if (!fenced && this.directory.get(key) === subscription) {
        if (activeSubscription) {
          this.directory.set(activeSubscription)
        } else {
          this.directory.clear(key)
        }
      }
      throw error
    } finally {
      this.fencedSubscribes.delete(subscription)
    }
  }

  /**
   * Ends the event subscription of one attachment before it is detached: the
   * kernel announces a detached attachment's end on its subscription, and the
   * reconnect path would otherwise resume the retired subscription as well.
   */
  async unsubscribeFromKernelEvents(sessionId: string, attachmentId: string): Promise<void> {
    const key = sessionSubscriptionKey(sessionId, attachmentId)
    const subscription = this.directory.get(key)
    this.pendingSubscribes.delete(key)
    if (subscription) this.fencedSubscribes.delete(subscription)
    this.directory.clear(key)
    if (subscription && this.dependencies.isEventSocketOpen(subscriptionSocketLane(subscription))) await this.sender.unsubscribe(subscription)
  }

  clearSessionSubscriptions(sessionId?: string): void {
    if (this.dependencies.isEventSocketOpen("event")) {
      for (const subscription of this.sessionSubscriptions(sessionId)) {
        void this.sender.unsubscribe(subscription).catch((error) => {
          this.dependencies.logTransport("debug", "relay_client_unsubscribe_failed", {
            sessionId: subscription.sessionId,
            attachmentId: subscription.attachmentId,
            subscriptionId: subscription.relaySubscriptionId,
            error: error instanceof Error ? error.message : String(error),
          })
        })
      }
    }
    this.clearPendingSessionSubscribes(sessionId)
    for (const subscription of this.directory.values()) {
      if (subscription.scope === "session" && (!sessionId || subscription.sessionId === sessionId)) {
        this.fencedSubscribes.delete(subscription)
      }
    }
    this.directory.clearSessionSubscriptionsExcept(null, sessionId)
  }

  clearAll(): void {
    for (const lane of ["event", "inventory_event"] satisfies KernelSocketLane[]) {
      if (!this.dependencies.isEventSocketOpen(lane)) {
        continue
      }
      for (const subscription of this.directory.values().filter((candidate) => subscriptionSocketLane(candidate) === lane)) {
        void this.sender.unsubscribe(subscription).catch((error) => {
          this.dependencies.logTransport("debug", "relay_client_unsubscribe_failed", {
            sessionId: subscription.sessionId,
            attachmentId: subscription.attachmentId,
            subscriptionId: subscription.relaySubscriptionId,
            error: error instanceof Error ? error.message : String(error),
          })
        })
      }
    }
    this.pendingSubscribes.clear()
    this.fencedSubscribes.clear()
    this.directory.clearAll()
  }

  /**
   * Reconnect resubscribe. It is registered as the pending subscribe for its
   * key, so a concurrent subscribe joins it: a second client_subscribe would
   * bind a second key to the same relay subscription and the browser would
   * fail to decrypt every later event.
   */
  async sendRelaySubscribe(
    subscription: KernelSubscriptionState,
    resumeFromEventId: number | null,
  ): Promise<void> {
    const subscribe = this.sender.send(subscription, resumeFromEventId)
    this.pendingSubscribes.set(subscription.key, subscribe)
    try {
      await subscribe
    } finally {
      if (this.pendingSubscribes.get(subscription.key) === subscribe) {
        this.pendingSubscribes.delete(subscription.key)
      }
      this.fencedSubscribes.delete(subscription)
    }
  }

  private clearPendingSessionSubscribes(sessionId?: string): void {
    const prefix = sessionId ? `session:${sessionId}:` : "session:"
    for (const key of this.pendingSubscribes.keys()) {
      if (key.startsWith(prefix)) {
        this.pendingSubscribes.delete(key)
      }
    }
  }

  private sessionSubscriptions(sessionId?: string): KernelSubscriptionState[] {
    return this.directory.values().filter((subscription) => {
      if (subscription.scope !== "session") {
        return false
      }
      return !sessionId || subscription.sessionId === sessionId
    })
  }
}
