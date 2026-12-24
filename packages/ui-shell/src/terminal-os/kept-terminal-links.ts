// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId } from "@chariox/terminal-domain"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import type { holdRoomBrowserLink } from "./room-browser-link.js"

type Held = Pick<ReturnType<typeof holdRoomBrowserLink>, "close" | "setOnChange" | "retryNow">

/** A closed Terminal keeps its machine's link this long, as a closed Browser view does: opened again, it draws at once instead of connecting anew. */
export const keptTerminalLinkMs = 120_000

const keptByHost = new WeakMap<RoomBrowserHost, Map<KernelId, { readonly held: Held; readonly timer: ReturnType<typeof setTimeout> }>>()

/** Links are kept only while the shell that owns `host` is there; the returned call (sign-out, another person) closes them, and any that comes back later is closed at once. */
export function keepTerminalLinksOf(host: RoomBrowserHost | undefined): () => void {
  if (!host) return () => {}
  const kept = new Map() as NonNullable<ReturnType<typeof keptByHost.get>>
  keptByHost.set(host, kept)
  return () => {
    if (keptByHost.get(host) === kept) keptByHost.delete(host)
    for (const { held, timer } of kept.values()) { clearTimeout(timer); held.close() }
    kept.clear()
  }
}

export function keepTerminalLink(host: RoomBrowserHost, kernelId: KernelId, held: Held): void {
  const kept = keptByHost.get(host)
  if (!kept) { held.close(); return }
  held.setOnChange(() => {})
  takeTerminalLink(host, kernelId)?.close()
  const timer = setTimeout(() => { kept.delete(kernelId); held.close() }, keptTerminalLinkMs)
  ;(timer as { unref?: () => void }).unref?.()
  kept.set(kernelId, { held, timer })
}

/** A kept link whose last attempt failed tries again at once, as a new one would, instead of waiting out its pause. */
export function takeTerminalLink(host: RoomBrowserHost, kernelId: KernelId): Held | null {
  const kept = keptByHost.get(host), entry = kept?.get(kernelId)
  if (!kept || !entry) return null
  clearTimeout(entry.timer)
  kept.delete(kernelId)
  entry.held.retryNow()
  return entry.held
}
