// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What this screen tells its kernels about itself (UI plan part C, C0): its name and kind, and the state an agent reads with `ui_state`:
// windows, Desks, the dock, the agents panel, the viewport and theme, and the controls the pointer can reach. No Vault value is in it.
import type { AgentsPanelFilters, AgentsPanelGroup, OutlineKernel, PersonAgentTotals, UiClientIdentity, UiClientKind } from "@chariox/terminal-domain"
import { activeTabForFrame, deskName, tabArrangementOf, tabsForFrame, visibleDeskWindows, type ShellState } from "@chariox/terminal-os-model"

import type { MachineAppEntry as DesktopAppEntry } from "../machine-apps.js"
import { carrierLabel, type LinkCarrier } from "../link-developer-tool.js"
import { featureId } from "../programs/open-program.js"
import { uiClientKind } from "./ui-client-kind.js"
import type { BrowserChromeSnapshot, BrowserRegionSnapshot } from "./browser-commands.js"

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
  readonly dock: { readonly kept: readonly string[]; readonly hidden: boolean; readonly revealed?: boolean; readonly badges?: Readonly<Record<string, number>> }
  /** `shows` is what the panel lists (its filters, grouping and search); null until the panel first opens in this tab. */
  readonly panel: { readonly open: boolean; readonly pinned: boolean; readonly width: string; readonly shows: PanelShows | null }
  readonly viewport: { readonly width: number; readonly height: number; readonly dpr: number }
  readonly theme: string
  /** Whether the shell is currently rendering its compact phone layout (`<= 700px`). */
  readonly compact?: boolean
  readonly totals?: PersonAgentTotals
  readonly topBarFixed?: boolean
  readonly headersHidden?: boolean
  readonly promptHidden?: boolean
  readonly fullscreen?: boolean
  readonly notice?: string | null
  readonly browsers?: readonly BrowserChromeSnapshot[]
  readonly browserRegions?: readonly BrowserRegionSnapshot[]
  readonly desktopApps?: readonly DesktopAppEntry[]
  readonly linkCarriers?: readonly LinkCarrier[]
}

/** What the agents panel lists: the person's (or an agent's) filters, grouping, search and Hidden section. */
export interface PanelShows {
  readonly filters: AgentsPanelFilters
  readonly group: AgentsPanelGroup
  readonly search: string
  readonly hiddenOpen?: boolean
  readonly view?: "now" | "where"
}

export const UI_STATE_MAX_BYTES = 65_536
// Reserve a small buffer below the kernel's 65,536-byte limit for JSON encoder escaping differences.
const UI_STATE_TARGET_BYTES = 65_000
const utf8Encoder = new TextEncoder()
const jsonByteLength = (value: unknown): number => utf8Encoder.encode(JSON.stringify(value)).byteLength

const windowLimit = 200
const clip = (value: unknown, length = 120): string => String(value ?? "").slice(0, length)

export function shellUiState(input: ShellUiStateInput): Readonly<Record<string, unknown>> {
  const { state, outline } = input
  const kernelsById = new Map<string, OutlineKernel>()
  for (const kernel of outline) if (!kernelsById.has(kernel.id)) kernelsById.set(kernel.id, kernel)
  const roomTitlesByKernel = new Map<string, Map<string, string>>()
  // Each Project's Rooms are read once: the window titles below and the machines listing share the read.
  const projectRooms = new Map<object, OutlineKernel["projects"][number]["rooms"]>()
  const roomsOfProject = (project: OutlineKernel["projects"][number]) => {
    let rooms = projectRooms.get(project)
    if (!rooms) { rooms = project.rooms; projectRooms.set(project, rooms) }
    return rooms
  }
  const kernelName = (id: unknown) => typeof id === "string" ? kernelsById.get(id)?.name ?? null : null
  const roomTitle = (kernel: unknown, room: unknown) => {
    if (typeof kernel !== "string" || typeof room !== "string") return null
    let titles = roomTitlesByKernel.get(kernel)
    if (!titles) {
      const found = kernelsById.get(kernel)
      if (!found) return null
      titles = new Map<string, string>()
      for (const project of found.projects) {
        for (const entry of roomsOfProject(project)) {
          if (!titles.has(entry.room.id)) titles.set(entry.room.id, entry.room.title)
        }
      }
      roomTitlesByKernel.set(kernel, titles)
    }
    return titles.get(room) ?? null
  }
  const truncatedSections = new Set<string>()
  const allWindows = state.desks.flatMap(desk => visibleDeskWindows(desk).map(frame => {
    const tab = activeTabForFrame(frame)
    const tabs = tabsForFrame(frame)
    const arrangement = tabArrangementOf(frame)
    return {
      id: frame.id,
      desk: desk.id,
      app: featureId(tab) ?? clip(tab.kind, 40),
      title: clip(tab.title),
      ...(typeof tab.kernel === "string" ? { machine: kernelName(tab.kernel) } : {}),
      ...(typeof tab.roomId === "string" ? { room: { id: tab.roomId, title: roomTitle(tab.kernel, tab.roomId) } } : {}),
      ...(tabs.length > 1 ? { tabs: tabs.map(entry => ({ id: entry.id, title: clip(entry.title), active: entry.id === tab.id })) } : {}),
      ...(arrangement ? { arrangement: arrangement.preset } : {}),
      focused: desk.id === state.activeDeskId && desk.focusedWindowId === frame.id,
      minimized: frame.minimized === true,
      maximized: frame.maximized === true,
    }
  }))
  if (allWindows.length > windowLimit) truncatedSections.add("windows")
  let windows = allWindows.slice(0, windowLimit)
  const phone = input.compact ?? (input.viewport.width > 0 ? input.viewport.width <= 700 : input.identity.kind === "phone")
  const activeDeskHasWindow = windows.some(each => each.desk === state.activeDeskId && !each.minimized && (!phone || each.focused))
  const desktopAppControls = !phone || !activeDeskHasWindow ? (input.desktopApps ?? []) : []
  if (desktopAppControls.length > 48) truncatedSections.add("controls")
  let controls = [
    ...input.dock.kept.map(app => `dock:${app}`),
    "dock:menu",
    ...(phone ? ["bar:desk-overview", "phone:switcher"] : ["bar:toggle-dock", "bar:desk-overview", input.promptHidden ? "prompt:show" : "prompt:hide"]),
    ...desktopAppControls.slice(0, 48).map(app => `app:${app.installationId}`),
    ...windows.filter(each => each.desk === state.activeDeskId && !each.minimized && (!phone || each.focused)).map(each => `window:${each.id}`),
    ...(input.panel.open ? (phone ? ["panel:search"] : ["panel:pin", "panel:width", "panel:filters", "panel:search"]) : []),
  ]
  const badges = Object.fromEntries(Object.entries(input.dock.badges ?? {}).filter(([, count]) => count > 0))
  const linksByKernel = new Map<string, LinkCarrier>()
  for (const link of input.linkCarriers ?? []) if (!linksByKernel.has(link.kernelId)) linksByKernel.set(link.kernelId, link)
  // Hover audit (C1-13): every Project's Rooms, agents, workflows, and installed Apps is in ui_state, strictly bounded below 64 KiB.
  let remainingRooms = 120
  let machines = outline.map(kernel => {
    const kernelApps = (input.desktopApps ?? []).filter(app => app.kernelId === kernel.id)
    if (kernelApps.length > 48) truncatedSections.add("machines")
    const apps = kernelApps
      .slice(0, 48)
      .map(app => ({ id: app.installationId, appId: clip(app.appId, 80), name: clip(app.name, 80) }))
    const carrier = linksByKernel.get(kernel.id)
    const link = carrier ? {
      carrier: carrier.carrier,
      label: carrierLabel[carrier.carrier],
      ...(carrier.mode ? { mode: carrier.mode } : {}),
      ...(carrier.detail ? { detail: clip(carrier.detail, 120) } : {}),
    } : null
    return {
      id: kernel.id,
      name: clip(kernel.name, 80),
      ...(link ? { link } : {}),
      ...(apps.length > 0 ? { apps } : {}),
      projects: kernel.projects.map(project => {
        const rooms = roomsOfProject(project)
        const taken = rooms.slice(0, Math.max(0, remainingRooms))
        if (taken.length < rooms.length) truncatedSections.add("machines")
        remainingRooms -= taken.length
        return {
          id: project.id,
          name: clip(project.name, 80),
          pinned: project.pinned === true,
          rooms: taken.map(entry => {
            if (entry.agents.length > 24 || entry.workflows.length > 24) truncatedSections.add("machines")
            return {
              id: entry.room.id,
              title: clip(entry.room.title, 80),
              starred: entry.room.pinned === true,
              agents: entry.agents.slice(0, 24).map(agent => ({ id: agent.id, name: clip(agent.name, 60), status: agent.status })),
              ...(entry.workflows.length > 0 ? { workflows: entry.workflows.slice(0, 24).map(wf => ({ id: wf.id, name: clip(wf.name, 60) })) } : {}),
            }
          }),
        }
      }),
    }
  })
  let browsers = input.browsers && input.browsers.length > 0
    ? (() => {
      if (input.browsers.length > 16) truncatedSections.add("browsers")
      return input.browsers.slice(0, 16).map(browser => {
        if (browser.tabs.length > 32) truncatedSections.add("browsers")
        return {
          ...(browser.windowId ? { window: browser.windowId } : {}),
          machine: kernelName(browser.kernelId) ?? clip(browser.kernelId, 80),
          room: browser.roomId,
          mode: browser.mode,
          hasCardPage: browser.hasCardPage,
          activeTabId: browser.activeTabId,
          url: browser.url === null ? null : clip(browser.url, 300),
          canGoBack: browser.canGoBack,
          canGoForward: browser.canGoForward,
          tabs: browser.tabs.slice(0, 32).map(tab => ({
            id: tab.id,
            title: clip(tab.title, 120),
            url: clip(tab.url, 300),
            active: tab.active,
            readOnly: tab.readOnly,
            ...(tab.canGoBack !== null ? { canGoBack: tab.canGoBack } : {}),
            ...(tab.canGoForward !== null ? { canGoForward: tab.canGoForward } : {}),
            ...(tab.openedBy ? { openedBy: { id: tab.openedBy.id, kind: tab.openedBy.kind, label: clip(tab.openedBy.label, 60) } } : {}),
          })),
        }
      })
    })()
    : null
  let browserRegions = input.browserRegions && input.browserRegions.length > 0
    ? (() => {
      if (input.browserRegions.length > 16) truncatedSections.add("browserRegions")
      return input.browserRegions.slice(0, 16).map(region => ({
        ref: region.ref,
        tabId: region.tabId,
        origin: clip(region.origin, 200),
        roomAvailable: region.roomAvailable,
      }))
    })()
    : null

  const buildSnapshot = (): Readonly<Record<string, unknown>> => ({
    client: { name: input.identity.name, kind: input.identity.kind },
    focused_at_ms: input.focusedAtMs,
    viewport: input.viewport,
    theme: input.theme,
    desks: state.desks.map(desk => ({ id: desk.id, name: deskName(state, desk), active: desk.id === state.activeDeskId })),
    windows,
    dock: { kept: [...input.dock.kept], hidden: input.dock.hidden, ...(input.dock.revealed ? { revealed: true } : {}), ...(Object.keys(badges).length > 0 ? { badges } : {}) },
    panel: { open: input.panel.open, pinned: input.panel.pinned, width: input.panel.width, ...(input.panel.shows ?? {}) },
    ...(input.totals ? { agents: input.totals } : {}),
    ...(input.topBarFixed !== undefined ? { topBarFixed: input.topBarFixed } : {}),
    ...(input.headersHidden !== undefined ? { headersHidden: input.headersHidden } : {}),
    ...(input.promptHidden !== undefined ? { promptHidden: input.promptHidden } : {}),
    ...(input.fullscreen !== undefined ? { fullscreen: input.fullscreen } : {}),
    ...(input.notice ? { notice: clip(input.notice, 200) } : {}),
    ...(browsers && browsers.length > 0 ? { browsers } : {}),
    ...(browserRegions && browserRegions.length > 0 ? { browserRegions } : {}),
    machines,
    controls,
    ...(truncatedSections.size > 0 ? { truncated: true, truncated_sections: [...truncatedSections].sort() } : {}),
  })

  let snapshot = buildSnapshot()
  if (jsonByteLength(snapshot) <= UI_STATE_TARGET_BYTES) return snapshot

  // Progressively trim discovery payload to guarantee the complete serialized state stays within the kernel's 64 KiB protocol limit.
  const trimToBudget = (section: string, step: () => void): boolean => {
    step()
    truncatedSections.add(section)
    snapshot = buildSnapshot()
    return jsonByteLength(snapshot) <= UI_STATE_TARGET_BYTES
  }

  // 1. Trim per-room workflows, then agents, then total rooms/projects/apps across machines.
  if (trimToBudget("machines", () => {
    machines = machines.map(m => ({
      ...m,
      projects: m.projects.map(p => ({ ...p, rooms: p.rooms.map(({ workflows: _w, ...room }) => room) })),
    }))
  })) return snapshot

  for (const agentCap of [4, 1, 0]) {
    if (trimToBudget("machines", () => {
      machines = machines.map(m => ({
        ...m,
        projects: m.projects.map(p => ({
          ...p,
          rooms: p.rooms.map(room => ({ ...room, agents: room.agents.slice(0, agentCap) })),
        })),
      }))
    })) return snapshot
  }

  let totalRooms = machines.reduce((sum, m) => sum + m.projects.reduce((pSum, p) => pSum + p.rooms.length, 0), 0)
  while (totalRooms > 0) {
    const nextCap = Math.floor(totalRooms / 2)
    let budget = nextCap
    if (trimToBudget("machines", () => {
      machines = machines.map(m => ({
        ...m,
        projects: m.projects.map(p => {
          const keep = Math.min(p.rooms.length, Math.max(0, budget))
          budget -= keep
          return { ...p, rooms: p.rooms.slice(0, keep) }
        }),
      }))
    })) return snapshot
    totalRooms = nextCap
  }

  if (trimToBudget("machines", () => {
    machines = machines.map(m => ({
      id: m.id,
      name: m.name,
      ...(m.link ? { link: m.link } : {}),
      ...(m.apps && m.apps.length > 0 ? { apps: m.apps.slice(0, 12) } : {}),
      projects: [],
    }))
  })) return snapshot

  // 2. Trim browser tabs / browsers / browser regions.
  if (browsers && browsers.length > 0) {
    if (trimToBudget("browsers", () => {
      browsers = browsers!.map(b => ({ ...b, tabs: b.tabs.filter(t => t.active).slice(0, 1) }))
    })) return snapshot
    if (trimToBudget("browsers", () => { browsers = null })) return snapshot
  }
  if (browserRegions && browserRegions.length > 0) {
    if (trimToBudget("browserRegions", () => { browserRegions = null })) return snapshot
  }

  // 3. Trim non-focused windows / extra tabs / extra controls / machines if still oversized.
  if (windows.length > 0) {
    if (trimToBudget("windows", () => {
      windows = windows.map(({ tabs: _tabs, ...win }) => win)
    })) return snapshot
    while (windows.length > 1) {
      const nextCount = Math.max(1, Math.floor(windows.length / 2))
      if (trimToBudget("windows", () => {
        const focused = windows.filter(w => w.focused)
        const others = windows.filter(w => !w.focused)
        windows = [...focused, ...others].slice(0, nextCount)
      })) return snapshot
    }
  }

  while (controls.length > 4) {
    const nextCount = Math.max(4, Math.floor(controls.length / 2))
    if (trimToBudget("controls", () => { controls = controls.slice(0, nextCount) })) return snapshot
  }

  while (machines.length > 0) {
    const nextCount = Math.floor(machines.length / 2)
    if (trimToBudget("machines", () => { machines = machines.slice(0, nextCount) })) return snapshot
  }

  return snapshot
}
