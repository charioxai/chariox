// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The apps of the dock and the Desktop, and what opening one does: each opens its window on the Desk. The opener is a plain
// function, so a dock tile, a Desktop tile and a shortcut all open an app the same way.
import type { MachineChoice } from "./selected-machine.js"
import type { KernelId } from "@chariox/terminal-domain"
import { activeDesk, dockOf, minimizeWindow, visibleDeskWindows, visibleTabsForFrame, tabsForFrame, type DockLayout, type DockPreferences, type LayoutSection, type ShellState } from "@chariox/terminal-os-model"

import { installedAppDockId } from "./machine-apps.js"
import { featureId, openProgram, programs, type ProgramId } from "./programs/open-program.js"

export type DockAppId = "desktop" | "apps" | "room" | ProgramId
export type DockApp = { readonly id: DockAppId; readonly label: string; readonly shortLabel?: string; readonly icon: string }

/** Every app, in the prototype's order (History is omitted by owner decision). Settings is fixed at the dock's foot. */
export const dockApps: readonly DockApp[] = [
  { id: "desktop", label: "Desktop", icon: "desktop" },
  { id: "apps", label: "Apps", icon: "grid" },
  { id: "room", label: "Rooms", icon: "room" },
  ...(["phone", "messages", "contacts", "workflows", "files", "vault", "terminal", "notifications", "machines", "browser", "store"] as const).map(id => {
    const program = programs.find(candidate => candidate.id === id)!
    return id === "notifications"
      ? { id, label: program.title, shortLabel: "Notifications", icon: program.icon }
      : { id, label: program.title, icon: program.icon }
  }),
]
export const settingsApp: DockApp = { id: "settings", label: "Settings", icon: "settings" }
/** The apps the Desktop and the Apps sheet list as tiles: every app but the Desktop itself and the Apps sheet, plus Settings. */
export const launcherApps: readonly DockApp[] = [...dockApps.filter(app => app.id !== "desktop" && app.id !== "apps"), settingsApp]

/** The apps the dock always keeps, so the Desktop and every other app stay one click away: they move but are never removed. */
export const fixedDockApps: readonly DockAppId[] = ["desktop", "apps"]
export const removableFromDock = (id: string): boolean => id !== settingsApp.id && !fixedDockApps.includes(id as DockAppId)

/** What a new person's dock keeps: the everyday apps. The others sit on the Desktop until kept. */
export const defaultDock: DockPreferences = { kept: ["desktop", "apps", "room", "phone", "messages", "workflows", "files", "vault", "terminal", "browser", "notifications"], hidden: false }

const appIds = dockApps.map(app => app.id)
/** The dock this client shows from a layout section: an app the section keeps that this client does not have is left out. */
export const shownDock = (section: LayoutSection | null): DockLayout => dockOf(section, appIds, defaultDock, fixedDockApps)

export const dockApp = (id: string): DockApp | undefined => id === settingsApp.id ? settingsApp : dockApps.find(app => app.id === id)

/** The apps with a visible window on the active Desk for the active machine: a Room window for Rooms, a program's window for that program, or an installed App's window. */
export function openDockApps(state: ShellState | null): ReadonlySet<string> {
  const open = new Set<string>()
  const desk = state ? activeDesk(state) : null
  for (const frame of desk ? visibleDeskWindows(desk) : []) for (const tab of visibleTabsForFrame(frame, desk?.activeMachineId)) {
    if (tab.kind === "room") open.add("room")
    if (tab.kind === "app-view" && typeof tab.kernel === "string" && typeof tab.installationId === "string") {
      open.add(installedAppDockId(tab.kernel as KernelId, tab.installationId))
    }
    const id = featureId(tab)
    if (id) open.add(id)
  }
  return open
}

const noMachineProblem = "No machine to open this on yet. Add a machine, then try again."

export type DockAppOutcome =
  | { readonly kind: "changed"; readonly state: ShellState }
  /** Rooms or workflows: the overview of windows/Rooms, to choose one or start a new one. */
  | { readonly kind: "overview"; readonly of: "room" | "workflows" }
  /** No workflow window is open: a new window with an empty workflow canvas. */
  | { readonly kind: "new-workflow" }
  /** The Apps sheet: everything on the selected machine. */
  | { readonly kind: "apps" }
  | { readonly kind: "waiting" }
  | { readonly kind: "problem"; readonly message: string }

const hasWindowOf = (state: ShellState, kind: "room" | "workflow") => state.desks.some(desk => desk.windows.some(frame => tabsForFrame(frame).some(tab => tab.kind === kind)))

/** The programs that belong to one machine: they open on the selected machine and are put away / restored on chip switches. */
const machinePrograms: readonly DockAppId[] = ["vault", "files", "terminal", "browser"]

/**
 * Rooms always opens the Rooms list (open Room windows, other existing Rooms, and New Room).
 * Workflows opens the overview while a workflow window is open, else starts a new one. Every other
 * app is one window per machine (for machine programs) or one shared window: its tile brings that window forward.
 */
export function openDockApp(state: ShellState, feature: DockAppId, machine: MachineChoice): DockAppOutcome {
  if (feature === "desktop") {
    return { kind: "changed", state: visibleDeskWindows(activeDesk(state)).reduce((current, frame) => minimizeWindow(current, frame.id), state) }
  }
  if (feature === "apps") return { kind: "apps" }
  if (feature === "room") return { kind: "overview", of: "room" }
  if (feature === "workflows") return hasWindowOf(state, "workflow") ? { kind: "overview", of: "workflows" } : { kind: "new-workflow" }
  if (feature === "store" || feature === "phone" || feature === "messages" || feature === "contacts") {
    return { kind: "changed", state: openProgram(state, { programId: feature, kernelId: machine.kernel?.id ?? null }) }
  }
  if (!machinePrograms.includes(feature)) return { kind: "changed", state: openProgram(state, { programId: feature, kernelId: null }) }
  if (machine.waiting) return { kind: "waiting" }
  if (!machine.kernel) return { kind: "problem", message: noMachineProblem }
  return { kind: "changed", state: openProgram(state, { programId: feature, kernelId: machine.kernel.id }) }
}
