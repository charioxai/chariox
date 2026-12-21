// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId } from "@chariox/terminal-domain"
import { activeDesk, updatedActiveDesk, type ShellState } from "./shell-state.js"
import { tabsForFrame, type WindowTab } from "./window-tabs.js"

/** The folder and layout the Files tab was showing. Listings stay in the client data layer. */
export interface FilesLocation {
  readonly kernel: KernelId
  readonly folder: string
  readonly view: "finder" | "editor"
  readonly mode: "columns" | "list" | "icons"
  readonly treeRoot: string
  readonly expanded: readonly string[]
  readonly active: string | null
  readonly tabs: readonly string[]
}

const path = (value: unknown): value is string => typeof value === "string" && value.startsWith("/") && !value.includes("\0")
function paths(value: unknown): value is readonly string[] {
  if (!Array.isArray(value)) return false
  for (let i = 0; i < value.length; i++) {
    if (!path(value[i])) return false
  }
  return true
}

function findWindow<T extends { readonly id: string }>(windows: readonly T[], windowId: string): T | undefined {
  for (let i = 0; i < windows.length; i++) {
    const candidate = windows[i]!
    if (candidate.id === windowId) return candidate
  }
  return undefined
}

function findTab(tabs: readonly WindowTab[], tabId: string): WindowTab | undefined {
  for (let i = 0; i < tabs.length; i++) {
    const candidate = tabs[i]!
    if (candidate.id === tabId) return candidate
  }
  return undefined
}

export function filesLocationOf(tab: WindowTab): FilesLocation | null {
  const value = tab.filesLocation
  if (!value || typeof value !== "object") return null
  const { kernel, folder, view, mode, treeRoot, expanded, active, tabs } = value as Record<string, unknown>
  if (typeof kernel !== "string" || !kernel || !path(folder) || !path(treeRoot) || !paths(expanded) || !paths(tabs) || !(active === null || path(active))) return null
  if ((view !== "finder" && view !== "editor") || (mode !== "columns" && mode !== "list" && mode !== "icons")) return null
  return { kernel: kernel as KernelId, folder, view, mode, treeRoot, expanded, active, tabs }
}

export function setFilesLocation(state: ShellState, windowId: string, tabId: string, place: FilesLocation): ShellState {
  const frame = findWindow(activeDesk(state).windows, windowId)
  const tab = frame ? findTab(tabsForFrame(frame), tabId) : undefined
  if (!tab) return state
  return updatedActiveDesk(state, desk => {
    findTab(tabsForFrame(findWindow(desk.windows, windowId)!), tabId)!.filesLocation = place
  })
}
