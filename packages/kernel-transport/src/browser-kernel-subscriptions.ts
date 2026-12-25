// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { RelayKeypair } from "./relay-crypto.js"
import type { KernelSocketLane } from "./browser-kernel-request-correlation.js"

/** `kernel_resources` (protocol 1006) carries the kernel resource feed, one per kernel link; `ui_surface` (protocol 1025) carries the kernel's calls to this tab's UI surface. */
export type KernelSubscriptionScope = "session" | "room_list" | "kernel_resources" | "ui_surface"

export type KernelSubscriptionState = {
  readonly key: string
  readonly sessionId: string
  readonly attachmentId: string
  readonly scope: KernelSubscriptionScope
  readonly terminalOutput?: boolean
  readonly processSamples?: boolean
  relaySubscriptionId: string
  relayKeypair: RelayKeypair | null
  relayDaemonPublicKey?: string | null
  lastReceivedEventId: number | null
  /** Cursor already announced by the client's local `transport_resumed` so the kernel's matching wire echo does not double-refresh. */
  expectedKernelResumeFromEventId?: number | null
}

export type StoredKernelSubscriptionState = {
  readonly sessionId: string
  readonly attachmentId: string
  readonly scope?: KernelSubscriptionScope
  readonly lastReceivedEventId: number | null
}

export type KernelEventContext = {
  readonly scope: KernelSubscriptionScope
  readonly sessionId: string
  readonly attachmentId: string
  readonly eventId?: number
}

export type BrowserKernelSubscriptionStorage = {
  getItem(key: string): string | null
  setItem(key: string, value: string): void
  removeItem(key: string): void
}

export class BrowserKernelSubscriptionStore {
  private readonly lastPersisted = new Map<string, {
    readonly sessionId: string
    readonly attachmentId: string
    readonly lastReceivedEventId: number | null
  }>()

  constructor(
    private readonly prefix: string,
    private readonly storage: BrowserKernelSubscriptionStorage | null = defaultSessionStorage(),
  ) {}

  persist(subscription: KernelSubscriptionState): void {
    if (subscription.scope !== "session" || !this.storage) {
      return
    }
    const previous = this.lastPersisted.get(subscription.key)
    if (
      previous
      && previous.sessionId === subscription.sessionId
      && previous.attachmentId === subscription.attachmentId
      && previous.lastReceivedEventId === subscription.lastReceivedEventId
    ) {
      return
    }
    try {
      this.storage.setItem(this.storageKey(subscription.key), JSON.stringify({
        sessionId: subscription.sessionId,
        attachmentId: subscription.attachmentId,
        scope: subscription.scope,
        lastReceivedEventId: subscription.lastReceivedEventId,
      } satisfies StoredKernelSubscriptionState))
      this.lastPersisted.set(subscription.key, {
        sessionId: subscription.sessionId,
        attachmentId: subscription.attachmentId,
        lastReceivedEventId: subscription.lastReceivedEventId,
      })
    } catch {
      // Session storage is best-effort transport recovery state.
    }
  }

  read(key: string): StoredKernelSubscriptionState | null {
    if (!this.storage) {
      return null
    }
    try {
      const raw = this.storage.getItem(this.storageKey(key))
      if (!raw) {
        return null
      }
      const parsed = JSON.parse(raw) as Partial<StoredKernelSubscriptionState>
      if (typeof parsed.sessionId !== "string" || typeof parsed.attachmentId !== "string") {
        return null
      }
      return {
        sessionId: parsed.sessionId,
        attachmentId: parsed.attachmentId,
        scope: parsed.scope === "room_list" ? "room_list" : "session",
        lastReceivedEventId: storedEventCursor(parsed.lastReceivedEventId),
      }
    } catch {
      return null
    }
  }

  clear(key: string): void {
    this.lastPersisted.delete(key)
    if (!this.storage) {
      return
    }
    try {
      this.storage.removeItem(this.storageKey(key))
    } catch {
      // Session storage may be unavailable in hardened browser contexts.
    }
  }

  storageKey(key: string): string {
    return `${this.prefix}.${key}`
  }
}

function storedEventCursor(value: unknown): number | null {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : null
}

/** The kernel's sentinel session and attachment id of a kernel-wide subscription. */
export const kernelResourcesSubscriptionId = "__kernel_resources__"
export const uiSurfaceSubscriptionId = "__ui_surface__"

export function sessionSubscriptionKey(sessionId: string, attachmentId: string): string {
  return `session:${sessionId}:${attachmentId}`
}

export function subscriptionEventContext(subscription: KernelSubscriptionState): KernelEventContext {
  return {
    scope: subscription.scope,
    sessionId: subscription.sessionId,
    attachmentId: subscription.attachmentId,
  }
}

export function subscriptionSocketLane(
  subscription: Pick<KernelSubscriptionState, "scope">,
): Extract<KernelSocketLane, "event" | "inventory_event"> {
  return subscription.scope === "session" ? "event" : "inventory_event"
}

function defaultSessionStorage(): BrowserKernelSubscriptionStorage | null {
  try {
    return window.sessionStorage
  } catch {
    return null
  }
}


/** The relay forwards content interests; event ownership stays session-scoped locally. */
export function subscriptionContentScope(subscription: KernelSubscriptionState): string | undefined {
  if (subscription.scope !== "session") return subscription.scope
  if (subscription.terminalOutput === false) return "session_metadata"
  return subscription.processSamples === false ? "session_terminal" : undefined
}
