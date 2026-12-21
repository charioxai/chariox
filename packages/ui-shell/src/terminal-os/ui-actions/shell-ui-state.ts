// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What this screen tells its kernels about itself (UI plan part C, C0): its name and kind, and the state an agent reads with `ui_state`:
// windows, Desks, the dock, the agents panel, the viewport and theme, and the controls the pointer can reach. No Vault value is in it.
import type { OutlineKernel, UiClientIdentity, UiClientKind } from "@chariox/terminal-domain"
import { activeTabForFrame, deskName, visibleDeskWindows, type ShellState } from "@chariox/terminal-os-model"

import { featureId } from "../programs/open-program.js"
import { uiClientKind } from "./ui-client-kind.js"

export { uiClientKind }

const platformName = (agent: string, platform: string): string =>
  /iPhone/.test(agent) ? "iPhone" : /iPad/.test(agent) ? "iPad" : /Android/.test(agent) ? "Android"
    : /Mac/.test(platform) || /Macintosh/.test(agent) ? "Mac" : /Win/.test(platform) ? "Windows" : /Linux/.test(platform) ? "Linux" : "Computer"

const browserName = (agent: string): string =>
  /Edg\//.test(agent) ? "Edge" : /Firefox\//.test(agent) ? "Firefox" : /Chrome\/|CriOS\//.test(agent) ? "Chrome" : /Safari\//.test(agent) ? "Safari" : "Browser"

/** The default name is device and app, such as "Mac · Chrome"; the same on every kernel this client registers with. */
export function uiClientIdentity(view: Pick<Window, "matchMedia" | "screen" | "navigator">): UiClientIdentity {
  const agent = view.navigator.userAgent
  return { name: `${platformName(agent, view.navigator.platform)} · ${browserName(agent)}`, kind: uiClientKind(view) }
}

export interface ShellUiStateInput {
  readonly state: ShellState
  readonly outline: readonly OutlineKernel[]
  readonly identity: UiClientIdentity
  /** When this tab last had the focus: the kernel sends a call for this client to its most recently focused tab. */
  readonly focusedAtMs: number
  readonly dock: { readonly kept: readonly string[]; readonly hidden: boolean }
  readonly panel: { readonly open: boolean; readonly pinned: boolean; readonly width: string }
  readonly viewport: { readonly width: number; readonly height: number; readonly dpr: number }
  readonly theme: string
  /** Whether the shell is currently rendering its compact phone layout (`<= 700px`). */
  readonly compact?: boolean
}

const windowLimit = 200
const clip = (value: unknown, length = 120): string => String(value ?? "").slice(0, length)

export function shellUiState(input: ShellUiStateInput): Readonly<Record<string, unknown>> {
  const { state, outline } = input
  const kernelsById = new Map<string, OutlineKernel>()
  for (const kernel of outline) if (!kernelsById.has(kernel.id)) kernelsById.set(kernel.id, kernel)
  const roomTitlesByKernel = new Map<string, Map<string, string>>()
  const kernelName = (id: unknown) => typeof id === "string" ? kernelsById.get(id)?.name ?? null : null
  const roomTitle = (kernel: unknown, room: unknown) => {
    if (typeof kernel !== "string" || typeof room !== "string") return null
    let titles = roomTitlesByKernel.get(kernel)
    if (!titles) {
      const found = kernelsById.get(kernel)
      if (!found) return null
      titles = new Map<string, string>()
      for (const project of found.projects) {
        for (const entry of project.rooms) {
          if (!titles.has(entry.room.id)) titles.set(entry.room.id, entry.room.title)
        }
      }
      roomTitlesByKernel.set(kernel, titles)
    }
    return titles.get(room) ?? null
  }
  const windows = state.desks.flatMap(desk => visibleDeskWindows(desk).map(frame => {
    const tab = activeTabForFrame(frame)
    return {
      id: frame.id,
      desk: desk.id,
      app: featureId(tab) ?? clip(tab.kind, 40),
      title: clip(tab.title),
      ...(typeof tab.kernel === "string" ? { machine: kernelName(tab.kernel) } : {}),
      ...(typeof tab.roomId === "string" ? { room: { id: tab.roomId, title: roomTitle(tab.kernel, tab.roomId) } } : {}),
      focused: desk.id === state.activeDeskId && desk.focusedWindowId === frame.id,
      minimized: frame.minimized === true,
      maximized: frame.maximized === true,
    }
  })).slice(0, windowLimit)
  const phone = input.compact ?? (input.viewport.width > 0 ? input.viewport.width <= 700 : input.identity.kind === "phone")
  const controls = [
    ...input.dock.kept.map(app => `dock:${app}`),
    "dock:menu",
    ...(phone ? ["bar:desk-overview", "phone:switcher"] : ["bar:toggle-dock", "bar:desk-overview"]),
    ...windows.filter(each => each.desk === state.activeDeskId && !each.minimized && (!phone || each.focused)).map(each => `window:${each.id}`),
    ...(input.panel.open ? (phone ? ["panel:search"] : ["panel:pin", "panel:width", "panel:filters", "panel:search"]) : []),
  ]
  return {
    client: { name: input.identity.name, kind: input.identity.kind },
    focused_at_ms: input.focusedAtMs,
    viewport: input.viewport,
    theme: input.theme,
    desks: state.desks.map(desk => ({ id: desk.id, name: deskName(state, desk), active: desk.id === state.activeDeskId })),
    windows,
    dock: { kept: [...input.dock.kept], hidden: input.dock.hidden },
    panel: { ...input.panel },
    controls,
  }
}
