// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { KernelEventContext } from "./browser-kernel-subscriptions.js"
import type { KernelSocketLane } from "./browser-kernel-request-correlation.js"
import type { SliceRecord } from "./slice-requests.js"
import type { ProviderAccountSummary, ProviderCatalog, RuntimeProject, RuntimeSessionSummary, InventorySnapshot } from "./runtime-types.js"

export type KernelEvent =
  | { readonly event: "kernel_browser_frame"; readonly subscription_id: string; readonly frame: Record<string, unknown> }
  | {readonly event:"skills_changed";readonly session_id:string;readonly change:import("@chariox/kernel-client/kernel-types-skills-v2").SkillCatalogEvent}
  | { readonly event: "terminal_output"; readonly records: readonly Record<string, unknown>[] }
  | { readonly event: "runtime_notices"; readonly notices: readonly Record<string, unknown>[] }
  | { readonly event: "assistant_message_completed"; readonly [key: string]: unknown }
  | { readonly event: "session_snapshot"; readonly session: Record<string, unknown>; readonly provider_run: Record<string, unknown> | null; readonly agent_activity: Record<string, unknown>; readonly agent_activity_revision?: number | null }
  | { readonly event: "agent_work_updated"; readonly session_id: string; readonly work: Record<string, unknown> }
  | { readonly event: "session_snapshot"; readonly room_workflows?: import("./room-workflows.js").RoomWorkflowInventory; readonly session: Record<string, unknown>; readonly provider_run: Record<string, unknown> | null; readonly agent_activity: Record<string, unknown>; readonly agent_activity_revision?: number | null }
  | { readonly event: "room_workflows_changed"; readonly inventory: import("./room-workflows.js").RoomWorkflowInventory }
  | { readonly event: "agent_activity_changed"; readonly session_id: string; readonly agent_activity: Record<string, unknown>; readonly agent_activity_revision?: number | null }
  | { readonly event: "provider_run_changed"; readonly session_id: string; readonly provider_run: Record<string, unknown> | null }
  | { readonly event: "session_metadata_changed"; readonly session_id: string; readonly metadata: Record<string, unknown> }
  | { readonly event: "runtime_interactions_changed"; readonly session_id: string; readonly active_interactions: readonly Record<string, unknown>[] }
  /** Kernel protocol 403: the passkey prompts pending for this user, on every subscription. */
  | { readonly event: "passkey_prompts_changed"; readonly kernel_now_ms?: number; readonly closed?: readonly Record<string, unknown>[]; readonly prompts: readonly Record<string, unknown>[] }
  | { readonly event: "workflow_design_op"; readonly design_op: Record<string, unknown> }
  | { readonly event: "workflow_run_updated"; readonly session_id: string; readonly workflow_run: Record<string, unknown> }
  | { readonly event: "room_list_changed"; readonly inventory_version: string }
  | {
    readonly event: "relay_status_changed"
    readonly status: {
      readonly configured: boolean
      readonly connected: boolean
      readonly relay_url?: string | null
      readonly relay_token_configured: boolean
      readonly daemon_id: string
      readonly machine_id: string
      readonly machine_alias?: string | null
    }
  }
  | {
    readonly event: "remote_machines_changed"
    readonly machines: readonly {
      readonly machine_id: string
      readonly machine_alias?: string | null
      readonly display_name: string
      readonly trust_status: "approved" | "pending"
      readonly presence: "online" | "reconnecting"
      readonly pending: boolean
      readonly kernel_count: number
      readonly available_providers?: readonly string[]
      readonly provider_accounts?: readonly ProviderAccountSummary[]
    }[]
    readonly offline_machines: readonly {
      readonly machine_id: string
      readonly display_name: string
      readonly last_seen_ms: number
    }[]
  }
  | {
    readonly event: "room_list_rows_changed"
    readonly inventory_version: string
    readonly schema_version: number
    readonly generated_at_ms: number
    readonly launch_target?: InventorySnapshot["launch_target"]
    readonly projects?: readonly RuntimeProject[]
    readonly sessions: readonly RuntimeSessionSummary[]
    readonly removed_session_ids: readonly string[]
    readonly removed_project_ids?: readonly string[]
  }
  | { readonly event: "provider_catalog_changed"; readonly generated_at_ms: number; readonly catalog: ProviderCatalog }
  | { readonly event: "slices_changed"; readonly generated_at_ms: number; readonly slices: readonly SliceRecord[] }
  | { readonly event: "session_unavailable"; readonly session_id: string; readonly message: string }
  | { readonly event: "heartbeat"; readonly session_id: string }
  | { readonly event: "subscription_ended"; readonly session_id: string }
  | {
    readonly event: "transport_resumed"
    readonly session_id: string
    readonly resumed_from_event_id: number | null
    /** Browser-only fallback after a successful rebind; never sent on the wire. A carrier switch resumes from the cursor and lost nothing. */
    readonly source?: "kernel" | "client_reconnect" | "carrier_switch" | "device_unlocked"
  }
  /** Browser-local boundary for a completed relay rebind; never sent on the wire. */
  | { readonly event: "transport_reconnect_completed"; readonly session_id: string }
  /** Browser-local: the kernel refused for good to resume this kernel-wide subscription; its reader opens a new one. Never sent on the wire. */
  | { readonly event: "transport_subscription_dropped"; readonly session_id: string; readonly message: string }
  | { readonly event: "replay_gap"; readonly session_id: string; readonly message: string; readonly [key: string]: unknown }
  /** Browser-local: the control socket carrying display delivery closed (no session event lane is
   * involved, so session consumers must not treat it as a transport loss); never sent on the wire. */
  | { readonly event: "display_transport_lost"; readonly message: string }
  | {
    readonly event: "transport_closed"
    readonly session_id?: string
    readonly message: string
    readonly lane?: KernelSocketLane
    readonly recoverable?: boolean
    /** True when the kernel permanently rejected resuming this subscription on a live transport (e.g. reaped attachment), not a socket close or denied grant. */
    readonly subscriptionDropped?: boolean
    readonly pendingRequestCount?: number
    readonly closeCode?: number
    readonly closeReason?: string
    readonly wasClean?: boolean
    readonly readyState?: number
  }
  | { readonly event: string; readonly [key: string]: unknown }

/**
 * Delivery is synchronous and deterministic for a given stream/event identity:
 * a throw leaves the source cursor unadvanced, retries only the consumers that
 * have not completed, and blocks later events on that stream until recovery.
 * Consumers must therefore make any effect before a throw idempotent by this
 * identity; the dispatcher never swallows a failure or advances past it.
 */
export type KernelEventHandler = (event: KernelEvent, context?: KernelEventContext) => void
export type KernelEventOwner = object

// The cap applies to each live subscription owner. The outer map is only
// populated by registered owners and is deleted wholesale on owner disposal.
const maxPendingReplayEvents = 64

type RelayEventDeliveryIdentity = {
  readonly key: string
  readonly streamKey: string
}

type PendingKernelEventDelivery = {
  readonly streamKey: string
  readonly handlers: Set<KernelEventHandler>
  readonly completedHandlers: Set<KernelEventHandler>
  retired: boolean
}

function hasPendingRecipients(pending: PendingKernelEventDelivery): boolean {
  return pending.completedHandlers.size < pending.handlers.size
}

function encodeIdentitySegment(value: string | null | undefined): string {
  return value === null ? "n" : value === undefined ? "u" : `s${value.length}:${value}`
}

function relayEventDeliveryIdentity(context: KernelEventContext | undefined): RelayEventDeliveryIdentity | null {
  if (context?.eventId === undefined) {
    return null
  }
  const streamKey = `${encodeIdentitySegment(context.scope)}|${encodeIdentitySegment(context.sessionId)}|${encodeIdentitySegment(context.attachmentId)}`
  return {
    streamKey,
    key: `${streamKey}|${context.eventId}`,
  }
}

export class BrowserKernelEventDispatcher {
  private readonly handlers = new Set<KernelEventHandler>()
  private readonly registeredOwners = new Set<KernelEventOwner>()
  private readonly pendingDeliveries = new Map<KernelEventOwner, Map<string, PendingKernelEventDelivery>>()
  private readonly activeDeliveries: Array<{ readonly owner: KernelEventOwner; readonly streamKey: string }> = []

  get hasHandlers(): boolean {
    return this.handlers.size > 0
  }

  /** The owner is the live subscription object that owns the relay stream. */
  registerOwner(owner: KernelEventOwner): void {
    this.registeredOwners.add(owner)
  }

  /** Disposing an owner retires every pending delivery for that subscription. */
  unregisterOwner(owner: KernelEventOwner): void {
    this.registeredOwners.delete(owner)
    // A removed subscription can no longer receive the source replay. Retire
    // its complete checkpoint, including failed deliveries, with the owner.
    this.pendingDeliveries.delete(owner)
  }

  add(handler: KernelEventHandler): () => void {
    this.handlers.add(handler)
    return () => {
      this.handlers.delete(handler)
      this.removeHandlerFromPending(handler)
    }
  }

  emit(event: KernelEvent, context?: KernelEventContext, owner?: KernelEventOwner): void {
    const identity = relayEventDeliveryIdentity(context)
    if (!identity) {
      for (const handler of this.handlers) {
        handler(event, context)
      }
      return
    }

    if (!owner || !this.registeredOwners.has(owner)) {
      throw new Error("kernel event owner not registered")
    }
    let ownerPendingDeliveries = this.pendingDeliveries.get(owner)
    const existingPending = ownerPendingDeliveries?.get(identity.key)
    if (existingPending?.retired) {
      this.deletePendingDelivery(owner, identity.key, existingPending)
      return
    }
    if (!existingPending) {
      if (this.handlers.size === 0) {
        return
      }
      for (let i = 0; i < this.activeDeliveries.length; i += 1) {
        const active = this.activeDeliveries[i]!
        if (active.owner === owner && active.streamKey === identity.streamKey) {
          throw new Error("kernel event replay pending")
        }
      }
      if (ownerPendingDeliveries) {
        for (const [pendingKey, candidate] of ownerPendingDeliveries) {
          if (candidate.streamKey !== identity.streamKey) {
            continue
          }
          if (candidate.retired) {
            this.deletePendingDelivery(owner, pendingKey, candidate)
            continue
          }
          // Do not let a later relay event advance the authoritative cursor
          // past an earlier event whose consumer delivery still needs retry.
          throw new Error("kernel event replay pending")
        }
        if (ownerPendingDeliveries.size >= maxPendingReplayEvents) {
          throw new Error("kernel event replay buffer full")
        }
      }

      // Fast path: avoid allocating per-event Map/Set checkpoints unless a handler throws.
      const snapshot = this.handlers.size === 1 ? null : Array.from(this.handlers)
      const singleHandler = snapshot === null ? this.handlers.values().next().value : undefined
      let failed = false
      let firstFailure: unknown
      let completed: KernelEventHandler[] | null = null
      this.activeDeliveries.push({ owner, streamKey: identity.streamKey })
      try {
        if (singleHandler) {
          try {
            singleHandler(event, context)
          } catch (error) {
            firstFailure = error
            failed = true
          }
        } else {
          for (let i = 0; i < snapshot!.length; i += 1) {
            const handler = snapshot![i]!
            if (!this.handlers.has(handler)) {
              continue
            }
            try {
              handler(event, context)
              if (completed === null) completed = [handler]
              else completed.push(handler)
            } catch (error) {
              if (!failed) {
                firstFailure = error
              }
              failed = true
            }
          }
        }
      } finally {
        this.activeDeliveries.pop()
      }
      if (!failed) {
        return
      }
      // Record the failed delivery checkpoint only when retry is needed (and owner is still registered).
      if (this.registeredOwners.has(owner)) {
        const pendingHandlers = new Set<KernelEventHandler>()
        if (singleHandler) {
          if (this.handlers.has(singleHandler)) pendingHandlers.add(singleHandler)
        } else {
          for (let i = 0; i < snapshot!.length; i += 1) {
            const handler = snapshot![i]!
            if (this.handlers.has(handler)) pendingHandlers.add(handler)
          }
        }
        const completedHandlers = new Set<KernelEventHandler>()
        if (completed) {
          for (let i = 0; i < completed.length; i += 1) {
            const handler = completed[i]!
            if (pendingHandlers.has(handler)) completedHandlers.add(handler)
          }
        }
        const pending: PendingKernelEventDelivery = {
          streamKey: identity.streamKey,
          handlers: pendingHandlers,
          completedHandlers,
          retired: completedHandlers.size === pendingHandlers.size,
        }
        ownerPendingDeliveries = this.pendingDeliveries.get(owner)
        if (!ownerPendingDeliveries) {
          ownerPendingDeliveries = new Map()
          this.pendingDeliveries.set(owner, ownerPendingDeliveries)
        }
        ownerPendingDeliveries.set(identity.key, pending)
      }
      throw firstFailure
    }

    let failed = false
    let firstFailure: unknown
    for (const handler of this.handlers) {
      if (!existingPending.handlers.has(handler) || existingPending.completedHandlers.has(handler)) {
        continue
      }
      try {
        handler(event, context)
        if (existingPending.handlers.has(handler)) {
          existingPending.completedHandlers.add(handler)
        }
      } catch (error) {
        if (!failed) {
          firstFailure = error
        }
        failed = true
      }
    }
    for (const handler of existingPending.handlers) {
      if (!this.handlers.has(handler)) {
        existingPending.handlers.delete(handler)
        existingPending.completedHandlers.delete(handler)
      }
    }
    if (failed) {
      if (!hasPendingRecipients(existingPending)) {
        existingPending.retired = true
      }
      throw firstFailure
    }
    if (!hasPendingRecipients(existingPending)) {
      this.deletePendingDelivery(owner, identity.key, existingPending)
    }
  }

  private removeHandlerFromPending(handler: KernelEventHandler): void {
    for (const ownerPendingDeliveries of this.pendingDeliveries.values()) {
      for (const pending of ownerPendingDeliveries.values()) {
        if (!pending.handlers.has(handler)) {
          continue
        }
        pending.handlers.delete(handler)
        pending.completedHandlers.delete(handler)
        if (!hasPendingRecipients(pending)) {
          pending.retired = true
        }
      }
    }
  }

  private deletePendingDelivery(
    owner: KernelEventOwner,
    key: string,
    pending: PendingKernelEventDelivery,
  ): void {
    const ownerPendingDeliveries = this.pendingDeliveries.get(owner)
    if (ownerPendingDeliveries?.get(key) !== pending) {
      return
    }
    ownerPendingDeliveries.delete(key)
    if (ownerPendingDeliveries.size === 0) {
      this.pendingDeliveries.delete(owner)
    }
  }
}

export function kernelEventSessionId(event: KernelEvent): string | null {
  if ("session_id" in event && typeof event.session_id === "string" && event.session_id.trim()) {
    return event.session_id
  }
  if (event.event === "room_workflows_changed" && "inventory" in event) return readStringField(event.inventory, "session_id")
  if (event.event === "session_snapshot" && "session" in event) {
    return readStringField(event.session, "id")
  }
  return null
}

function readStringField(value: unknown, field: string): string | null {
  if (!value || typeof value !== "object") {
    return null
  }
  const fieldValue = (value as Record<string, unknown>)[field]
  return typeof fieldValue === "string" && fieldValue.trim() ? fieldValue : null
}
