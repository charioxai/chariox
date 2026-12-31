// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The dock with what opens from it: the edge strip that reveals a hidden dock, a tile's menu, and the tile being dragged.
import { memo } from "react"
import type { PersonAgentTotals } from "@chariox/terminal-domain"

import type { MachineAppEntry } from "./machine-apps.js"
import { removableFromDock, settingsApp, type DockApp } from "./dock-apps.js"
import { Dock, DragGhost, dockMenuId } from "./dock.js"
import { TileMenu } from "./lazy-surfaces.js"
import type { DockState } from "./use-dock.js"

export const DockLayer = memo(function DockLayer({ dock, host, open, badges, audioApps, totals, panelOpen, installedApps = [], openApp, openInstalledApp, deleteInstalledApp, openSettings, toggleAgentsPanel }: {
  readonly dock: DockState
  /** The shell, which holds the menus and the dragged tile above everything else. */
  readonly host: HTMLElement
  readonly open: ReadonlySet<string>
  readonly badges: Readonly<Record<string, number>>
  readonly audioApps?: ReadonlySet<string> | undefined
  readonly totals: PersonAgentTotals
  readonly panelOpen: boolean
  readonly installedApps?: readonly MachineAppEntry[]
  readonly openApp: (app: DockApp) => void
  readonly openInstalledApp?: (app: MachineAppEntry) => void
  readonly deleteInstalledApp?: (app: MachineAppEntry) => void
  readonly openSettings: () => void
  readonly toggleAgentsPanel: () => void
}) {
  const { preferences, menu, setMenu, drag, reveal } = dock
  const menuId = menu ? dockMenuId(menu) : null
  return <>
    <Dock list={dock.list} element={dock.element} kept={preferences.kept} open={open} badges={badges} audioApps={audioApps} totals={totals} panelOpen={panelOpen} drag={drag} hidden={preferences.hidden} revealed={reveal.revealed}
      installedApps={installedApps} onOpen={openApp} onOpenInstalled={openInstalledApp} onSettings={openSettings} onStart={toggleAgentsPanel}
      onMenu={setMenu} beginDrag={dock.beginDrag} onEnter={reveal.dock.onEnter} onLeave={reveal.dock.onLeave} />
    {preferences.hidden && !reveal.revealed ? <div className="dock-edge" data-dock-edge aria-hidden="true" {...reveal.edge} /> : null}
    {menu && menuId ? <TileMenu order={preferences.kept} move={dock.keep} menu={menu} host={host} kept={menuId === settingsApp.id || preferences.kept.includes(menuId)} removable={removableFromDock(menuId)} open={open.has(menuId)}
      onOpen={() => { if (menu.kind === "installed") openInstalledApp?.(menu.app); else openApp(menu.app) }}
      onKeep={() => dock.keep(menuId)} onRemove={() => dock.remove(menuId)}
      onDelete={menu.kind === "installed" && deleteInstalledApp ? () => deleteInstalledApp(menu.app) : undefined}
      onClose={() => setMenu(null)} /> : null}
    {drag ? <DragGhost drag={drag} host={host} /> : null}
  </>
})
