// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelResourceWatch, KernelResourceRefusal } from "@chariox/kernel-transport/kernel-resource-types"
export type { KernelResourceWatch, KernelResourceRefusal } from "@chariox/kernel-transport/kernel-resource-types"
// The domain layer reaches kernels only through these ports. The browser
// uses the shared transport. Desktop and direct connections use the same contract.

/** The kernel's own stable identity, not the relay target that reaches it. */
export type KernelId = string & { readonly __brand: "KernelId" }

/**
 * Who issued the relay token this client holds for one kernel. Chariox Cloud
 * issues it after hosted sign-in; a kernel issues it to a client it paired
 * with; `"local"` is this device's own local Chariox session (ends when Chariox
 * restarts); or the person pasted the token of a self-hosted relay. All give the
 * same relay access, so nothing above the transport depends on the issuer
 * except the advice shown when access expires.
 */
export type RelayTokenIssuer = "cloud" | "kernel" | "local" | "pasted"

export type KernelLinkStatus =
  | { readonly state: "connecting" }
  /** `protocol` is null when nothing reported it (a self-hosted relay); features then ask the kernel. */
  | { readonly state: "ready"; readonly protocol: number | null; readonly machineName?: string | null }
  /**
   * `since` is the last known good time. `transportReady` marks a late health probe on an unchanged transport.
   * `networkOffline`: this device itself reports no network, so the link is certainly down but the kernel is not known to be gone.
   */
  | { readonly state: "reconnecting"; readonly reason: string; readonly since?: number; readonly transportReady?: true; readonly attemptFailed?: true; readonly networkOffline?: true }
  | { readonly state: "access-expired"; readonly issuer: RelayTokenIssuer }
  /** The kernel answers but is older than this web can open (`protocol` null: it reports none). Final until the kernel is updated. */
  | { readonly state: "needs-update"; readonly protocol: number | null }
  | { readonly state: "unreachable"; readonly reason: string }

/** `expectedFailure` names the refusals a caller treats as a normal outcome (a lost race), so the transport logs them as such and not as failures. */
export interface KernelSendOptions {
  readonly timeoutMs?: number
  readonly expectedFailure?: (message: string, code?: string | null) => boolean
}

export interface KernelLink {
  readonly kernelId: KernelId
  send<TResponse>(request: KernelRequest, options?: KernelSendOptions): Promise<TResponse>
  onEvent(handler: (event: KernelEventRecord, source?: KernelEventSource) => void): () => void
  /**
   * Asks the kernel to announce changes to its Room list (`room_list_changed`
   * through `onEvent`). The transport renews the request after a reconnect.
   */
  watchRoomList(): Promise<void>
  /**
   * Protocol 1006: replaces the set of resources this link watches on the kernel resource feed. The kernel answers
   * every new watch with `kernel_resource_changed` through `onEvent` and pushes each later change; it returns the watches it refused.
   * After a reconnect the transport opens the feed again and reports `transport_resumed` for `kernelResourcesSentinel`: send the set again then.
   */
  watchResources(watches: readonly KernelResourceWatch[]): Promise<readonly KernelResourceRefusal[]>
  /** Subscribe to one attached Room through the ordinary event transport. */
  watchSession(roomId: string, attachmentId: string, options?: { readonly terminalOutput?: boolean; readonly processSamples?: boolean }): Promise<void>
  /** End the subscription of an attachment that is being retired, before it is detached. */
  unwatchSession(roomId: string, attachmentId: string, options?: { readonly terminalOutput?: boolean; readonly processSamples?: boolean }): Promise<void>
  /** Replace native file interests on this link; an empty set releases them. */
  status(): KernelLinkStatus
  onStatus(listener: (status: KernelLinkStatus) => void): () => void
  /**
   * Protocol 1025: opens this tab's UI surface subscription and returns its id, which `RegisterUiSurface` names. The kernel pushes
   * `ui_action_requested` and `ui_action_cancelled` on it (through `onEvent`); after a reconnect the transport opens it again and reports
   * `transport_resumed` for `uiSurfaceSentinel`: register again then. Absent on links that cannot carry it.
   */
  openUiSurface?(): Promise<string>
  /** The kernel's relay public key once the link has met it; a Vault is sealed to it. */
  relayPublicKey?(): Promise<string | null>
  close(): Promise<void>
}

const attachmentNotFound = "attachment_not_found"
const attachmentGoneCodes = new Set([attachmentNotFound, "attachment_not_in_session"])

/** True when the kernel rejected an operation because its attachment no longer exists on that Room: attach again instead of retrying the dead id. */
export function isAttachmentGoneError(error: unknown): boolean {
  if (error && typeof error === "object" && "code" in error) {
    const code = (error as { readonly code?: unknown }).code
    if (typeof code === "string" && attachmentGoneCodes.has(code)) return true
  }
  const message = error instanceof Error ? error.message : typeof error === "string" ? error : ""
  return /\bcode=(?:attachment_not_found|attachment_not_in_session)\b/i.test(message)
}

/** Ends an attachment. The kernel answers `attachment_not_found` when it already dropped it (its link was replaced): the attachment is ended as asked, an expected answer and never a failure. */
export async function detachFromSession(link: KernelLink, attachmentId: string, options: Pick<KernelSendOptions, "timeoutMs"> = {}): Promise<void> {
  try {
    await link.send({ DetachFromSession: { attachment_id: attachmentId } }, { ...options, expectedFailure: (_message, code) => code === attachmentNotFound })
  } catch (error) {
    if ((error as { readonly code?: unknown }).code !== attachmentNotFound) throw error
  }
}

/** The session id the kernel resource feed's transport notes carry. */
export const kernelResourcesSentinel = "__kernel_resources__"
export const uiSurfaceSentinel = "__ui_surface__"

/**
 * Whether the link may have missed kernel events, so a reader confirms its data again: a replay gap, a reconnect after a lost socket,
 * or a resume without a cursor (a fresh baseline). A carrier switch (relay <-> direct) resumes every subscription from its cursor, so
 * nothing was missed and it announces nothing for the readers to redo (row 264).
 */
export function announcesMissedEvents(event: KernelEventRecord): boolean {
  if (event.event === "replay_gap" || event.event === "transport_reconnect_completed") return true
  if (event.event !== "transport_resumed") return false
  const resume = event as { readonly session_id?: unknown; readonly source?: unknown; readonly resumed_from_event_id?: unknown }
  // UI surface and non-unlock resource-feed resumes are owned by their dedicated hubs and do not imply missed Room/catalog events.
  if (resume.session_id === uiSurfaceSentinel) return false
  if (resume.session_id === kernelResourcesSentinel && resume.source !== "device_unlocked") return false
  // The shared link emits one `device_unlocked` event on `kernelResourcesSentinel`; sibling resumes tagged with `device_unlocked` must not repeat it.
  if (resume.session_id !== kernelResourcesSentinel && resume.source === "device_unlocked") return false
  return !(resume.source === "carrier_switch" && resume.resumed_from_event_id !== null && resume.resumed_from_event_id !== undefined)
}

/** Whether the event is the shared link's word that this device's own screen was unlocked, so its kernel answers and sends again. */
export const announcesUnlock = (event: KernelEventRecord): boolean =>
  event.event === "transport_resumed"
  && (event as { readonly session_id?: unknown }).session_id === kernelResourcesSentinel
  && (event as { readonly source?: unknown }).source === "device_unlocked"

/** The state of a device's own screen lock that a `kernel_resource_changed` event carries; null for every other event. */
export function deviceLockedIn(event: KernelEventRecord): boolean | null {
  const change = event as { readonly resource?: unknown; readonly body?: { readonly snapshot?: { readonly data?: { readonly result?: { readonly op?: unknown; readonly lock?: { readonly locked?: unknown; readonly enforced_for_client?: unknown } } } } } }
  if (event.event !== "kernel_resource_changed" || change.resource !== "device_area") return null
  const result = change.body?.snapshot?.data?.result
  // A viewer on another machine is told of the lock as well, but the kernel withholds nothing from it.
  if (result?.op !== "lock" || result.lock?.enforced_for_client !== true || typeof result.lock.locked !== "boolean") return null
  return result.lock.locked
}

/** Whether the kernel withheld the answer only because the device's screen is locked: the same question is answered after the unlock. */
export const withheldByDeviceLock = (refusal: unknown): boolean =>
  (refusal as { readonly code?: unknown } | null | undefined)?.code === "device_locked"
  || (refusal instanceof Error && /\bcode=device_locked\b/i.test(refusal.message))

/** What a link rejects with when the kernel itself answered a request with a refusal, so it certainly did not apply it. */
export class KernelRefusal extends Error {
  readonly kernelRefused = true
}

/** Whether the kernel refused the request. Any other failure (a timeout, a dropped link) leaves open whether the kernel applied it. */
export const refusedByKernel = (error: unknown): boolean => error instanceof Error && (error as { readonly kernelRefused?: unknown }).kernelRefused === true

/** A kernel protocol request: one method name keyed to its parameters, as the kernel protocol defines it. */
export type KernelRequest = { readonly [method: string]: unknown }

/** A kernel protocol event; its shape is owned by the kernel protocol. */
export interface KernelEventRecord {
  readonly event: string
}

/**
 * The Room subscription that carried an event. Each subscription gets its own copy of
 * its Room's events and its own transport notes; events without a source are the link's.
 */
export interface KernelEventSource {
  readonly attachmentId: string
}
