// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A watched subscription to one Room on a link. The page's shared link hands a Room's events only to the lease that
// watches the attachment they came on, so a view that listens for a Room's changes holds an attachment of its own: made
// while the link is up, forgotten with the connection it lived on, made again once the link is ready, and given back when
// the view leaves. A failed attempt is asked again after the pauses, a kernel's refusal is not. A Room that ended while the
// attachment was lost is not attached again: that would reopen it.
import { detachFromSession, isAttachmentGoneError, refusedByKernel, type KernelLink, type KernelLinkStatus } from "./kernel-link.js"
import { isKernelAwayMessage } from "../failure/plain-kernel-failure.js"
import { roomEnded } from "../room/room-ended.js"

export interface RoomAttachmentTimers {
  readonly after: (run: () => void, ms: number) => () => void
}
const realTimers: RoomAttachmentTimers = {
  after: (run, ms) => {
    const timer = setTimeout(run, ms)
    ;(timer as { unref?: () => void }).unref?.()
    return () => clearTimeout(timer)
  },
}

/** A failed attachment is asked again after these pauses, then waits for the next time the link is ready. */
export const attachmentRetryPauses = [1_000, 4_000, 15_000]

export interface RoomAttachmentOptions {
  /** Names the attachment to the kernel. */
  readonly client: string
  /** Only a view that consumes terminal records needs their byte stream. */
  readonly terminalOutput?: boolean
  readonly processSamples?: boolean
  /** Whether the link can take the subscription; defaults to any ready link. */
  readonly usable?: (status: KernelLinkStatus) => boolean
  /** The subscription is watched: what changed before it was is read now. */
  readonly watched: () => void
  readonly timers?: RoomAttachmentTimers
}
export interface RoomAttachment {
  readonly attachmentId: string | null
  /** Waits for an attachment being made, unwatches and detaches it. The link stays the caller's to close. */
  release(): Promise<void>
}

export function holdRoomAttachment(link: KernelLink, roomId: string, options: RoomAttachmentOptions): RoomAttachment {
  const timers = options.timers ?? realTimers
  const usable = (status: KernelLinkStatus) => status.state === "ready" && (options.usable?.(status) ?? true)
  let attachment: string | null = null
  let watching = false
  let attaching: Promise<void> | null = null
  let cancelRetry: (() => void) | null = null
  let failures = 0
  let closed = false
  let attachedOnce = false
  let ended = false
  /** Counts the connections the subscription was lost with. */
  let epoch = 0

  // The page keeps a subscription across a lost control connection, so the lost attachment's watch is ended here.
  const forget = () => {
    if (attachment !== null) void detach().catch(() => {})
    epoch++
    cancelRetry?.(); cancelRetry = null; failures = 0
  }
  const detach = async () => {
    const id = attachment; attachment = null
    if (!id) return
    if (watching) { watching = false; await link.unwatchSession(roomId, id).catch(() => {}) }
    if (link.status().state === "ready") await detachFromSession(link, id, { timeoutMs: 3_000 })
  }
  const attach = () => {
    if (closed || ended || attaching || attachment || cancelRetry || !usable(link.status())) return
    const mine = epoch
    attaching = (async () => {
      try {
        if (attachedOnce && await roomEnded(link, roomId)) { ended = true; return }
        const response = await link.send<{ readonly SessionAttached?: { readonly attachment?: { readonly id?: unknown } } }>({ AttachToSession: { session_id: roomId, client_id: `${options.client}-${crypto.randomUUID()}`, capability_level: "MessageTransport" } })
        const id = response.SessionAttached?.attachment?.id
        if (typeof id !== "string") throw new Error("The Room attachment was not returned")
        // The connection it was made on ended meanwhile, and took the attachment with it.
        if (!closed && mine !== epoch) return
        attachment = id
        attachedOnce = true
        if (closed) return
        watching = true
        await link.watchSession(roomId, id, { terminalOutput: options.terminalOutput === true, processSamples: options.processSamples === true })
        failures = 0
        options.watched()
      } catch (error) {
        // A restart can retire the link between its ready check and this reply.
        const message = error instanceof Error ? error.message : ""
        const attachmentGone = isAttachmentGoneError(error)
        if (!closed && mine === epoch && usable(link.status()) && !attachmentGone && !isKernelAwayMessage(message) && message !== "kernel client closed") {
          console.warn("Room subscription will retry", error instanceof Error ? error.name : "Error")
        }
        await detach().catch(() => {})
        const failed = failures++
        if (!closed && mine === epoch && (!refusedByKernel(error) || attachmentGone) && failed < attachmentRetryPauses.length) cancelRetry = timers.after(() => { cancelRetry = null; attach() }, attachmentRetryPauses[failed]!)
      }
    })().finally(() => {
      attaching = null
      if (!closed && attachment === null && mine !== epoch) attach()
    })
  }

  const stopEvents = link.onEvent((event, source) => {
    // The kernel retired the attachment (a detach, or a restart the control connection outlived); a carrier loss that renews is not that.
    if (event.event !== "session_unavailable" && event.event !== "transport_closed") return
    const raw = event as { readonly session_id?: unknown; readonly recoverable?: unknown }
    if (event.event === "transport_closed" && raw.recoverable !== false) return
    if (source && source.attachmentId !== attachment) return
    if (raw.session_id !== roomId) return
    forget(); attach()
  })
  // A late probe on a transport that holds keeps the attachment; any other loss ends it with the connection.
  const stopStatus = link.onStatus(status => {
    if (closed) return
    if (status.state !== "ready" && !(status.state === "reconnecting" && status.transportReady)) forget()
    if (status.state === "ready") attach()
  })
  attach()

  let releasing: Promise<void> | null = null
  return {
    get attachmentId() { return attachment },
    release: () => releasing ??= (async () => {
      closed = true
      stopEvents(); stopStatus(); cancelRetry?.(); cancelRetry = null
      // An attachment still being made is given back once its reply arrives.
      await attaching
      try { await detach() }
      catch (error) {
        // The connection can retire after detach checked it. Its attachments
        // end with it, so that cleanup race is already settled by the kernel.
        const message = error instanceof Error ? error.message : ""
        if (link.status().state === "ready" && !isKernelAwayMessage(message) && message !== "kernel client closed") {
          console.warn("Room subscription cleanup failed", error instanceof Error ? error.name : "Error")
        }
      }
    })(),
  }
}
