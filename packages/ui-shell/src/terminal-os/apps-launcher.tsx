// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { SearchInput } from "../design-system/SearchInput.js"
import { useAppVisibility } from "./data/use-messages-unread.js"
// The Apps tile's sheet: everything on the selected machine, as the Desktop's tiles: the built-in apps, then the Chariox Apps
// installed on that machine. The search field on top filters by name as the person types. A tile opens its app the
// way its dock tile does; a tile's menu (right click on desktop, long press on phone) keeps it in the dock, removes it, or uninstalls non-system Apps.
import { memo, useCallback, useEffect, useRef, useState } from "react"

import { desktopAppsResource, type DesktopApp, type OutlineKernel } from "@chariox/terminal-domain"

import { useResource } from "./data/use-resource.js"
import type { MachineAppEntry } from "./machine-apps.js"
import { launcherApps, removableFromDock, settingsApp, type DockApp } from "./dock-apps.js"
import { AppTile, InstalledAppIcon, TileBadge, dockMenuId, tileLabel, type DockMenu } from "./dock.js"
import { TileMenu } from "./tile-menu.js"
import { Icon } from "./icon.js"
import { Overlay } from "./overlay.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { useTileLongPress } from "./use-tile-long-press.js"
import { overviewStyles } from "./overview-styles.js"
import { installOverviewStyles } from "./shell-sheets.js"
import "./press-styles.js"

function toLauncherEntry(kernel: OutlineKernel, app: DesktopApp): MachineAppEntry {
  return {
    key: `app:${kernel.id}:${app.installationId}`,
    kernelId: kernel.id,
    kernelName: kernel.name,
    installationId: app.installationId,
    appId: app.appId,
    name: app.name,
    icon: app.icon,
    ...(app.generation ? { generation: app.generation } : {}),
    ...(app.windowMode ? { windowMode: app.windowMode } : {}),
    ...(app.links ? { links: app.links } : {}),
    ...(app.channel ? { channel: app.channel } : {}),
    ...(app.devRoomId ? { devRoomId: app.devRoomId } : {}),
  }
}

const LauncherInstalledTile = memo(function LauncherInstalledTile({ app, onOpen, onMenu }: {
  readonly app: MachineAppEntry
  readonly onOpen: (app: MachineAppEntry) => void
  readonly onMenu: (menu: DockMenu) => void
}) {
  const press = useTileLongPress(({ x, y, anchor }) => onMenu({ kind: "installed", app, x, y, anchor, place: "desktop" }))
  return (
    <div className="desktop-tile desktop-app-tile" data-launcher-app={app.installationId} data-launcher-app-id={app.appId} role="button" tabIndex={0} aria-label={`Open ${app.name}`}
      onClick={() => { if (!press.consumeClick()) onOpen(app) }}
      onKeyDown={event => { if (event.target === event.currentTarget && (event.key === "Enter" || event.key === " ")) { event.preventDefault(); onOpen(app) } }}
      onPointerDown={press.onPointerDown}
      onPointerMove={press.onPointerMove}
      onPointerUp={press.onPointerUp}
      onPointerCancel={press.onPointerCancel}
      onPointerLeave={press.onPointerLeave}
      onContextMenu={press.onContextMenu}>
      <InstalledAppIcon icon={app.icon} />
      <span className="desktop-tile-caption"><strong>{app.name}</strong></span>
    </div>
  )
})

// The launcher is a `.shortcut-sheet`: its header and width are the overview sheet's, which may not have loaded yet.
installOverviewStyles(overviewStyles)

export const AppsLauncher = memo(function AppsLauncher({ kernel, kept, badges, open, initialQuery, openApp, keep, remove, onDeleteApp, modalOpen = false, onClose }: {
  /** The selected machine. */
  readonly kernel: OutlineKernel | null
  readonly kept: readonly string[]
  readonly badges: Readonly<Record<string, number>>
  readonly open: ReadonlySet<string>
  readonly initialQuery?: string
  readonly openApp: (app: DockApp) => void
  readonly keep: (id: string, index?: number) => void
  readonly remove: (id: string) => void
  readonly onDeleteApp?: (app: MachineAppEntry) => void
  /** True while a shell-level modal (such as delete confirmation) sits above the launcher, so Esc closes the modal instead of the sheet. */
  readonly modalOpen?: boolean
  readonly onClose: (opened: { readonly kernelId: OutlineKernel["id"]; readonly installationId: string; readonly name: string } | null) => void
}) {
  const compact = useCompact()
  const [query, setQuery] = useState(initialQuery ?? "")
  useEffect(() => { if (initialQuery !== undefined) setQuery(initialQuery) }, [initialQuery])
  const [menu, setMenu] = useState<DockMenu | null>(null)
  const grid = useRef<HTMLDivElement | null>(null)
  useFastTouchTap(grid, compact, ".desktop-app-tile", ".apps-launcher-sheet")
  const installed = useResource(desktopAppsResource, kernel?.id ?? null, undefined)
  const wanted = query.trim().toLowerCase()
  const matches = (name: string) => name.toLowerCase().includes(wanted)
  const visible = useAppVisibility()
  const builtins = launcherApps.filter(visible).filter(app => matches(app.label) || (app.shortLabel !== undefined && matches(app.shortLabel)))
  const apps = kernel && installed.state === "data" ? installed.data.filter(app => matches(app.name)).map(app => toLauncherEntry(kernel, app)) : []
  const choose = (app: DockApp) => { onClose(null); openApp(app) }
  const openInstalled = useCallback((app: MachineAppEntry) => onClose({ kernelId: app.kernelId, installationId: app.installationId, name: app.name }), [onClose])
  const menuId = menu ? dockMenuId(menu) : null
  return <Overlay label="Apps" className="shortcut-sheet apps-launcher-sheet" layer="apps-launcher" deferFocus={compact ? "after-transition" : false} onClose={() => { if (!menu && !modalOpen) onClose(null) }}>
    <label className="command-search"><Icon name="search" /><SearchInput data-autofocus aria-label="Search apps" placeholder="Search apps" value={query} onInput={event => setQuery(event.currentTarget.value)} /></label>
    <div ref={grid} className="desktop-icon-grid apps-launcher-grid" aria-label="Apps">
      {builtins.map(app => <div key={app.id} className="desktop-tile desktop-app-tile desktop-builtin-tile" data-launcher-builtin={app.id} data-kept={app.id === settingsApp.id || kept.includes(app.id)} role="button" tabIndex={0} aria-label={`Open ${tileLabel(app, badges[app.id] ?? 0, false, app.shortLabel ?? app.label)}`}
        onClick={() => choose(app)}
        onKeyDown={event => { if (event.target === event.currentTarget && (event.key === "Enter" || event.key === " ")) { event.preventDefault(); choose(app) } }}
        onContextMenu={event => { event.preventDefault(); setMenu({ app, x: event.clientX, y: event.clientY, anchor: event.currentTarget, place: "desktop" }) }}>
        <AppTile app={app} />
        <TileBadge count={badges[app.id] ?? 0} />
        <span className="desktop-tile-caption"><strong>{app.shortLabel ?? app.label}</strong></span>
      </div>)}
      {kernel ? apps.map(app => <LauncherInstalledTile key={app.installationId} app={app} onOpen={openInstalled} onMenu={setMenu} />) : null}
    </div>
    {menu && menuId && grid.current ? <TileMenu order={kept} move={keep} menu={menu} host={compact ? grid.current.closest<HTMLElement>("[role='dialog']")! : (grid.current.closest<HTMLElement>(".shell-overlay") ?? grid.current.closest<HTMLElement>("[role='dialog']")!)} kept={menuId === settingsApp.id || kept.includes(menuId)} removable={removableFromDock(menuId)} open={open.has(menuId)}
      onOpen={() => { if (menu.kind === "installed") openInstalled(menu.app); else choose(menu.app) }}
      onKeep={() => keep(menuId)} onRemove={() => remove(menuId)}
      onDelete={menu.kind === "installed" && onDeleteApp ? () => onDeleteApp(menu.app) : undefined}
      onClose={() => setMenu(null)} /> : null}
  </Overlay>
})
