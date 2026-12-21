// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { linkFinished } from "../platform/shared-kernel-links.js"
import type { KernelEventRecord, KernelEventSource, KernelId, KernelLink, KernelLinkStatus } from "../platform/kernel-link.js"
import type { Navigator } from "./navigator.js"

type Held<T> = { readonly listener: T; off: () => void }

/**
 * A view link that outlives a reconnect. The Navigator retires a link whose kernel stopped answering and a retired link never
 * recovers, so once the Navigator's own connection is ready again this one moves its subscribers to a fresh link and tells them
 * the new status; the views above it see the same reconnect they would on a link that recovered by itself.
 */
export function heldViewLink(navigator: Pick<Navigator, "kernels" | "openViewLink">, kernelId: KernelId): KernelLink {
  let link = navigator.openViewLink(kernelId)
  let closed = false, watchingRoomList = false
  const events = new Set<Held<(event: KernelEventRecord, source?: KernelEventSource) => void>>()
  const statuses = new Set<Held<(status: KernelLinkStatus) => void>>()
  const stop = navigator.kernels.subscribe(() => {
    if (closed || !linkFinished(link.status()) || navigator.kernels.get().byId[kernelId]?.link?.state !== "ready") return
    const retired = link
    link = navigator.openViewLink(kernelId)
    for (const held of events) { held.off(); held.off = link.onEvent(held.listener) }
    for (const held of statuses) { held.off(); held.off = link.onStatus(held.listener) }
    if (watchingRoomList) void link.watchRoomList().catch(() => {})
    void retired.close()
    const status = link.status()
    for (const held of [...statuses]) held.listener(status)
  })
  return {
    kernelId,
    send: (request, options) => link.send(request, options),
    onEvent: listener => { const held = { listener, off: link.onEvent(listener) }; events.add(held); return () => { events.delete(held); held.off() } },
    watchRoomList: () => { watchingRoomList = true; return link.watchRoomList() },
    watchResources: watches => link.watchResources(watches),
    watchSession: (roomId, attachmentId, options) => link.watchSession(roomId, attachmentId, options),
    unwatchSession: (roomId, attachmentId) => link.unwatchSession(roomId, attachmentId),
    status: () => link.status(),
    onStatus: listener => { const held = { listener, off: link.onStatus(listener) }; statuses.add(held); return () => { statuses.delete(held); held.off() } },
    close: async () => {
      if (closed) return
      closed = true
      stop()
      for (const held of [...events, ...statuses]) held.off()
      events.clear(); statuses.clear()
      await link.close()
    },
  }
}
