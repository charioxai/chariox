// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { RelayKeypair } from "./relay-crypto.js"
import {
  BrowserKernelSubscriptionStore,
  type KernelSubscriptionState,
  type StoredKernelSubscriptionState,
} from "./browser-kernel-subscriptions.js"

type BrowserKernelSubscriptionLifecycle = {
  readonly onAdded?: (subscription: KernelSubscriptionState) => void
  readonly onRemoved?: (subscription: KernelSubscriptionState) => void
}

const retiredRelaySubscriptionLimit = 256

export class BrowserKernelSubscriptionDirectory {
  private readonly subscriptions = new Map<string, KernelSubscriptionState>()
  private readonly subscriptionsByRelayId = new Map<string, KernelSubscriptionState>()
  private readonly recentlyUnsubscribedRelayIds = new Map<string, true>()
  private readonly retiredRelayIds = new Set<string>()

  private readonly pendingRelayBindings = new Map<string, {
    readonly promise: Promise<KernelSubscriptionState | null>
    readonly finish: (subscription: KernelSubscriptionState | null) => void
  }>()

  constructor(
    private readonly store: BrowserKernelSubscriptionStore,
    private readonly lifecycle: BrowserKernelSubscriptionLifecycle = {},
  ) {}

  get size(): number {
    return this.subscriptions.size
  }

  get(key: string): KernelSubscriptionState | null {
    return this.subscriptions.get(key) ?? null
  }

  getByRelayId(relaySubscriptionId: string): KernelSubscriptionState | null {
    return this.subscriptionsByRelayId.get(relaySubscriptionId) ?? null
  }

  wasRecentlyUnsubscribed(relaySubscriptionId: string): boolean {
    return this.recentlyUnsubscribedRelayIds.has(relaySubscriptionId)
  }

  markUnsubscribePending(relaySubscriptionId: string): void {
    this.recentlyUnsubscribedRelayIds.delete(relaySubscriptionId)
    this.recentlyUnsubscribedRelayIds.set(relaySubscriptionId, true)
    while (this.recentlyUnsubscribedRelayIds.size > retiredRelaySubscriptionLimit) {
      const oldest = this.recentlyUnsubscribedRelayIds.keys().next().value
      if (oldest === undefined) break
      this.recentlyUnsubscribedRelayIds.delete(oldest)
    }
  }

  forgetUnsubscribePending(relaySubscriptionId: string): void {
    this.recentlyUnsubscribedRelayIds.delete(relaySubscriptionId)
  }

  wasRelayIdRetired(id: string): boolean {
    return this.retiredRelayIds.has(id)
  }

  private retireRelayId(id: string): void {
    if (!this.subscriptionsByRelayId.delete(id) || !id) return
    // Packets already in flight may arrive after unsubscribe. Keep only recent identities.
    this.retiredRelayIds.delete(id)
    this.retiredRelayIds.add(id)
    if (this.retiredRelayIds.size > 256) this.retiredRelayIds.delete(this.retiredRelayIds.values().next().value!)
  }

  // a frame can beat asynchronous registration.
  // Share one bounded wait per id; retired/unknown streams expire quietly.
  waitForRelayBinding(relaySubscriptionId: string): Promise<KernelSubscriptionState | null> {
    const current = this.getByRelayId(relaySubscriptionId)
    if (current?.relayKeypair) return Promise.resolve(current)
    const pending = this.pendingRelayBindings.get(relaySubscriptionId)
    if (pending) return pending.promise
    if (this.pendingRelayBindings.size >= 64) return Promise.resolve(null)
    let done = false
    let resolveBinding!: (subscription: KernelSubscriptionState | null) => void
    const promise = new Promise<KernelSubscriptionState | null>(resolve => { resolveBinding = resolve })
    const timer = setTimeout(() => entry.finish(null), 500)
    const entry = { promise, finish: (subscription: KernelSubscriptionState | null) => {
      if (done) return
      done = true
      clearTimeout(timer)
      if (this.pendingRelayBindings.get(relaySubscriptionId) === entry) {
        this.pendingRelayBindings.delete(relaySubscriptionId)
      }
      resolveBinding(subscription)
    } }
    this.pendingRelayBindings.set(relaySubscriptionId, entry)
    return promise
  }

  values(): KernelSubscriptionState[] {
    return Array.from(this.subscriptions.values())
  }

  set(subscription: KernelSubscriptionState): void {
    const previous = this.subscriptions.get(subscription.key)
    if (previous && previous !== subscription) {
      this.lifecycle.onRemoved?.(previous)
    }
    if (previous) {
      this.retireRelayId(previous.relaySubscriptionId)
    }
    this.subscriptions.set(subscription.key, subscription)
    this.retiredRelayIds.delete(subscription.relaySubscriptionId)
    this.subscriptionsByRelayId.set(subscription.relaySubscriptionId, subscription)
    if (previous !== subscription) {
      this.lifecycle.onAdded?.(subscription)
    }
  }

  bindRelay(subscription: KernelSubscriptionState, relayKeypair: RelayKeypair, relayDaemonPublicKey: string, relaySubscriptionId = subscription.relaySubscriptionId): void {
    this.retireRelayId(subscription.relaySubscriptionId)
    this.recentlyUnsubscribedRelayIds.delete(relaySubscriptionId)
    subscription.relaySubscriptionId = relaySubscriptionId
    subscription.relayKeypair = relayKeypair
    subscription.relayDaemonPublicKey = relayDaemonPublicKey
    this.retiredRelayIds.delete(subscription.relaySubscriptionId)
    this.subscriptionsByRelayId.set(subscription.relaySubscriptionId, subscription)
    this.pendingRelayBindings.get(subscription.relaySubscriptionId)?.finish(subscription)
  }

  clearRelayBinding(subscription: KernelSubscriptionState): void {
    if (this.subscriptionsByRelayId.get(subscription.relaySubscriptionId) === subscription) {
      this.retireRelayId(subscription.relaySubscriptionId)
    }
    subscription.relayKeypair = null
    subscription.relayDaemonPublicKey = null
  }

  isLive(subscription: KernelSubscriptionState, eventSocketOpen: boolean): boolean {
    return Boolean(
      subscription.relayKeypair
        && subscription.relayDaemonPublicKey
        && eventSocketOpen
        && this.subscriptionsByRelayId.get(subscription.relaySubscriptionId) === subscription,
    )
  }

  readStored(key: string): StoredKernelSubscriptionState | null {
    return this.store.read(key)
  }

  persist(subscription: KernelSubscriptionState): void {
    this.store.persist(subscription)
  }

  clear(key: string): void {
    const subscription = this.subscriptions.get(key)
    if (subscription) {
      this.lifecycle.onRemoved?.(subscription)
      this.retireRelayId(subscription.relaySubscriptionId)
      this.subscriptions.delete(key)
    }
    this.store.clear(key)
  }

  clearSessionSubscriptionsExcept(keptKey: string | null, sessionId?: string): void {
    for (const subscription of this.values()) {
      if (subscription.scope !== "session" || subscription.key === keptKey) {
        continue
      }
      if (sessionId && subscription.sessionId !== sessionId) {
        continue
      }
      this.lifecycle.onRemoved?.(subscription)
      this.subscriptions.delete(subscription.key)
      this.retireRelayId(subscription.relaySubscriptionId)
      this.store.clear(subscription.key)
    }
  }

  clearRelayBindings(): void {
    for (const subscription of this.subscriptions.values()) {
      subscription.relayKeypair = null
      subscription.relayDaemonPublicKey = null
    }
    for (const id of this.subscriptionsByRelayId.keys()) this.retireRelayId(id)
    this.subscriptionsByRelayId.clear()
  }

  clearRelayBindingsFor(subscriptions: readonly KernelSubscriptionState[]): void {
    for (const subscription of subscriptions) {
      if (this.subscriptionsByRelayId.get(subscription.relaySubscriptionId) === subscription) {
        this.retireRelayId(subscription.relaySubscriptionId)
      }
      subscription.relayKeypair = null
      subscription.relayDaemonPublicKey = null
    }
  }

  clearAll(): void {
    for (const entry of [...this.pendingRelayBindings.values()]) entry.finish(null)
    for (const subscription of this.subscriptions.values()) {
      this.lifecycle.onRemoved?.(subscription)
      this.store.clear(subscription.key)
    }
    this.subscriptions.clear()
    for (const id of this.subscriptionsByRelayId.keys()) this.retireRelayId(id)
    this.subscriptionsByRelayId.clear()
  }
}
