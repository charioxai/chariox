// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useAppVisibility } from "./data/use-messages-unread.js"
// The Desktop: the active Desk's windows, tiled in the split tree. A compact
// screen shows the focused window whole; the System bar switches windows.
import { useEffect, useRef, type ReactNode } from "react"
import { createPortal } from "react-dom"

import { activeTabForFrame, desktopLayout, displayedTabArrangement, frameMachineOwner, isFramePutAway, tabsForFrame, type Desk, type WindowFrame, type WindowTab } from "@chariox/terminal-os-model"

import { ActionControl } from "./action-control.js"
import type { MachineAppEntry } from "./machine-apps.js"
import type { FavoriteEntries } from "./favorite-entries.js"
import type { ShellOpeners } from "./shell-openers.js"
import { launcherApps, settingsApp, type DockApp } from "./dock-apps.js"
import { AppTile, InstalledAppIcon, TileBadge, tileLabel, type DockMenu } from "./dock.js"
import { Icon } from "./icon.js"
import { Splitter } from "./splitter.js"
import { useTileLongPress } from "./use-tile-long-press.js"
import { useWindowSwap } from "./use-window-swap.js"
import { useTabDrag, type TabDragActions } from "./use-tab-drag.js"
import { windowIcon } from "./window-title.js"
import { isPoppedOutFrame } from "./popout-queue.js"
import { WindowView, type WindowActions } from "./window-view.js"

export type DesktopActions = WindowActions & TabDragActions & {
  readonly swapWindows: (first: string, second: string) => void
  readonly resizeSplit: (path: string, ratio: number) => void
}

/** The built-in apps as Desktop tiles: each opens its app, keeps it in the dock from its menu, and drags onto the dock. */
export type DesktopBuiltins = {
  readonly kept: readonly string[]
  readonly badges: Readonly<Record<string, number>>
  readonly open: (app: DockApp) => void
  readonly menu: (menu: DockMenu) => void
  readonly beginDrag: (app: DockApp, from: "desktop", event: React.PointerEvent) => void
}

function appArtwork(app: MachineAppEntry) {
  if (app.channel === "release") {
    if (app.appId === "com.chariox.mail") return <span className="desktop-icon-bubble desktop-app-icon"><Icon name="mail" /></span>
    if (app.appId === "com.chariox.camera") return <span className="desktop-icon-bubble desktop-app-icon"><Icon name="camera" /></span>
  }
  return <InstalledAppIcon icon={app.icon} />
}

function displaysApp(frame: WindowFrame): boolean {
  if (activeTabForFrame(frame).kind === "app-view") return true
  const split = displayedTabArrangement(frame)
  return !!split && tabsForFrame(frame).some(tab => tab.kind === "app-view" && split.slots.includes(tab.id))
}

function DesktopInstalledTile({ app, onOpen, onMenu }: {
  readonly app: MachineAppEntry
  readonly onOpen: (app: MachineAppEntry) => void
  readonly onMenu: (menu: DockMenu) => void
}) {
  const press = useTileLongPress(({ x, y, anchor }) => onMenu({ kind: "installed", app, x, y, anchor, place: "desktop" }))
  return (
    <div className="desktop-tile desktop-app-tile" data-desktop-app={app.installationId} data-desktop-app-id={app.appId} role="button" tabIndex={0} aria-label={`Open ${app.name}`}
      onClick={() => { if (!press.consumeClick()) onOpen(app) }}
      onKeyDown={event => { if (event.target === event.currentTarget && (event.key === "Enter" || event.key === " ")) { event.preventDefault(); onOpen(app) } }}
      onPointerDown={press.onPointerDown}
      onPointerMove={press.onPointerMove}
      onPointerUp={press.onPointerUp}
      onPointerCancel={press.onPointerCancel}
      onPointerLeave={press.onPointerLeave}
      onContextMenu={press.onContextMenu}>
      {appArtwork(app)}
      <span className="desktop-tile-caption"><strong>{app.name}</strong></span>
    </div>
  )
}

export function Desktop({ favorites, favoriteActions, apps, openApp, builtins, desk, active, compact, actions, renderTab, tabStatus, tabAudio, tabLabel }: { readonly favorites: FavoriteEntries; readonly favoriteActions: ShellOpeners; readonly apps: readonly MachineAppEntry[]; readonly openApp: (app: MachineAppEntry) => void; readonly builtins: DesktopBuiltins; readonly tabLabel: (tab: WindowTab) => string; readonly tabStatus: (tab: WindowTab) => "unread" | "waiting" | null; readonly tabAudio?: ((tab: WindowTab) => { readonly playing: boolean; readonly mute: () => void } | null) | undefined; readonly desk: Desk; readonly active: boolean; readonly compact: boolean; readonly actions: DesktopActions; readonly renderTab: (tab: WindowTab, windowId: string, focused: boolean, tabActive?: boolean) => ReactNode }) {
  const visible = useAppVisibility()
  const tilesForDesktop = launcherApps.filter(app => app.id !== "store" || visible(app))
  const area = useRef<HTMLElement | null>(null)
  const tabDrag = useTabDrag(desk, actions, active)
  const beginSwap = useWindowSwap(desk, actions, active)
  const layout = desktopLayout(desk, { compact })
  const visited = useRef(new Set<string>())
  const prevMachine = useRef<string | null | undefined>(desk.activeMachineId)
  const switchPhase = useRef<"" | "a" | "b">("")
  if (active && desk.activeMachineId && prevMachine.current && prevMachine.current !== desk.activeMachineId) switchPhase.current = switchPhase.current === "a" ? "b" : "a"
  if (desk.activeMachineId !== undefined) prevMachine.current = desk.activeMachineId
  const phone = compact && !actions.returnWindow
  const placement = new Map([...layout.tiles, ...layout.floats].map(entry => [entry.id, entry]))
  const tiles = [
    ...favorites.projects.map(({ kernel, project }) => ({ key: `project:${kernel.id}:${project.id}`, kind: "project", id: project.id!, title: project.name, icon: "folder", open: () => favoriteActions.openProject(kernel, project), warm: undefined as (() => void) | undefined, unpin: () => favoriteActions.toggleProjectPin(kernel, project) })),
    ...favorites.rooms.map(({ kernel, entry }) => ({ key: `room:${kernel.id}:${entry.room.id}`, kind: "room", id: entry.room.id, title: entry.room.title, icon: "room", open: () => favoriteActions.openRoom(kernel, entry), warm: () => favoriteActions.warmRoom?.(kernel, entry), unpin: () => favoriteActions.toggleRoomFavorite(kernel, entry) })),
  ]
  // Some touch browsers emit only a click on release, even after a long press.
  const pressedAt = useRef(0)
  const revealUnpin = (button: HTMLButtonElement) => button.parentElement?.querySelector<HTMLButtonElement>(".desktop-tile-star")?.focus({ preventScroll: true })
  const warmTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const cancelWarm = () => { if (warmTimer.current !== null) { clearTimeout(warmTimer.current); warmTimer.current = null } }
  const scheduleWarm = (warm?: () => void) => { cancelWarm(); if (!warm) return; warmTimer.current = setTimeout(() => { warmTimer.current = null; warm() }, 120) }
  useEffect(() => () => cancelWarm(), [])
  return (
    <main ref={area} className="desktop" aria-label="Desktop" data-desk-active={active} aria-hidden={active ? undefined : true} inert={!active}>
      <div className="desktop-home" inert={phone ? !!desk.focusedWindowId : layout.tiles.length > 0}>
        <div className="desktop-icon-grid" data-dense={tilesForDesktop.length + apps.length + tiles.length >= 16 ? "true" : undefined} aria-label="Quick access">
          {/* Synchronous built-in tiles sit first so late-arriving favorites and installed Apps append after them without shifting the grid. */}
          {tilesForDesktop.map(app => <div key={app.id} className="desktop-tile desktop-app-tile desktop-builtin-tile" data-desktop-builtin={app.id} data-kept={app.id === settingsApp.id || builtins.kept.includes(app.id)} role="button" tabIndex={0} aria-label={`Open ${tileLabel(app, builtins.badges[app.id] ?? 0, false, app.shortLabel ?? app.label)}`}
            onClick={() => builtins.open(app)}
            onKeyDown={event => { if (event.target === event.currentTarget && (event.key === "Enter" || event.key === " ")) { event.preventDefault(); builtins.open(app) } }}
            onPointerDown={event => { if (app.id !== settingsApp.id) builtins.beginDrag(app, "desktop", event) }}
            onContextMenu={event => { event.preventDefault(); builtins.menu({ app, x: event.clientX, y: event.clientY, anchor: event.currentTarget, place: "desktop" }) }}>
            <AppTile app={app} />
            <TileBadge count={builtins.badges[app.id] ?? 0} />
            <span className="desktop-tile-caption"><strong>{app.shortLabel ?? app.label}</strong></span>
          </div>)}
          {apps.map(app => <DesktopInstalledTile key={app.key} app={app} onOpen={openApp} onMenu={builtins.menu} />)}
          {tiles.map(tile => <div key={tile.key} className={`desktop-tile desktop-favorite-tile desktop-${tile.kind}-tile`} data-desktop-tile-key={tile.key} data-desktop-room={tile.kind === "room" ? tile.id : undefined} data-desktop-project={tile.kind === "project" ? tile.id : undefined}>
            <span className={`desktop-icon-bubble desktop-${tile.kind}-icon`}><Icon name={tile.icon} /></span>
            <span className="desktop-tile-caption"><strong>{tile.title}</strong>{tile.kind === "project"
              ? <ActionControl action="project.pin"><button type="button" className="desktop-tile-star" aria-label={`Remove from favorites: ${tile.title}`} onClick={tile.unpin}><Icon name="star" /></button></ActionControl>
              : <ActionControl action="room.star"><button type="button" className="desktop-tile-star" aria-label={`Remove from favorites: ${tile.title}`} onClick={tile.unpin}><Icon name="star" /></button></ActionControl>}</span>
            {/* The tile's open action and its star are two buttons side by side, never one inside the other. */}
            <ActionControl action={tile.kind === "project" ? "project.open" : "room.open"}><button type="button" className="desktop-tile-open" data-action="open-favorite"
              onContextMenu={phone ? event => {
                event.preventDefault()
                revealUnpin(event.currentTarget)
              } : undefined}
              aria-label={`Open ${tile.kind === "project" ? "project " : ""}${tile.title}`}
              onPointerEnter={() => scheduleWarm(tile.warm)} onPointerLeave={cancelWarm}
              onPointerDown={event => {
                pressedAt.current = event.timeStamp
                cancelWarm()
                tile.warm?.()
              }}
              onClick={event => {
                cancelWarm()
                if (phone && event.detail && event.timeStamp - pressedAt.current >= 500) revealUnpin(event.currentTarget)
                else tile.open()
              }} /></ActionControl>
          </div>)}
        </div>
      </div>
      <div className="window-layer" data-machine-switch={switchPhase.current || undefined}>
        {desk.windows.map(frame => {
          const putAway = isFramePutAway(frame, desk.activeMachineId)
          const entry = putAway ? undefined : placement.get(frame.id)
          const focused = !putAway && frame.id === desk.focusedWindowId
          const hidden = putAway || (phone ? !focused || !!frame.minimized : !entry)
          const retain = phone || displaysApp(frame) || frameMachineOwner(frame) !== null
          if (!hidden && retain) visited.current.add(frame.id)
          if (hidden && (!retain || !visited.current.has(frame.id) || isPoppedOutFrame(frame))) return null
          // Keep the frame at the same DOM position. Reparenting an iframe reloads even a verified App document,
          // and keeping put-away machine windows mounted preserves running terminals, browser pages, Files, and Vault.
          return <WindowView key={frame.id} phone={phone} hidden={hidden} putAway={putAway} activeMachineId={desk.activeMachineId ?? null} frame={frame} placed={entry ?? { id: frame.id, rect: { x: 0, y: 0, w: 1, h: 1 }, z: 0 }} deskActive={active && !putAway} focused={focused && !hidden} actions={actions} renderTab={renderTab} tabStatus={tabStatus} tabAudio={tabAudio} tabLabel={tabLabel} beginSwap={beginSwap} tabDrag={{ view: tabDrag.drag, begin: tabDrag.begin, consumeClick: tabDrag.consumeClick }} />
        })}
        {layout.splits.map(split => <Splitter key={split.path} split={split} desktop={area} onResize={actions.resizeSplit} />)}
      </div>
      {tabDrag.drag ? createPortal(
        <div className="window-tab tab-drag-ghost" aria-hidden="true" data-tab-drag-ghost style={{ transform: `translate(${tabDrag.drag.x + 8}px, ${tabDrag.drag.y + 8}px)` }}>
          <span className="window-tab-main"><span className="window-tab-icon"><Icon name={windowIcon(tabDrag.drag.tab)} /></span><span className="window-tab-label">{String(tabDrag.drag.tab.title ?? tabDrag.drag.tab.id)}</span></span>
        </div>,
        area.current?.closest(".shell") ?? document.body,
      ) : null}
    </main>
  )
}
