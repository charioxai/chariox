// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import {
  createRelayKeypair,
  type RelayKeypair,
} from "./relay-crypto.js"
import type { RelayTarget } from "./browser-kernel-transport.js"
import type { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import type { KernelSubscriptionState } from "./browser-kernel-subscriptions.js"
import {
  subscriptionSocketLane, subscriptionContentScope,
} from "./browser-kernel-subscriptions.js"
import type { BrowserKernelSubscriptionDirectory } from "./browser-kernel-subscription-directory.js"
import type { KernelSocketLane } from "./browser-kernel-request-correlation.js"

const requestTimeoutMs = 120_000
// A kernel-wide subscribe (the Room list's inventory, the resource feed) is what a kernel connection waits on. One sent while the
// kernel was unreachable is lost without a reply; failing it fast lets a fresh connection take over
// once the kernel is back instead of after two minutes.
export const roomListSubscribeTimeoutMs = 5_000

type BrowserKernelTransportLog = (
  level: "debug" | "info" | "warn",
  event: string,
  fields: Record<string, unknown>,
) => void

export class BrowserKernelSubscriptionSender {
  private readonly pendingSends = new WeakMap<KernelSubscriptionState, Promise<void>>()
  private readonly boundSockets = new WeakMap<KernelSubscriptionState, WebSocket>()
  constructor(private readonly dependencies: {
    readonly ensureEventSocket: (lane: KernelSocketLane) => Promise<WebSocket>
    readonly daemonPublicKey: (lane: KernelSocketLane) => string | null
    readonly requireRelayTarget: () => RelayTarget
    readonly pendingRequests: BrowserKernelRequestCorrelation
    readonly subscriptionDirectory: BrowserKernelSubscriptionDirectory
    readonly logTransport: BrowserKernelTransportLog
    readonly createRelayKeypair?: () => Promise<RelayKeypair>
    readonly requestId?: () => string
    readonly relaySubscriptionId?: () => string
  }) {}

  send(subscription: KernelSubscriptionState, resumeFromEventId: number | null): Promise<void> {
    const pending = this.pendingSends.get(subscription)
    if (pending) return pending
    const attempt = this.sendOnce(subscription, resumeFromEventId).finally(() => {
      if (this.pendingSends.get(subscription) === attempt) this.pendingSends.delete(subscription)
    })
    this.pendingSends.set(subscription, attempt)
    return attempt
  }

  private async sendOnce(
    subscription: KernelSubscriptionState,
    resumeFromEventId: number | null,
  ): Promise<void> {
    this.requireOwnedSubscription(subscription)
    const lane = subscriptionSocketLane(subscription)
    const socket = await this.dependencies.ensureEventSocket(lane)
    this.requireOwnedSubscription(subscription)
    requireOpenSocket(socket, lane)
    if (this.dependencies.subscriptionDirectory.isLive(subscription, true) && this.boundSockets.get(subscription) === socket) return
    const requestId = this.dependencies.requestId?.() ?? crypto.randomUUID()
    const keypair = await (this.dependencies.createRelayKeypair ?? createRelayKeypair)()
    this.requireOwnedSubscription(subscription)
    // Key generation is asynchronous. Reacquire the lane socket if it closed
    // during that gap, and use the replacement for the correlated request.
    const sendSocket = socket.readyState === WebSocket.OPEN
      ? socket
      : await this.dependencies.ensureEventSocket(lane)
    this.requireOwnedSubscription(subscription)
    requireOpenSocket(sendSocket, lane)
    const daemonPublicKey = this.dependencies.daemonPublicKey(lane)
    if (!daemonPublicKey) throw new Error("relay daemon public key is missing")
    const subscriptionId = this.dependencies.relaySubscriptionId?.() ?? crypto.randomUUID()
    this.dependencies.subscriptionDirectory.bindRelay(subscription, keypair, daemonPublicKey, subscriptionId)
    this.boundSockets.set(subscription, sendSocket)

    try {
      await new Promise<void>((resolve, reject) => {
        this.dependencies.pendingRequests.register({
          lane,
          requestId,
          requestKind: "ClientSubscribe",
          resolve: () => resolve(),
          reject,
          relayPrivateKey: keypair.privateKey,
          relayDaemonPublicKey: daemonPublicKey,
          timeoutMs: subscription.scope === "session" ? requestTimeoutMs : roomListSubscribeTimeoutMs,
          timeoutMessage: "kernel subscription timed out",
          // A kernel that restarted or dropped the attachment answers this; the Room attaches again.
          expectedFailure: (_message, code) => code === "attachment_not_found" || code === "attachment_not_in_session",
        })
        try {
          const target = this.dependencies.requireRelayTarget()
          requireOpenSocket(sendSocket, lane)
          sendSocket.send(JSON.stringify({
            kind: "client_subscribe",
            request_id: requestId,
            subscription_id: subscriptionId,
            target,
            session_id: subscription.sessionId,
            attachment_id: subscription.attachmentId,
            client_public_key: keypair.publicKeyBase64,
            resume_from_event_id: resumeFromEventId,
            subscription_scope: subscriptionContentScope(subscription),
          }))
          this.dependencies.logTransport("info", "relay_client_subscribe_send", {
            requestId,
            subscriptionId,
            sessionId: subscription.sessionId,
            attachmentId: subscription.attachmentId,
            subscriptionScope: subscription.scope === "session" ? null : subscription.scope,
            lane,
            resumeFromEventId,
            target,
          })
        } catch (error) {
          this.dependencies.pendingRequests.delete(requestId)
          reject(error instanceof Error ? error : new Error(String(error)))
        }
      })
    } catch (error) {
      // A recovery can bind a fresh keypair before this old request's
      // rejection continuation runs. Only the attempt that installed this
      // keypair may clear it.
      if (subscription.relayKeypair === keypair) {
        if (this.boundSockets.get(subscription) === sendSocket) {
          this.boundSockets.delete(subscription)
        }
        this.dependencies.subscriptionDirectory.clearRelayBinding(subscription)
      }
      throw error
    }
  }

  private requireOwnedSubscription(subscription: KernelSubscriptionState): void {
    if (this.dependencies.subscriptionDirectory.get(subscription.key) !== subscription) {
      throw new Error("kernel subscription removed")
    }
  }

  async unsubscribe(subscription: KernelSubscriptionState): Promise<void> {
    const keypair = subscription.relayKeypair
    if (!keypair) {
      return
    }
    const daemonPublicKey = subscription.relayDaemonPublicKey
    if (!daemonPublicKey) throw new Error("relay daemon public key is missing")
    const subscriptionId = subscription.relaySubscriptionId
    const lane = subscriptionSocketLane(subscription)
    const socket = this.boundSockets.get(subscription)
    if (!socket || socket.readyState !== WebSocket.OPEN) return
    const requestId = this.dependencies.requestId?.() ?? crypto.randomUUID()

    this.dependencies.subscriptionDirectory.markUnsubscribePending(subscriptionId)
    try {
      await new Promise<void>((resolve, reject) => {
        this.dependencies.pendingRequests.register({
          lane,
          requestId,
          requestKind: "ClientUnsubscribe",
          resolve: () => resolve(),
          reject,
          relayPrivateKey: keypair.privateKey,
          relayDaemonPublicKey: daemonPublicKey,
          timeoutMs: requestTimeoutMs,
          timeoutMessage: "kernel unsubscribe timed out",
        })
        try {
          requireOpenSocket(socket, lane)
          socket.send(JSON.stringify({
            kind: "client_unsubscribe",
            request_id: requestId,
            subscription_id: subscriptionId,
            client_public_key: keypair.publicKeyBase64,
          }))
          this.dependencies.logTransport("info", "relay_client_unsubscribe_send", {
            requestId,
            subscriptionId,
            sessionId: subscription.sessionId,
            attachmentId: subscription.attachmentId,
            subscriptionScope: subscription.scope,
            lane,
          })
        } catch (error) {
          this.dependencies.pendingRequests.delete(requestId)
          reject(error instanceof Error ? error : new Error(String(error)))
        }
      })
      if (this.boundSockets.get(subscription) === socket) {
        this.boundSockets.delete(subscription)
      }
    } catch (error) {
      this.dependencies.subscriptionDirectory.forgetUnsubscribePending(subscriptionId)
      throw error
    }
  }
}

function requireOpenSocket(socket: WebSocket, lane: KernelSocketLane): void {
  if (socket.readyState !== WebSocket.OPEN) {
    throw new Error(`kernel ${lane} socket is not open`)
  }
}
