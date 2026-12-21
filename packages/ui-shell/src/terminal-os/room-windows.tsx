// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Rooms overview the Rooms tile shows: every open Room window as a small picture (using the
// Workflows list's window cards), followed by existing Rooms not yet open in a window, and a New Room card.
import { useRef } from "react"

import type { Navigator, OutlineKernel } from "@chariox/terminal-domain"
import { deskName, tabsForFrame, type ShellState } from "@chariox/terminal-os-model"

import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { Overlay } from "./overlay.js"
import type { RoomLaunch } from "./prepared-rooms.js"
import { overviewStyles } from "./overview-styles.js"
import { installOverviewStyles } from "./shell-sheets.js"
import { useStore } from "./use-store.js"
import { useWindowPreviews } from "./use-window-previews.js"

installOverviewStyles(overviewStyles)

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

export function RoomWindows({ state, navigator, outline, choose, openRoom, newRoom, close }: {
  readonly state: ShellState; readonly navigator: Navigator
  readonly outline: readonly OutlineKernel[]
  readonly choose: (deskId: string, windowId: string, tabId: string) => void
  readonly openRoom: (room: RoomLaunch) => void
  readonly newRoom: () => void; readonly close: () => void
}) {
  const kernels = useStore(navigator.kernels)
  const grid = useRef<HTMLDivElement | null>(null)
  // The pictures copy the windows as the Desk presents them; they never attach a second Room viewer.
  useWindowPreviews(grid, state)
  const open = roomWindows(state)
  const openKeys = new Set(open.map(({ tab }) => `${String(tab.kernel ?? "")}\n${String(tab.roomId ?? "")}`))
  const closed = outline.flatMap(kernel => kernel.projects.flatMap(project => project.rooms
    .filter(entry => !openKeys.has(`${kernel.id}\n${entry.room.id}`))
    .map(entry => ({ kernel, project, room: entry.room }))))
  return <Overlay label="Rooms" className="overview-sheet service-overview-sheet" layer="window-list-overlay service-window-overview" onClose={close}>
    <div ref={grid} className="overview-grid">
      {open.map(({ desk, frame, tab }) => {
        const focused = desk.id === state.activeDeskId && desk.focusedWindowId === frame.id && (frame.activeTabId ?? frame.id) === tab.id
        return <div role="button" tabIndex={0} key={`${desk.id}:${frame.id}:${tab.id}`} className={`window-card${frame.minimized ? " minimized" : ""}${focused ? " focused" : ""}`} data-overview-window={frame.id} data-overview-tab={tab.id} data-overview-desk={desk.id} aria-label={`Open ${String(tab.title)} on ${deskName(state, desk)}`} onClick={() => choose(desk.id, frame.id, tab.id)} onKeyDown={event => { if (event.key === "Enter" || event.key === " ") { event.preventDefault(); choose(desk.id, frame.id, tab.id) } }}>
          {/* A minimized window is not drawn on the Desk, so there is no picture to copy: its card shows the Room's icon. */}
          <div className="window-card-preview">{frame.minimized ? <span className="window-card-icon" data-overview-icon><Icon name="room" /></span> : <div className="window-preview-surface" data-preview-window={frame.id} inert />}</div>
          <span className="window-card-title"><strong>{String(tab.title)}</strong><small className="window-status">{frame.minimized ? "Minimized" : focused ? "Focused" : "Open"}</small></span>
          <small>{deskName(state, desk)} · {String(kernels.byId[String(tab.kernel)]?.name ?? tab.kernel ?? "")}</small>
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
      <ActionControl action="room.new"><button type="button" className="window-card new-window-card" data-action="open-new-room" onClick={newRoom}><Icon name="plus" /><strong>New Room</strong></button></ActionControl>
    </div>
  </Overlay>
}
