// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useAppVisibility } from "./data/use-messages-unread.js"
import { useStableVisibleOrder } from "./data/use-machine-services.js"
// The Desktop: the active Desk's windows, tiled in the split tree. A compact
// screen shows the focused window whole; the System bar switches windows.
import { memo, useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react"
import { createPortal } from "react-dom"

import { activeTabForFrame, desktopLayout, displayedTabArrangement, frameMachineOwner, isFramePutAway, tabsForFrame, type Desk, type PlacedWindow, type WindowFrame, type WindowTab } from "@chariox/terminal-os-model"

import { ActionControl } from "./action-control.js"
import type { MachineAppEntry } from "./machine-apps.js"
import type { FavoriteEntries } from "./favorite-entries.js"
import type { ShellOpeners } from "./shell-openers.js"
import { launcherApps, settingsApp, type DockApp } from "./dock-apps.js"
import { AppTile, InstalledAppIcon, TileBadge, tileLabel, type DockMenu } from "./dock.js"
import { Icon } from "./icon.js"
import { Splitter } from "./splitter.js"
import { useTileLongPress } from "./use-tile-long-press.js"
import { loadTileMenu } from "./lazy-surfaces.js"
import { prewarmHiddenPhoneFeature, useFastTouchTap } from "./use-fast-touch-tap.js"
import { preloadPhoneFeatureChunk } from "./programs/program-windows-chunk.js"
import { useWindowFocus } from "./use-window-focus.js"
import { useWindowSwap } from "./use-window-swap.js"
import { useTabDrag, type TabDragActions } from "./use-tab-drag.js"
import { WindowIcon } from "./window-icon.js"
import { isPoppedOutFrame } from "./window-popout-target.js"
import { WindowView, type WindowActions } from "./window-view.js"
import { WindowTeardownGuard, useWindowEventGuard, windowErrorName } from "./window-error-boundary.js"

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
      onPointerEnter={() => { void loadTileMenu() }}
      onFocus={() => { void loadTileMenu() }}
      onPointerDown={event => { void loadTileMenu(); press.onPointerDown(event) }}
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

/** Built-in phone feature windows (including hidden-trimmed Notification Center) pre-warm during touchstart->touchend. */
export function canPrewarmPhoneFeature(feature: string | undefined): boolean {
  return Boolean(feature)
}

const DesktopHomeGrid = memo(function DesktopHomeGrid({ visible, kept, badges, apps, favorites, phone, onBuiltinOpen, onBuiltinMenu, onBuiltinBeginDrag, onOpenApp, onFavoriteActions }: {
  readonly visible: (app: DockApp) => boolean
  readonly kept: readonly string[]
  readonly badges: Readonly<Record<string, number>>
  readonly apps: readonly MachineAppEntry[]
  readonly favorites: FavoriteEntries
  readonly phone: boolean
  readonly onBuiltinOpen: (app: DockApp) => void
  readonly onBuiltinMenu: (menu: DockMenu) => void
  readonly onBuiltinBeginDrag: (app: DockApp, from: "desktop", event: React.PointerEvent) => void
  readonly onOpenApp: (app: MachineAppEntry) => void
  readonly onFavoriteActions: () => ShellOpeners
}) {
  const filteredDesktop = useMemo(
    () => launcherApps.filter(visible),
    [visible],
  )
  const tilesForDesktop = useStableVisibleOrder(filteredDesktop, app => app.id)
  // Some touch browsers emit only a click on release, even after a long press.
  const pressedAt = useRef(0)
  const revealUnpin = (button: HTMLButtonElement) => button.parentElement?.querySelector<HTMLButtonElement>(".desktop-tile-star")?.focus({ preventScroll: true })
  const warmTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const cancelWarm = () => { if (warmTimer.current !== null) { clearTimeout(warmTimer.current); warmTimer.current = null } }
  const scheduleWarm = (warm?: () => void) => { cancelWarm(); if (!warm) return; warmTimer.current = setTimeout(() => { warmTimer.current = null; warm() }, 120) }
  useEffect(() => () => cancelWarm(), [])
  const gridRef = useRef<HTMLDivElement>(null)
  const prewarmTileWindow = useCallback((target: HTMLElement) => {
    const feature = target.dataset.desktopBuiltin
    if (!canPrewarmPhoneFeature(feature)) return
    preloadPhoneFeatureChunk(feature)
    return prewarmHiddenPhoneFeature(target.closest<HTMLElement>(".desktop"), feature)
  }, [])
  useFastTouchTap(gridRef, phone, ".desktop-app-tile, .desktop-tile-open", ".desktop-home", prewarmTileWindow)
  const tileCount = tilesForDesktop.length + apps.length + favorites.projects.length + favorites.rooms.length
  return (
    <div ref={gridRef} className="desktop-icon-grid" data-dense={tileCount >= 16 ? "true" : undefined} aria-label="Quick access">
      {/* Synchronous built-in tiles sit first so late-arriving favorites and installed Apps append after them without shifting the grid. */}
      {tilesForDesktop.map(app => <div key={app.id} className="desktop-tile desktop-app-tile desktop-builtin-tile" data-desktop-builtin={app.id} data-kept={app.id === settingsApp.id || kept.includes(app.id)} role="button" tabIndex={0} aria-label={`Open ${tileLabel(app, badges[app.id] ?? 0, false, app.shortLabel ?? app.label)}`}
        onClick={() => onBuiltinOpen(app)}
        onKeyDown={event => { if (event.target === event.currentTarget && (event.key === "Enter" || event.key === " ")) { event.preventDefault(); onBuiltinOpen(app) } }}
        onPointerEnter={() => { void loadTileMenu() }}
        onFocus={() => { void loadTileMenu() }}
        onPointerDown={event => { if (event.button === 2 || event.pointerType === "touch") void loadTileMenu(); if (!phone && app.id !== settingsApp.id) onBuiltinBeginDrag(app, "desktop", event) }}
        onContextMenu={event => { event.preventDefault(); onBuiltinMenu({ app, x: event.clientX, y: event.clientY, anchor: event.currentTarget, place: "desktop" }) }}>
        <AppTile app={app} />
        <TileBadge count={badges[app.id] ?? 0} />
        <span className="desktop-tile-caption"><strong>{app.shortLabel ?? app.label}</strong></span>
      </div>)}
      {apps.map(app => <DesktopInstalledTile key={app.key} app={app} onOpen={onOpenApp} onMenu={onBuiltinMenu} />)}
      {favorites.projects.map(({ kernel, project }) => {
        const key = `project:${kernel.id}:${project.id}`
        return <div key={key} className="desktop-tile desktop-favorite-tile desktop-project-tile" data-desktop-tile-key={key} data-desktop-project={project.id!}>
          <span className="desktop-icon-bubble desktop-project-icon"><Icon name="folder" /></span>
          <span className="desktop-tile-caption"><strong>{project.name}</strong><ActionControl action="project.pin"><button type="button" className="desktop-tile-star" aria-label={`Remove from favorites: ${project.name}`} onClick={() => onFavoriteActions().toggleProjectPin(kernel, project)}><Icon name="star" /></button></ActionControl></span>
          {/* The tile's open action and its star are two buttons side by side, never one inside the other. */}
          <ActionControl action="project.open"><button type="button" className="desktop-tile-open" data-action="open-favorite"
            onContextMenu={phone ? event => {
              event.preventDefault()
              revealUnpin(event.currentTarget)
            } : undefined}
            aria-label={`Open project ${project.name}`}
            onPointerEnter={() => scheduleWarm(undefined)} onPointerLeave={cancelWarm}
            onPointerDown={event => {
              pressedAt.current = event.timeStamp
              cancelWarm()
            }}
            onClick={event => {
              cancelWarm()
              if (phone && event.detail && event.timeStamp - pressedAt.current >= 500) revealUnpin(event.currentTarget)
              else onFavoriteActions().openProject(kernel, project)
            }} /></ActionControl>
        </div>
      })}
      {favorites.rooms.map(({ kernel, entry }) => {
        const key = `room:${kernel.id}:${entry.room.id}`
        return <div key={key} className="desktop-tile desktop-favorite-tile desktop-room-tile" data-desktop-tile-key={key} data-desktop-room={entry.room.id}>
          <span className="desktop-icon-bubble desktop-room-icon"><Icon name="room" /></span>
          <span className="desktop-tile-caption"><strong>{entry.room.title}</strong><ActionControl action="room.star"><button type="button" className="desktop-tile-star" aria-label={`Remove from favorites: ${entry.room.title}`} onClick={() => onFavoriteActions().toggleRoomFavorite(kernel, entry)}><Icon name="star" /></button></ActionControl></span>
          {/* The tile's open action and its star are two buttons side by side, never one inside the other. */}
          <ActionControl action="room.open"><button type="button" className="desktop-tile-open" data-action="open-favorite"
            onContextMenu={phone ? event => {
              event.preventDefault()
              revealUnpin(event.currentTarget)
            } : undefined}
            aria-label={`Open ${entry.room.title}`}
            onPointerEnter={() => scheduleWarm(() => onFavoriteActions().warmRoom?.(kernel, entry))} onPointerLeave={cancelWarm}
            onPointerDown={event => {
              pressedAt.current = event.timeStamp
              cancelWarm()
              onFavoriteActions().warmRoom?.(kernel, entry)
            }}
            onClick={event => {
              cancelWarm()
              if (phone && event.detail && event.timeStamp - pressedAt.current >= 500) revealUnpin(event.currentTarget)
              else onFavoriteActions().openRoom(kernel, entry)
            }} /></ActionControl>
        </div>
      })}
    </div>
  )
})

/** Whether a placed window is overlapped by any floating window stacked above it on this Desk. */
export function isWindowCovered(entry: PlacedWindow | undefined, floats: readonly PlacedWindow[], isFloat: boolean): boolean {
  if (!entry || floats.length === 0) return false
  const start = isFloat ? floats.findIndex(other => other.id === entry.id) + 1 : 0
  if (isFloat && start <= 0) return false
  const { x, y, w, h } = entry.rect
  for (let i = start; i < floats.length; i++) {
    const other = floats[i]!
    if (other.id === entry.id) continue
    const r = other.rect
    if (x < r.x + r.w && r.x < x + w && y < r.y + r.h && r.y < y + h) return true
  }
  return false
}

export const Desktop = memo(function Desktop({ favorites, favoriteActions, apps, openApp, builtins, desk, active, compact, actions, renderTab, tabStatus, tabAudio, tabLabel }: { readonly favorites: FavoriteEntries; readonly favoriteActions: ShellOpeners; readonly apps: readonly MachineAppEntry[]; readonly openApp: (app: MachineAppEntry) => void; readonly builtins: DesktopBuiltins; readonly tabLabel: (tab: WindowTab) => string; readonly tabStatus: (tab: WindowTab) => "unread" | "waiting" | null; readonly tabAudio?: ((tab: WindowTab) => { readonly playing: boolean; readonly mute: () => void } | null) | undefined; readonly desk: Desk; readonly active: boolean; readonly compact: boolean; readonly actions: DesktopActions; readonly renderTab: (tab: WindowTab, windowId: string, focused: boolean, tabActive?: boolean, covered?: boolean) => ReactNode }) {
  const visible = useAppVisibility()
  const area = useRef<HTMLElement | null>(null)
  const tabDrag = useTabDrag(desk, actions, active)
  const tabDragHandle = useMemo(
    () => ({ view: tabDrag.drag, begin: tabDrag.begin, consumeClick: tabDrag.consumeClick }),
    [tabDrag.drag, tabDrag.begin, tabDrag.consumeClick],
  )
  const beginSwap = useWindowSwap(desk, actions, active)
  useWindowFocus(area, desk, active)
  useWindowEventGuard(area)
  const layout = desktopLayout(desk, { compact })
  const visited = useRef(new Set<string>())
  const prevMounted = useRef(new Map<string, string>())
  const [, bumpDrain] = useState(0)
  const placementCache = useRef(new Map<string, PlacedWindow>())
  const prevMachine = useRef<string | null | undefined>(desk.activeMachineId)
  const switchPhase = useRef<"" | "a" | "b">("")
  if (active && desk.activeMachineId && prevMachine.current && prevMachine.current !== desk.activeMachineId) switchPhase.current = switchPhase.current === "a" ? "b" : "a"
  if (desk.activeMachineId !== undefined) prevMachine.current = desk.activeMachineId
  const phone = compact && !actions.returnWindow
  const placement = new Map([...layout.tiles, ...layout.floats].map(entry => [entry.id, entry]))
  const stablePlaced = (frameId: string, entry: PlacedWindow | undefined): PlacedWindow => {
    const prev = placementCache.current.get(frameId)
    const x = entry?.rect.x ?? 0
    const y = entry?.rect.y ?? 0
    const w = entry?.rect.w ?? 1
    const h = entry?.rect.h ?? 1
    const z = entry?.z ?? 0
    if (prev && prev.id === frameId && prev.z === z && prev.rect.x === x && prev.rect.y === y && prev.rect.w === w && prev.rect.h === h) return prev
    const next: PlacedWindow = entry ?? { id: frameId, rect: { x, y, w, h }, z }
    placementCache.current.set(frameId, next)
    return next
  }
  const activeFrameIds = new Set(desk.windows.map(frame => frame.id))
  for (const id of placementCache.current.keys()) {
    if (!activeFrameIds.has(id)) placementCache.current.delete(id)
  }
  const builtinsRef = useRef(builtins)
  builtinsRef.current = builtins
  const openAppRef = useRef(openApp)
  openAppRef.current = openApp
  const favoriteActionsRef = useRef(favoriteActions)
  favoriteActionsRef.current = favoriteActions
  const onBuiltinOpen = useCallback((app: DockApp) => builtinsRef.current.open(app), [])
  const onBuiltinMenu = useCallback((menu: DockMenu) => builtinsRef.current.menu(menu), [])
  const onBuiltinBeginDrag = useCallback((app: DockApp, from: "desktop", event: React.PointerEvent) => builtinsRef.current.beginDrag(app, from, event), [])
  const onOpenApp = useCallback((app: MachineAppEntry) => openAppRef.current(app), [])
  const onFavoriteActions = useCallback(() => favoriteActionsRef.current, [])
  const mountedNow = new Map<string, string>()
  const windowNodes: ReactNode[] = []
  for (const frame of desk.windows) {
    const putAway = isFramePutAway(frame, desk.activeMachineId)
    const entry = putAway ? undefined : placement.get(frame.id)
    const focused = !putAway && frame.id === desk.focusedWindowId
    const hidden = putAway || (phone ? !focused || !!frame.minimized : !entry)
    const covered = !hidden && isWindowCovered(entry, layout.floats, Boolean(frame.float))
    const retain = phone || displaysApp(frame) || frameMachineOwner(frame) !== null
    if (!hidden && retain) visited.current.add(frame.id)
    if (hidden && (!retain || !visited.current.has(frame.id) || isPoppedOutFrame(frame))) continue
    const name = windowErrorName(activeTabForFrame(frame))
    const placed = stablePlaced(frame.id, entry)
    const fallbackStyle = hidden && !phone
      ? { display: "none" }
      : {
          left: `calc(${placed.rect.x * 100}% + var(--desktop-tile-gap, 4px))`,
          top: `calc(${placed.rect.y * 100}% + var(--desktop-tile-gap, 4px))`,
          width: `calc(${placed.rect.w * 100}% - var(--desktop-tile-gap, 4px) * 2)`,
          height: `calc(${placed.rect.h * 100}% - var(--desktop-tile-gap, 4px) * 2)`,
          zIndex: hidden && phone ? -1 : placed.z,
        }
    mountedNow.set(frame.id, name)
    // Keep the frame at the same DOM position. Reparenting an iframe reloads even a verified App document,
    // and keeping put-away machine windows mounted preserves running terminals, browser pages, Files, and Vault.
    windowNodes.push(
      <WindowTeardownGuard key={frame.id} name={name} fallback fallbackClassName="window-frame tiled-window" fallbackStyle={fallbackStyle} resetKey={frame.activeTabId}>
        <WindowView phone={phone} hidden={hidden} covered={covered} putAway={putAway} activeMachineId={desk.activeMachineId ?? null} frame={frame} placed={placed} deskActive={active && !putAway} focused={focused && !hidden} actions={actions} renderTab={renderTab} tabStatus={tabStatus} tabAudio={tabAudio} tabLabel={tabLabel} beginSwap={beginSwap} tabDrag={tabDragHandle} />
      </WindowTeardownGuard>,
    )
  }
  // Keep closed windows' own teardown guards mounted for one commit so a throwing cleanup never escapes or remounts sibling windows.
  let hasDraining = false
  for (const [id, name] of prevMounted.current) {
    if (!mountedNow.has(id)) {
      hasDraining = true
      windowNodes.push(<WindowTeardownGuard key={id} name={name} />)
    }
  }
  useEffect(() => {
    prevMounted.current = mountedNow
    if (hasDraining) queueMicrotask(() => bumpDrain(n => n + 1))
  })
  return (
    <main ref={area} className="desktop" tabIndex={-1} aria-label="Desktop" data-desk-active={active} aria-hidden={active ? undefined : true} inert={!active}>
      <div className="desktop-home" inert={phone ? !!desk.focusedWindowId : layout.tiles.length > 0}>
        <DesktopHomeGrid
          visible={visible}
          kept={builtins.kept}
          badges={builtins.badges}
          apps={apps}
          favorites={favorites}
          phone={phone}
          onBuiltinOpen={onBuiltinOpen}
          onBuiltinMenu={onBuiltinMenu}
          onBuiltinBeginDrag={onBuiltinBeginDrag}
          onOpenApp={onOpenApp}
          onFavoriteActions={onFavoriteActions}
        />
      </div>
      <div className="window-layer" data-machine-switch={switchPhase.current || undefined}>
        {windowNodes}
        {layout.splits.map(split => <Splitter key={split.path} split={split} desktop={area} onResize={actions.resizeSplit} />)}
      </div>
      {tabDrag.drag ? createPortal(
        <div className="window-tab tab-drag-ghost" aria-hidden="true" data-tab-drag-ghost style={{ transform: `translate(${tabDrag.drag.x + 8}px, ${tabDrag.drag.y + 8}px)` }}>
          <span className="window-tab-main"><span className="window-tab-icon"><WindowIcon tab={tabDrag.drag.tab} /></span><span className="window-tab-label">{String(tabDrag.drag.tab.title ?? tabDrag.drag.tab.id)}</span></span>
        </div>,
        area.current?.closest(".shell") ?? document.body,
      ) : null}
    </main>
  )
})
