// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The dock's state: the kept apps and whether the dock is hidden, from the person document's layout section of this device kind; the tile
// menu and a tile being dragged; and the edge reveal of a hidden dock.
import { useCallback, useMemo, useRef, useState } from "react"

import { dockOf } from "@chariox/terminal-os-model"

import { installedAppDockId, type MachineAppEntry } from "./machine-apps.js"
import { defaultDock, dockApps, fixedDockApps, removableFromDock, settingsApp, type DockApp } from "./dock-apps.js"
import type { DockMenu } from "./dock.js"
import type { PersonLayout } from "./person-layout.js"
import { useDockDrag, type DockDrop } from "./use-dock-drag.js"
import { useDockReveal } from "./use-dock-reveal.js"

const builtInKnown = dockApps.map(app => app.id)
export function useDock({ device, section, change }: PersonLayout, installedApps: readonly MachineAppEntry[] = []) {
  const known = useMemo(() => [...builtInKnown, ...installedApps.map(app => installedAppDockId(app.kernelId, app.installationId))], [installedApps])
  const preferences = useMemo(() => dockOf(section, known, defaultDock, fixedDockApps), [section, known])
  // A drag ends with the handler it began with: it changes the dock as it shows when it lands.
  const shown = useRef(preferences)
  shown.current = preferences
  const keep = useCallback((app: string, index = shown.current.kept.length) => { if (app === settingsApp.id) return; change({ kind: "dock-keep", device, app, index, shown: shown.current.kept, positions: shown.current.positions }) }, [change, device])
  const remove = useCallback((app: string) => { if (removableFromDock(app)) change({ kind: "dock-remove", device, app, shown: shown.current.kept }) }, [change, device])
  const toggleHidden = useCallback(() => change({ kind: "field", device, field: "dockHidden", value: !shown.current.hidden }), [change, device])
  const list = useRef<HTMLUListElement>(null)
  const element = useRef<HTMLElement>(null)
  const dock = useCallback(() => element.current, [])
  const drop = useCallback((app: DockApp, target: DockDrop) => {
    if (!target) return remove(app.id)
    const { before } = target
    // The saved dock can include hidden tiles such as Messages on a machine without SMS.
    const rest = shown.current.kept.filter(id => id !== app.id)
    const index = before === undefined ? rest.length : rest.indexOf(before)
    keep(app.id, index < 0 ? rest.length : index)
  }, [keep, remove])
  const { drag, begin } = useDockDrag(list, dock, drop)
  const [menu, setMenu] = useState<DockMenu | null>(null)
  const reveal = useDockReveal(preferences.hidden, menu?.place === "dock" || drag !== null, dock)
  return useMemo(
    () => ({ preferences, keep, remove, toggleHidden, list, element, drag, beginDrag: begin, menu, setMenu, reveal }),
    [preferences, keep, remove, toggleHidden, drag, begin, menu, reveal],
  )
}

export type DockState = ReturnType<typeof useDock>
