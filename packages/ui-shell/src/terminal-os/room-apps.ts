// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The installed Apps a Room's "Open a view" menu offers, read from the kernel the way `/app list` reads them.
// An App with an active release has one view, its signed UI entry.
import { useEffect, useMemo, useState } from "react"
import { desktopAppsResource, roomAppsResource, type KernelId, type Navigator, type RoomApp } from "@chariox/terminal-domain"

import { useOptionalResource } from "./data/use-resource.js"

export type { RoomApp }

const empty: readonly RoomApp[] = []

/** The Room's Apps with a view, from the kernel resource feed while `open`: the remembered list synchronously on frame 0, then the kernel's.
 * The watch names the Room: the kernel answers a Room member's session-scoped list, and refuses one outside a Room. */
export function useRoomApps(navigator: Navigator, kernelId: KernelId, roomId: string, open: boolean): readonly RoomApp[] {
  return useKnownRoomApps(navigator, kernelId, roomId, open) ?? empty
}

/** The same for an owner's menu: until the Room's own list is there it offers the machine's Apps the Desktop already shows, so the list does not grow in the open menu. */
export function useOwnerRoomApps(navigator: Navigator, kernelId: KernelId, roomId: string, open: boolean): readonly RoomApp[] {
  const known = useKnownRoomApps(navigator, kernelId, roomId, open)
  const machine = useOptionalResource(desktopAppsResource, open ? kernelId : null, undefined)
  const expected = useMemo(() => machine.state === "data" ? machine.data.filter(app => !app.devRoomId || app.devRoomId === roomId) : empty, [machine, roomId])
  return known ?? expected
}

export function useKnownRoomApps(navigator: Navigator, kernelId: KernelId, roomId: string, open: boolean): readonly RoomApp[] | null {
  const params = useMemo(() => ({ roomId }), [roomId])
  const remembered = useOptionalResource(roomAppsResource, open && roomId ? kernelId : null, params)
  const [live, setLive] = useState<{ readonly key: string; readonly apps: readonly RoomApp[] } | null>(null)
  const key = `${kernelId}:${roomId}`
  useEffect(() => {
    if (!open || !roomId) return
    return navigator.watchKernelResource(kernelId, roomAppsResource, { roomId }, { session_id: roomId }, apps => setLive({ key, apps }))
  }, [navigator, kernelId, roomId, open, key])
  if (remembered.state === "data") return remembered.data
  if (live && live.key === key) return live.apps
  return null
}
