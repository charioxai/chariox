// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Extensions program: the Apps installed on a kernel, as rows. Choosing one opens its view in a window of its own.
import { NavRowButton } from "../../design-system/NavRowButton.js"
import { memo, useEffect, useRef, useState, useSyncExternalStore } from "react"
import { roomAppsResource, roomsOf, type KernelId, type Navigator } from "@chariox/terminal-domain"
import type { ShellState } from "@chariox/terminal-os-model"

import { ActionControl } from "../action-control.js"
import { useHeadStyle, warmHeadStyle } from "../head-style.js"
import { Icon } from "../icon.js"
import { useRoomApps, type RoomApp } from "../room-apps.js"
import { useCompact } from "../use-compact.js"
import { useFastTouchTap } from "../use-fast-touch-tap.js"
import { useSettingsCommands } from "../ui-actions/settings-commands.js"
import { PlaceholderView } from "./program-window.js"
import { openProgramRoom } from "./program-room.js"
import { cachedViewMarks } from "../../platform/os-view-cache-window.js"

const extensionsDeferredStyles = `
@keyframes extensions-deferred-reveal { from { opacity: 0; } to { opacity: 1; } }
.terminal-os .placeholder-view[data-extensions-window][data-deferred-loading="true"] { animation: extensions-deferred-reveal var(--motion-120) ease calc(var(--ms) * 300) both; }
`
warmHeadStyle("extensions-window-deferred", extensionsDeferredStyles)

export const ExtensionsWindow = memo(function ExtensionsWindow({ navigator, shell, kernelId, title: _title, current, open, cachedKind = "extensions" }: { readonly navigator: Navigator; readonly shell: ShellState; readonly kernelId: KernelId; readonly title: string; /** The window is shown and in front: the Apps are read again when it becomes so. */ readonly current: boolean; readonly open: (app: RoomApp) => void; readonly cachedKind?: "extensions" | "settings" }) {
  useHeadStyle("extensions-window-deferred", extensionsDeferredStyles)
  const compact = useCompact()
  const kernelRooms = useSyncExternalStore(
    navigator.rooms.subscribe,
    () => roomsOf(navigator.rooms.get(), kernelId),
  )
  const roomId = openProgramRoom(shell, kernelId) ?? kernelRooms.rooms[0]?.id ?? null
  const [, bump] = useState(0)
  useEffect(() => navigator.data?.subscribe(() => bump(v => v + 1)), [navigator.data])
  // Hydrate remembered Apps even when visible in the background so a cached overlay never retires to an empty placeholder.
  const remembered = roomId !== null ? navigator.data?.view(roomAppsResource, kernelId, { roomId }) : undefined
  const liveApps = useRoomApps(navigator, kernelId, roomId ?? "", current && roomId !== null)
  const apps = liveApps.length > 0 ? liveApps : remembered?.state === "data" ? remembered.data : []
  const root = useRef<HTMLDivElement>(null)
  useFastTouchTap(root, compact && current && apps.length > 0, "button[data-open-app]", cachedKind === "settings" ? ".settings-view" : ".extensions-window")
  const noRoomConfirmed = roomId === null && kernelRooms.phase.state === "ready"
  const ready = apps.length > 0 || remembered?.state === "data" || noRoomConfirmed || navigator.data === undefined
  const cached = cachedViewMarks(cachedKind, ready)
  useSettingsCommands(root, envelope => {
    if (envelope.command.kind !== "extensionsOpenApp") return
    if (envelope.command.kernelId && envelope.command.kernelId !== kernelId) return
    const wanted = envelope.command.app
    const match = apps.find(app => app.installationId === wanted) ?? apps.find(app => app.name.trim().toLowerCase() === wanted.trim().toLowerCase())
    if (!match) return
    envelope.handled = true
    open(match)
    envelope.detail = { opened: match.name, installationId: match.installationId, kernelId }
  })
  if (apps.length === 0) return <PlaceholderView icon="extensions" title="No extensions yet" line="Extensions are Apps you can open in a Room. Ask an agent in a Room to install an App on this machine." data-extensions-window data-deferred-loading={!ready ? "true" : undefined} {...cached} />
  return <div ref={root} className="feature-view extensions-window" data-extensions-window {...cached} role="group" aria-label="Apps">
    {apps.map(app => <ActionControl key={app.installationId} action="extensions.open_app"><NavRowButton className="nav-row-primary" data-open-app={app.installationId} data-tooltip={app.name} data-tooltip-overflow="span" onClick={() => open(app)}><Icon name="grid" /><span>{app.name}</span></NavRowButton></ActionControl>)}
  </div>
})
