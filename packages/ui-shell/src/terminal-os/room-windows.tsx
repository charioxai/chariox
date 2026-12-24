// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Rooms overview the Rooms tile shows: every open Room window as a small picture (using the
// Workflows list's window cards), followed by existing Rooms not yet open in a window, and a New Room card.
import { OpenArea } from "../design-system/OpenArea.js"
import { memo, useCallback, useMemo, useRef, useSyncExternalStore } from "react"

import type { Navigator, OutlineKernel } from "@chariox/terminal-domain"
import { deskName, tabsForFrame, type ShellState } from "@chariox/terminal-os-model"

import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { Overlay } from "./overlay.js"
import type { RoomLaunch } from "./prepared-rooms.js"
import { overviewStyles } from "./overview-styles.js"
import { installOverviewStyles } from "./shell-sheets.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { useWindowPreviews } from "./use-window-previews.js"

installOverviewStyles(overviewStyles)

type KernelNames = Readonly<Record<string, string | undefined>>
const EMPTY_KERNEL_NAMES: KernelNames = {}

function useOpenRoomKernelNames(navigator: Navigator, open: ReturnType<typeof roomWindows>): KernelNames {
  const cache = useRef<KernelNames>(EMPTY_KERNEL_NAMES)
  const getSnapshot = useCallback((): KernelNames => {
    if (open.length === 0) return EMPTY_KERNEL_NAMES
    const byId = navigator.kernels.get().byId
    const prev = cache.current
    const next: Record<string, string | undefined> = {}
    let same = true
    let count = 0
    for (const { tab } of open) {
      const key = String(tab.kernel)
      if (Object.prototype.hasOwnProperty.call(next, key)) continue
      const name = byId[key]?.name
      next[key] = name
      count += 1
      if (same && (!Object.prototype.hasOwnProperty.call(prev, key) || prev[key] !== name)) same = false
    }
    if (same && Object.keys(prev).length === count) return prev
    cache.current = next
    return next
  }, [navigator, open])
  return useSyncExternalStore(navigator.kernels.subscribe, getSnapshot)
}

export function roomWindows(state: ShellState) {
  const out: { readonly desk: ShellState["desks"][number]; readonly frame: ShellState["desks"][number]["windows"][number]; readonly tab: ReturnType<typeof tabsForFrame>[number] }[] = []
  for (let d = 0; d < state.desks.length; d++) {
    const desk = state.desks[d]!
    for (let w = 0; w < desk.windows.length; w++) {
      const frame = desk.windows[w]!
      const tabs = tabsForFrame(frame)
      for (let t = 0; t < tabs.length; t++) {
        const tab = tabs[t]!
        if (tab.kind === "room") out.push({ desk, frame, tab })
      }
    }
  }
  return out
}

export const RoomWindows = memo(function RoomWindows({ state, navigator, outline, choose, openRoom, newRoom, close }: {
  readonly state: ShellState; readonly navigator: Navigator
  readonly outline: readonly OutlineKernel[]
  readonly choose: (deskId: string, windowId: string, tabId: string) => void
  readonly openRoom: (room: RoomLaunch) => void
  readonly newRoom: () => void; readonly close: () => void
}) {
  const compact = useCompact()
  const grid = useRef<HTMLDivElement | null>(null)
  // The pictures copy the windows as the Desk presents them; they never attach a second Room viewer.
  useWindowPreviews(grid, state, { defer: compact })
  useFastTouchTap(grid, compact, ".window-card", ".overview-sheet")
  const open = useMemo(() => roomWindows(state), [state])
  const kernelNames = useOpenRoomKernelNames(navigator, open)
  const closed = useMemo(() => {
    const openKeys = new Set(open.map(({ tab }) => `${String(tab.kernel ?? "")}\n${String(tab.roomId ?? "")}`))
    return outline.flatMap(kernel => kernel.projects.flatMap(project => project.rooms
      .filter(entry => !openKeys.has(`${kernel.id}\n${entry.room.id}`))
      .map(entry => ({ kernel, project, room: entry.room }))))
  }, [open, outline])
  return <Overlay label="Rooms" className="overview-sheet service-overview-sheet" layer="window-list-overlay service-window-overview" deferFocus={compact ? "after-transition" : false} onClose={close}>
    <div ref={grid} className="overview-grid">
      {open.map(({ desk, frame, tab }) => {
        const focused = desk.id === state.activeDeskId && desk.focusedWindowId === frame.id && (frame.activeTabId ?? frame.id) === tab.id
        return <div role="button" tabIndex={0} key={`${desk.id}:${frame.id}:${tab.id}`} className={`window-card${frame.minimized ? " minimized" : ""}${focused ? " focused" : ""}`} data-overview-window={frame.id} data-overview-tab={tab.id} data-overview-desk={desk.id} aria-label={`Open ${String(tab.title)} on ${deskName(state, desk)}`} onClick={() => choose(desk.id, frame.id, tab.id)} onKeyDown={event => { if (event.key === "Enter" || event.key === " ") { event.preventDefault(); choose(desk.id, frame.id, tab.id) } }}>
          {/* A minimized window is not drawn on the Desk, so there is no picture to copy: its card shows the Room's icon. */}
          <div className="window-card-preview">{frame.minimized ? <span className="window-card-icon" data-overview-icon><Icon name="room" /></span> : <div className="window-preview-surface" data-preview-window={frame.id} inert />}</div>
          <span className="window-card-title"><strong>{String(tab.title)}</strong><small className="window-status">{frame.minimized ? "Minimized" : focused ? "Focused" : "Open"}</small></span>
          <small>{deskName(state, desk)} · {String(kernelNames[String(tab.kernel)] ?? tab.kernel ?? "")}</small>
        </div>
      })}
      {closed.map(({ kernel, project, room }) => {
        const launch: RoomLaunch = { kernelId: kernel.id, sessionId: room.id, title: room.title }
        const subtitle = project.name ? `${project.name} · ${kernel.name}` : kernel.name
        return <div role="button" tabIndex={0} key={`room:${kernel.id}:${room.id}`} className="window-card" data-overview-room={room.id} data-overview-kernel={kernel.id} aria-label={`Open ${room.title} on ${kernel.name}`} onClick={() => openRoom(launch)} onKeyDown={event => { if (event.key === "Enter" || event.key === " ") { event.preventDefault(); openRoom(launch) } }}>
          <div className="window-card-preview"><span className="window-card-icon" data-overview-icon><Icon name="room" /></span></div>
          <span className="window-card-title"><strong>{room.title}</strong></span>
          <small>{subtitle}</small>
        </div>
      })}
      <ActionControl action="room.new"><OpenArea className="window-card new-window-card" data-action="open-new-room" onClick={newRoom}><Icon name="plus" /><strong>New Room</strong></OpenArea></ActionControl>
    </div>
  </Overlay>
})
