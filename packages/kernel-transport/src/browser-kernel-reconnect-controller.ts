// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { BrowserKernelRequestError, isAttachmentNotFoundError, isKernelTargetAwayMessage } from "./browser-kernel-errors.js"
import { kernelReloadWindowMs } from "./browser-kernel-target-presence.js"
import type { KernelSocketLane } from "./browser-kernel-request-correlation.js"
import type { KernelEvent } from "./browser-kernel-events.js"
import type { SocketCloseDiagnostic } from "./browser-kernel-transport.js"
import {
  subscriptionEventContext,
  subscriptionSocketLane,
  type KernelEventContext,
  type KernelSubscriptionState,
} from "./browser-kernel-subscriptions.js"
import type { BrowserKernelSubscriptionDirectory } from "./browser-kernel-subscription-directory.js"

type BrowserKernelTransportLog = (
  level: "debug" | "info" | "warn",
  event: string,
  fields: Record<string, unknown>,
) => void

type BrowserReconnectTimer = {
  setTimeout(callback: () => void, delayMs: number): number
  clearTimeout(timerId: number): void
}

const reconnectJitterSpreadMs = 250
// A person's link that returns after a few seconds is found within about a second (V1-INT-15, BROWSER-OUTAGE-RECOVERY).
const reconnectMaxDelayMs = 1_000
// A kernel that is away (restarting) is not found sooner by asking more often; each ask costs the Cloud a bootstrap read.
const kernelAwayReconnectMaxDelayMs = 3_000
// A kernel watched only for inventory/background interest (no Room is open on it) that stays away is
// probed cold: the away backoff grows to a minute instead of flat three seconds, so an enrolled but
// offline kernel stops reconnecting every few seconds. Foreground (session) interest keeps the 3 s cap.
const kernelOnlyAwayReconnectMaxDelayMs = 60_000
// A locked device screen rejects non-lock subscriptions with code=device_locked (retryable=false)
// until unlocked; keep subscriptions registered with a calm backoff ceiling and wake immediately on unlock.
const deviceLockedReconnectMaxDelayMs = 30_000
// A relay that refuses the token, or drops each link as it comes up, is not helped by asking every second.
const refusedReconnectBaseDelayMs = 1_000
const refusedReconnectMaxDelayMs = 60_000
// A link that stayed up this long was healthy; a shorter one keeps the backoff growing.
const stableLinkMs = 60_000
const retryHintCapMs = 3_600_000
// A kernel that left for a hot reload (the relay says so) is back within about a second: ask every quarter second, for a bounded time.
const kernelReloadReconnectDelayMs = 250
const kernelReloadJitterSpreadMs = 50
const defaultReconnectTimer: BrowserReconnectTimer = {
  setTimeout: (callback, delayMs) => window.setTimeout(callback, delayMs),
  clearTimeout: (timerId) => window.clearTimeout(timerId),
}

export class BrowserKernelReconnectController {
  private reconnectTimer: number | null = null
  private reconnectDelayMs = 250
  private nextReconnectAttempt = 1
  private resumePromise: Promise<void> | null = null
  private resumeGeneration = 0
  private recoveryGeneration: number | null = null
  // Row 264: the resume generation of a carrier switch (relay <-> direct), which closes the event sockets on purpose.
  private carrierSwitchGeneration: number | null = null
  private resumedAtMs: number | null = null
  private quickDrops = 0
  // Row 1617: the kernel ended a subscription and that counted as a quick drop; a resume refused by the device lock takes it back.
  private quickDropMayBeLock = false
  // True while recovery is waiting for the device screen to unlock rather than recovering a dropped socket or restarted kernel.
  private deviceLockedPause = false
  private refusals = 0
  private retryNotBeforeMs = 0
  private kernelReloadUntilMs: number | null = null

  constructor(private readonly dependencies: {
    readonly subscriptionDirectory: BrowserKernelSubscriptionDirectory
    readonly hasEventHandlers: () => boolean
    readonly sendRelaySubscribe: (
      subscription: KernelSubscriptionState,
      resumeFromEventId: number | null,
    ) => Promise<void>
    readonly emitKernelEvent: (event: KernelEvent, context?: KernelEventContext) => void
    readonly logTransport: BrowserKernelTransportLog
    readonly timer?: BrowserReconnectTimer
    readonly random?: () => number
    readonly nowMs?: () => number
  }) {}

  canRecover(): boolean {
    return this.dependencies.subscriptionDirectory.size > 0 && this.dependencies.hasEventHandlers()
  }

  canRecoverLane(lane: KernelSocketLane): boolean {
    if (!this.dependencies.hasEventHandlers()) return false
    const values = this.dependencies.subscriptionDirectory.values()
    for (let i = 0; i < values.length; i++) {
      if (subscriptionSocketLane(values[i]!) === lane) return true
    }
    return false
  }

  handleEventSocketClosed(input: {
    readonly lane: KernelSocketLane
    readonly message: string
    readonly recoverable: boolean
    readonly pendingRequestCount: number
    readonly diagnostic: SocketCloseDiagnostic
  }, options: { readonly schedule?: boolean; readonly carrierSwitch?: boolean; readonly subscriptionEnded?: boolean } = {}): void {
    const all = this.dependencies.subscriptionDirectory.values()
    const subscriptions: KernelSubscriptionState[] = []
    for (let i = 0; i < all.length; i++) {
      const subscription = all[i]!
      if (subscriptionSocketLane(subscription) === input.lane) subscriptions.push(subscription)
    }
    if (subscriptions.length === 0) {
      return
    }
    this.noteLinkEnded(options.subscriptionEnded === true)
    if (options.subscriptionEnded !== true) this.deviceLockedPause = false
    this.resumeGeneration += 1
    this.recoveryGeneration = this.resumeGeneration
    this.carrierSwitchGeneration = options.carrierSwitch === true ? this.resumeGeneration : null
    this.resumePromise = null
    this.dependencies.subscriptionDirectory.clearRelayBindingsFor(subscriptions)
    if (input.diagnostic.kernelReload) {
      this.kernelReloadUntilMs = this.nowMs() + kernelReloadWindowMs
      this.reconnectDelayMs = kernelReloadReconnectDelayMs
    }
    if (!this.dependencies.hasEventHandlers()) {
      return
    }
    // A carrier switch closed the sockets on purpose and resumes from the cursors: nothing is lost, so no reader is told so.
    if (options.carrierSwitch !== true) for (const subscription of subscriptions) {
      this.dependencies.emitKernelEvent({
        event: "transport_closed",
        session_id: subscription.sessionId,
        message: input.message,
        lane: input.lane,
        recoverable: input.recoverable,
        pendingRequestCount: input.pendingRequestCount,
        closeCode: input.diagnostic.code,
        closeReason: input.diagnostic.reason,
        wasClean: input.diagnostic.wasClean,
        readyState: input.diagnostic.readyState,
      }, subscriptionEventContext(subscription))
    }
    if (options.schedule !== false) {
      this.schedule()
    }
  }

  /**
   * The kernel ended one subscription while its lane socket stayed open (for example, private subscriptions
   * stopped when the device screen locks while `kernel_resources` stays live on the same lane). Clear only
   * that subscription's binding so live siblings remain untouched and resume only unbound subscriptions.
   */
  handleSubscriptionEnded(input: {
    readonly lane: KernelSocketLane
    readonly subscription: KernelSubscriptionState
    readonly message: string
    readonly recoverable: boolean
    readonly diagnostic: SocketCloseDiagnostic
  }): void {
    if (!this.isCurrentSubscription(input.subscription)) {
      return
    }
    this.noteLinkEnded(true)
    this.resumeGeneration += 1
    this.recoveryGeneration = this.resumeGeneration
    this.carrierSwitchGeneration = null
    this.resumePromise = null
    this.dependencies.subscriptionDirectory.clearRelayBinding(input.subscription)
    if (!this.dependencies.hasEventHandlers()) {
      return
    }
    this.dependencies.emitKernelEvent({
      event: "transport_closed",
      session_id: input.subscription.sessionId,
      message: input.message,
      lane: input.lane,
      recoverable: input.recoverable,
      pendingRequestCount: 0,
      closeCode: input.diagnostic.code,
      closeReason: input.diagnostic.reason,
      wasClean: input.diagnostic.wasClean,
      readyState: input.diagnostic.readyState,
    }, subscriptionEventContext(input.subscription))
    this.schedule()
  }

  /** Records that the device screen is locked so resumed non-session subscriptions carry `source: "device_unlocked"`. */
  noteDeviceLocked(): void {
    this.deviceLockedPause = true
  }

  /** Wakes any lock-paused subscriptions on unlock, or clears the lock flag if none are waiting to resume. */
  noteDeviceUnlocked(): void {
    if (this.reconnectTimer === null && this.recoverableSubscriptions().length === 0) {
      this.deviceLockedPause = false
    }
    this.linkRestored()
  }

  schedule(delayMs = this.reconnectDelayMs, maxDelayMs = reconnectMaxDelayMs, holdOffMs = this.holdOffMs()): void {
    if (!this.canRecover() || this.reconnectTimer !== null) {
      return
    }
    const kernelReloading = this.kernelReloadUntilMs !== null && this.nowMs() < this.kernelReloadUntilMs
    if (kernelReloading) delayMs = Math.min(delayMs, kernelReloadReconnectDelayMs)
    // Clamp the backoff component to the cap that applies this cycle, so when foreground interest lowers
    // the cap after a cold kernel-only backoff the actual wait drops too, not just the next one. The
    // refusal/flap holdoff floor (holdOffMs, applied below via Math.max) and the hot-reload clamp above
    // are left untouched.
    delayMs = Math.min(delayMs, maxDelayMs)
    const jitterMs = this.reconnectJitterMs(kernelReloading ? kernelReloadJitterSpreadMs : reconnectJitterSpreadMs)
    const scheduledDelayMs = Math.max(delayMs, holdOffMs) + jitterMs
    this.reconnectTimer = this.timer.setTimeout(() => {
      this.reconnectTimer = null
      void this.resumeKernelSubscriptions()
    }, scheduledDelayMs)
    const recoverable = this.recoverableSubscriptions()
    const loggedSubscriptions = new Array<{
      readonly sessionId: string
      readonly attachmentId: string | null
      readonly scope: KernelSubscriptionState["scope"]
      readonly resumeFromEventId: number | null
    }>(recoverable.length)
    for (let i = 0; i < recoverable.length; i++) {
      const subscription = recoverable[i]!
      loggedSubscriptions[i] = {
        sessionId: subscription.sessionId,
        attachmentId: subscription.attachmentId,
        scope: subscription.scope,
        resumeFromEventId: subscription.lastReceivedEventId,
      }
    }
    this.dependencies.logTransport("info", "relay_event_reconnect_scheduled", {
      attempt: this.nextReconnectAttempt,
      delayMs: scheduledDelayMs,
      baseDelayMs: delayMs,
      jitterMs,
      ...(kernelReloading ? { kernelReload: true } : {}),
      subscriptionCount: recoverable.length,
      subscriptions: loggedSubscriptions,
    })
    this.reconnectDelayMs = kernelReloading
      ? kernelReloadReconnectDelayMs
      : Math.min(Math.max(delayMs * 2, 250), maxDelayMs)
  }

  /**
   * The browser reports its link is back: a backoff wait in progress ends now (jitter only), never a fixed floor after link-up.
   * The flapping and refusal holdoffs record how the relay behaved, not whether this browser had a network, so they do not apply;
   * the issuer's own "retry in N seconds" deadline still does.
   */
  linkRestored(): void {
    if (this.reconnectTimer === null) return
    this.timer.clearTimeout(this.reconnectTimer)
    this.reconnectTimer = null
    this.reconnectDelayMs = 250
    this.schedule(0, undefined, Math.max(0, this.retryNotBeforeMs - this.nowMs()))
  }

  async resumeKernelSubscriptions(): Promise<void> {
    if (this.resumePromise) {
      return this.resumePromise
    }
    const generation = this.resumeGeneration
    const resume = this.resumeKernelSubscriptionsOnce(generation).finally(() => {
      if (this.resumePromise === resume) {
        this.resumePromise = null
      }
    })
    this.resumePromise = resume
    return resume
  }

  private async resumeKernelSubscriptionsOnce(generation: number): Promise<void> {
    const subscriptions = this.recoverableSubscriptions()
    if (
      subscriptions.length === 0
        || !this.dependencies.hasEventHandlers()
        || !this.isCurrentResumeGeneration(generation)
    ) {
      return
    }
    // Resuming now supersedes any pending scheduled reconnect; after a cold kernel-only backoff this
    // keeps a newly-joined Room from waiting out the old long timer. On failure the catch re-arms with
    // the current (lower) cap; on success clearAfterResume clears it.
    if (this.reconnectTimer !== null) {
      this.timer.clearTimeout(this.reconnectTimer)
      this.reconnectTimer = null
    }
    const recoveringClosedEventSocket = this.recoveryGeneration === generation
    const carrierSwitch = recoveringClosedEventSocket && this.carrierSwitchGeneration === generation
    const deviceLockedRecovery = this.deviceLockedPause
    const attempt = this.nextReconnectAttempt++
    const resumedSubscriptions: KernelSubscriptionState[] = []
    const completedReconnectSubscriptions = new Set<string>()
    // Each lane has its own socket and handshake. Inventory recovery must not
    // hold session output behind another direct-carrier negotiation.
    const lanes = new Map<KernelSocketLane, KernelSubscriptionState[]>()
    for (const subscription of subscriptions) {
      const lane = subscriptionSocketLane(subscription)
      const group = lanes.get(lane) ?? []
      group.push(subscription)
      lanes.set(lane, group)
    }
    try {
      const outcomes = await Promise.allSettled([...lanes.values()].map(async (group) => {
        let deferredDeviceLockError: unknown = null
        for (const subscription of group) {
          if (!this.isCurrentResumeGeneration(generation)) {
            return
          }
          if (!this.isCurrentSubscription(subscription)) {
            continue
          }
          // The pinned relay does not replay Room list inventory events.
          // Reconnect with a fresh baseline so inventory changes made while
          // the socket was down cannot be lost behind a resumed cursor.
          const resumeFromEventId = subscription.scope !== "session"
            ? null
            : subscription.lastReceivedEventId
          try {
            if (subscription.scope !== "session") {
              subscription.lastReceivedEventId = null
            }
            await this.dependencies.sendRelaySubscribe(subscription, resumeFromEventId)
          } catch (error) {
            // A newer resume owns the subscriptions now: a late failure of this one must not clear what it re-subscribed.
            if (!this.isCurrentResumeGeneration(generation)) return
            // A view can retire this subscription while its subscribe is in flight; its failure must not delay the views still open.
            if (!this.isCurrentSubscription(subscription)) continue
            if (isDeviceLockedSubscriptionError(error)) {
              // Keep non-lock subscriptions registered while the device screen is locked, and continue so
              // allowed subscriptions on the same lane (kernel_resources for device_area(lock)) still resume.
              deferredDeviceLockError ??= error
              continue
            }
            if (isPermanentSubscriptionResumeError(error)) {
              this.dependencies.subscriptionDirectory.clear(subscription.key)
              const message = error instanceof Error ? error.message : String(error)
              // A restarted kernel has none of the old attachments: dropping their subscriptions is how the Room attaches again.
              this.dependencies.logTransport(isAttachmentNotFoundError(error) ? "info" : "warn", "relay_event_reconnect_subscription_dropped", {
                attempt,
                sessionId: subscription.sessionId,
                attachmentId: subscription.attachmentId,
                scope: subscription.scope,
                subscriptionId: subscription.relaySubscriptionId,
                message,
              })
              if (subscription.scope === "session") {
                this.dependencies.emitKernelEvent({
                  event: "transport_closed",
                  session_id: subscription.sessionId,
                  message,
                  lane: subscriptionSocketLane(subscription),
                  recoverable: false,
                  subscriptionDropped: true,
                }, subscriptionEventContext(subscription))
              } else {
                this.dependencies.emitKernelEvent({
                  event: "transport_subscription_dropped",
                  session_id: subscription.sessionId,
                  message,
                }, subscriptionEventContext(subscription))
              }
              continue
            }
            throw error
          }
          if (!this.isCurrentResumeGeneration(generation)) {
            return
          }
          if (this.isCurrentSubscription(subscription)) {
            resumedSubscriptions.push(subscription)
            // A kernel_resources subscription starts over on the kernel: the feed hears this and sends its watch set again.
            if (subscription.scope !== "session") {
              this.dependencies.emitKernelEvent({
                event: "transport_resumed",
                session_id: subscription.sessionId,
                resumed_from_event_id: null,
                ...(deviceLockedRecovery ? { source: "device_unlocked" as const } : {}),
              }, subscriptionEventContext(subscription))
            } else if (recoveringClosedEventSocket) {
              // A subscribe acknowledgement proves that this browser has a new
              // encrypted binding, but it is not itself a kernel state event.
              // Ask the terminal controller to refresh through its public state
              // request. Complete this subscription's local reconnect boundary
              // before awaiting any other subscription, so a later cursorless
              // kernel resume cannot be mistaken for this completed rebind.
              subscription.expectedKernelResumeFromEventId = resumeFromEventId
              this.dependencies.emitKernelEvent({
                event: "transport_resumed",
                session_id: subscription.sessionId,
                resumed_from_event_id: resumeFromEventId,
                source: carrierSwitch ? "carrier_switch" : "client_reconnect",
              }, subscriptionEventContext(subscription))
            }
            // A carrier switch lost nothing: the resume from the cursor is its whole announcement (row 264).
            if (recoveringClosedEventSocket && !carrierSwitch && subscription.scope === "session") {
              this.emitReconnectCompletions(
                [subscription],
                generation,
                completedReconnectSubscriptions,
              )
              if (!this.isCurrentResumeGeneration(generation)) {
                return
              }
            }
          }
        }
        if (deferredDeviceLockError !== null) throw deferredDeviceLockError
      }))
      for (let i = 0; i < outcomes.length; i++) {
        const outcome = outcomes[i]!
        if (outcome.status === "rejected") throw outcome.reason
      }
      if (!this.isCurrentResumeGeneration(generation)) {
        return
      }
      if (this.recoveryGeneration === generation) {
        this.recoveryGeneration = null
        this.carrierSwitchGeneration = null
      }
      const loggedResumed = new Array<{
        readonly sessionId: string
        readonly attachmentId: string | null
        readonly scope: KernelSubscriptionState["scope"]
        readonly resumedFromEventId: number | null
      }>(resumedSubscriptions.length)
      for (let i = 0; i < resumedSubscriptions.length; i++) {
        const subscription = resumedSubscriptions[i]!
        loggedResumed[i] = {
          sessionId: subscription.sessionId,
          attachmentId: subscription.attachmentId,
          scope: subscription.scope,
          resumedFromEventId: subscription.lastReceivedEventId,
        }
      }
      this.dependencies.logTransport("info", "relay_event_reconnect_resumed", {
        attempt,
        subscriptionCount: resumedSubscriptions.length,
        skippedSubscriptionCount: subscriptions.length - resumedSubscriptions.length,
        subscriptions: loggedResumed,
      })
      this.clearAfterResume()
    } catch (error) {
      if (!this.isCurrentResumeGeneration(generation)) {
        return
      }
      if (recoveringClosedEventSocket && !carrierSwitch) {
        // A later subscription can fail after an earlier one has already
        // rebound. Close that earlier subscription's local fallback window
        // before retrying, otherwise a later cursorless kernel resume can be
        // mistaken for the same recovery and suppress its refresh.
        this.emitReconnectCompletions(
          resumedSubscriptions,
          generation,
          completedReconnectSubscriptions,
        )
        if (!this.isCurrentResumeGeneration(generation)) {
          return
        }
      }
      const message = error instanceof Error ? error.message : String(error)
      const deviceLocked = isDeviceLockedSubscriptionError(error)
      this.dependencies.logTransport(deviceLocked ? "debug" : "warn", "relay_event_reconnect_failed", {
        attempt,
        subscriptionCount: subscriptions.length,
        message,
      })
      if (deviceLocked) {
        this.deviceLockedPause = true
        this.forgiveLockedDrop()
      }
      else this.noteRefusal(message)
      this.schedule(undefined, deviceLocked ? deviceLockedReconnectMaxDelayMs : this.awayReconnectMaxDelayMs(message))
    }
  }

  /**
   * The ceiling the away backoff may grow to. A non-away failure keeps the default second-scale cap.
   * A kernel that is away is asked again within three seconds while a Room (scope "session") is open on
   * it; when the only interest is kernel-only inventory/background, the backoff is allowed to grow cold
   * (to a minute), so an enrolled kernel that stays offline is not reconnected every few seconds.
   */
  private awayReconnectMaxDelayMs(message: string): number | undefined {
    if (!isKernelTargetAwayMessage(message)) return undefined
    return this.hasForegroundInterest() ? kernelAwayReconnectMaxDelayMs : kernelOnlyAwayReconnectMaxDelayMs
  }

  /** A Room open on this kernel (a "session" subscription) is foreground interest; inventory is not. */
  private hasForegroundInterest(): boolean {
    const values = this.dependencies.subscriptionDirectory.values()
    for (let i = 0; i < values.length; i++) {
      const subscription = values[i]!
      if (!subscription.relayKeypair && subscription.scope === "session") return true
    }
    return false
  }

  private emitReconnectCompletions(
    subscriptions: readonly KernelSubscriptionState[],
    generation: number,
    completedSubscriptions: Set<string>,
  ): void {
    for (const subscription of subscriptions) {
      if (!this.isCurrentResumeGeneration(generation)) {
        return
      }
      if (
        subscription.scope !== "session"
          || completedSubscriptions.has(subscription.key)
          || !this.isCurrentSubscription(subscription)
      ) {
        continue
      }
      this.dependencies.emitKernelEvent({
        event: "transport_reconnect_completed",
        session_id: subscription.sessionId,
      }, subscriptionEventContext(subscription))
      completedSubscriptions.add(subscription.key)
    }
  }

  clear(): void {
    this.clearAfterResume()
    this.resumedAtMs = null
    this.quickDrops = 0
    this.refusals = 0
  }

  /** The links came back: the wait starts over, the stability record stays so a relay that drops us again at once keeps the backoff growing. */
  private clearAfterResume(): void {
    if (this.reconnectTimer !== null) {
      this.timer.clearTimeout(this.reconnectTimer)
      this.reconnectTimer = null
    }
    this.reconnectDelayMs = 250
    this.nextReconnectAttempt = 1
    this.resumeGeneration += 1
    this.recoveryGeneration = null
    this.carrierSwitchGeneration = null
    this.resumePromise = null
    this.kernelReloadUntilMs = null
    this.refusals = 0
    this.retryNotBeforeMs = 0
    this.resumedAtMs = this.nowMs()
    this.quickDropMayBeLock = false
    this.deviceLockedPause = false
  }

  private noteLinkEnded(subscriptionEnded: boolean): void {
    if (this.resumedAtMs === null) return
    const quick = this.nowMs() - this.resumedAtMs < stableLinkMs
    this.quickDrops = quick ? this.quickDrops + 1 : 0
    this.quickDropMayBeLock = quick && subscriptionEnded
    this.resumedAtMs = null
  }

  /**
   * Locking a device ends its Room subscriptions, and this page then closes the link itself: no sign of a bad relay.
   * Counted, a phone locked a few times within a minute got its lock screen and an incoming call many seconds late.
   */
  private forgiveLockedDrop(): void {
    if (!this.quickDropMayBeLock) return
    this.quickDropMayBeLock = false
    this.quickDrops -= 1
  }

  /** The relay refused the token ("relay token is expired"); remember the issuer's "retry in N seconds" too. */
  private noteRefusal(message: string): void {
    if (!/relay token (?:is |has been )?(?:expired|revoked)|retry in \d+ seconds?/i.test(message)) return
    this.refusals += 1
    const hintSeconds = /retry in (\d{1,5}) seconds?/i.exec(message)?.[1]
    this.retryNotBeforeMs = hintSeconds ? this.nowMs() + Math.min(Number(hintSeconds) * 1_000, retryHintCapMs) : 0
  }

  /** The least wait the history allows: nothing for a healthy link, growing for refusals and for links dropped right after they came up. */
  private holdOffMs(): number {
    const grow = (count: number) => Math.min(refusedReconnectMaxDelayMs, refusedReconnectBaseDelayMs * 2 ** Math.min(count - 1, 6))
    const refused = this.refusals > 0 ? Math.max(grow(this.refusals), this.retryNotBeforeMs - this.nowMs()) : 0
    const flapping = this.quickDrops > 1 ? grow(this.quickDrops - 1) : 0
    return Math.max(refused, flapping)
  }

  private nowMs(): number {
    return this.dependencies.nowMs?.() ?? Date.now()
  }

  private isCurrentResumeGeneration(generation: number): boolean {
    return this.resumeGeneration === generation
  }

  private isCurrentSubscription(subscription: KernelSubscriptionState): boolean {
    return this.dependencies.subscriptionDirectory.get(subscription.key) === subscription
  }

  private recoverableSubscriptions(): KernelSubscriptionState[] {
    const values = this.dependencies.subscriptionDirectory.values()
    const result: KernelSubscriptionState[] = []
    for (let i = 0; i < values.length; i++) {
      const subscription = values[i]!
      if (!subscription.relayKeypair) result.push(subscription)
    }
    return result
  }

  private get timer(): BrowserReconnectTimer {
    return this.dependencies.timer ?? defaultReconnectTimer
  }

  private reconnectJitterMs(spreadMs: number): number {
    return Math.floor(this.random() * spreadMs)
  }


  private random(): number {
    return this.dependencies.random?.() ?? Math.random()
  }
}

function isDeviceLockedSubscriptionError(error: unknown): boolean {
  if (error && typeof error === "object" && "code" in error && (error as { code?: unknown }).code === "device_locked") {
    return true
  }
  const message = error instanceof Error ? error.message : String(error)
  return message.toLowerCase().includes("code=device_locked")
}

function isPermanentSubscriptionResumeError(error: unknown): boolean {
  if (isDeviceLockedSubscriptionError(error)) return false
  if (isAttachmentNotFoundError(error)) return true
  if (error instanceof BrowserKernelRequestError) {
    if (error.code === "attachment_not_in_session" || error.code === "session_not_found" || error.code === "invalid_request") return true
    if (error.retryable === false && error.kernelRefused) return true
  }
  const message = error instanceof Error ? error.message : String(error)
  const normalized = message.toLowerCase()
  return normalized.includes("retryable=false")
    || normalized.includes("code=invalid_request")
    || normalized.includes("code=not_found")
    || normalized.includes("code=attachment_not_found")
    || normalized.includes("code=attachment_not_in_session")
    || normalized.includes("does not belong to session")
    || normalized.includes("attachment rejected")
}
